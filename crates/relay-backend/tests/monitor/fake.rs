//! Speaks as much of NATS and of HTTP monitoring as these tests need, with a
//! cluster of two servers behind it.

use relay_decode::subject::matches;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;

pub struct Fake {
    pub url: String,
    events: broadcast::Sender<(String, String)>,
    silent: Arc<Mutex<HashSet<String>>>,
}

struct World {
    system: bool,
    /// Whether it says which account a connection is in.
    user_info: bool,
    silent: Arc<Mutex<HashSet<String>>>,
    rounds: AtomicU64,
}

impl Fake {
    pub async fn start(system: bool) -> Self {
        Self::with(system, true).await
    }

    pub async fn start_without_user_info() -> Self {
        Self::with(true, false).await
    }

    async fn with(system: bool, user_info: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("nats://{}", listener.local_addr().unwrap());
        let events = broadcast::channel(64).0;
        let silent: Arc<Mutex<HashSet<String>>> = Arc::default();
        let world = Arc::new(World {
            system,
            user_info,
            silent: silent.clone(),
            rounds: AtomicU64::new(1),
        });
        let publish = events.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serve(socket, world.clone(), publish.subscribe()));
            }
        });
        Self {
            url,
            events,
            silent,
        }
    }

    pub fn publish(&self, subject: &str, body: Value) {
        let _ = self.events.send((subject.to_owned(), body.to_string()));
    }

    pub fn silence(&self, server: &str) {
        self.silent.lock().unwrap().insert(server.to_owned());
    }
}

async fn serve(
    socket: TcpStream,
    world: Arc<World>,
    mut events: broadcast::Receiver<(String, String)>,
) {
    let (read, mut write) = socket.into_split();
    let mut read = BufReader::new(read);
    let info = json!({"server_id": "N1", "server_name": "n1", "version": "2.12.0",
        "proto": 1, "headers": true, "max_payload": 1048576, "client_id": 99,
        "host": "127.0.0.1", "port": 4222});
    let hello = format!("INFO {info}\r\n");
    if write.write_all(hello.as_bytes()).await.is_err() {
        return;
    }
    let (lines, mut incoming) = tokio::sync::mpsc::channel(64);
    // Reads on its own, so that waiting for events loses no half line.
    tokio::spawn(async move {
        loop {
            let mut line = String::new();
            if read.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }
            let mut payload = Vec::new();
            if line.starts_with("PUB ") {
                let size = line.split_whitespace().last().unwrap();
                payload = vec![0; size.parse::<usize>().unwrap() + 2];
                if read.read_exact(&mut payload).await.is_err() {
                    return;
                }
                payload.truncate(payload.len() - 2);
            }
            if lines.send((line, payload)).await.is_err() {
                return;
            }
        }
    });
    let mut subscriptions: Vec<(String, String)> = Vec::new();
    loop {
        let mut out = String::new();
        let deliver =
            |out: &mut String, subscriptions: &[(String, String)], subject: &str, body: &str| {
                for (pattern, sid) in subscriptions {
                    if matches(pattern, subject) {
                        let size = body.len();
                        out.push_str(&format!("MSG {subject} {sid} {size}\r\n{body}\r\n"));
                    }
                }
            };
        tokio::select! {
            line = incoming.recv() => {
                let Some((line, payload)) = line else { return };
                let words: Vec<&str> = line.split_whitespace().collect();
                match words.first().copied() {
                    Some("PING") => out.push_str("PONG\r\n"),
                    Some("SUB") => subscriptions
                        .push((words[1].to_owned(), words.last().unwrap().to_string())),
                    Some("UNSUB") => subscriptions.retain(|(_, sid)| sid != words[1]),
                    Some("PUB") if words.len() == 4 => {
                        let body: Value = serde_json::from_slice(&payload).unwrap_or_default();
                        for answer in world.answer(words[1], &body) {
                            deliver(&mut out, &subscriptions, words[2], &answer.to_string());
                        }
                    }
                    _ => {}
                }
            }
            Ok((subject, body)) = events.recv() => {
                deliver(&mut out, &subscriptions, &subject, &body);
            }
        }
        if write.write_all(out.as_bytes()).await.is_err() {
            return;
        }
    }
}

impl World {
    fn answer(&self, subject: &str, body: &Value) -> Vec<Value> {
        if let Some(api) = subject.strip_prefix("$JS.API.") {
            return vec![jetstream(api)];
        }
        if subject == "$SYS.REQ.USER.INFO" {
            if !self.user_info {
                return Vec::new();
            }
            return vec![json!({"data": {"account": "APP"}})];
        }
        let Some(rest) = subject.strip_prefix("$SYS.REQ.SERVER.") else {
            return Vec::new();
        };
        if !self.system {
            return Vec::new();
        }
        let (target, what) = rest.split_once('.').unwrap();
        let round = if what == "VARZ" {
            self.rounds.fetch_add(1, Ordering::Relaxed)
        } else {
            1
        };
        let silent = self.silent.lock().unwrap().clone();
        [("N1", "n1"), ("N2", "n2")]
            .into_iter()
            .filter(|(id, _)| (target == "PING" || target == *id) && !silent.contains(*id))
            .map(|(id, name)| {
                let data = match what {
                    "VARZ" => varz(id, name, round),
                    "JSZ" => jsz(id),
                    "CONNZ" => connz(id, body.get("cid").and_then(Value::as_u64)),
                    "SUBSZ" => subsz(id),
                    _ => json!({}),
                };
                json!({"server": {"id": id, "name": name}, "data": data})
            })
            .collect()
    }
}

fn varz(id: &str, name: &str, round: u64) -> Value {
    json!({"server_id": id, "server_name": name, "version": "2.12.0", "cores": 4,
        "cpu": 12.5, "mem": 1000000, "connections": 3, "subscriptions": 10,
        "in_msgs": round * 100, "out_msgs": round * 200, "in_bytes": round * 1000,
        "out_bytes": round * 2000, "start": "2026-12-01T00:00:00Z",
        "jetstream": {"config": {"max_memory": 1000, "max_storage": 100000},
                      "stats": {"memory": 0, "storage": 500}}})
}

fn jsz(id: &str) -> Value {
    json!({"server_id": id, "config": {"max_storage": 100000}, "storage": 500,
        "streams": 1, "consumers": 1,
        "meta_cluster": {"leader": "n1", "cluster_size": 2}})
}

/// The connections of each server: number, name, account, subscription.
const CONNECTIONS: [(&str, u64, &str, &str, &str); 4] = [
    ("N1", 1, "billing", "APP", "orders.*"),
    ("N1", 2, "audit", "APP", "audit.>"),
    ("N2", 1, "shipping", "APP", "orders.new"),
    ("N2", 2, "stranger", "OTHER", "orders.>"),
];

fn connz(server: &str, cid: Option<u64>) -> Value {
    let rows: Vec<Value> = CONNECTIONS
        .iter()
        .filter(|c| c.0 == server && cid.is_none_or(|cid| c.1 == cid))
        .map(|(_, cid, name, account, subject)| {
            json!({"cid": cid, "name": name, "account": account, "ip": "10.0.0.1",
                "port": 5000 + cid, "start": "2026-12-01T00:00:00Z", "rtt": "300µs",
                "out_msgs": cid * 10, "subscriptions": 1,
                "subscriptions_list": [subject],
                "subscriptions_list_detail": [{"subject": subject, "cid": cid, "msgs": 3}]})
        })
        .collect();
    json!({"server_id": server, "total": rows.len(), "connections": rows})
}

fn subsz(server: &str) -> Value {
    let rows: Vec<Value> = CONNECTIONS
        .iter()
        .filter(|c| c.0 == server)
        .map(|(_, cid, _, account, subject)| {
            json!({"account": account, "subject": subject, "cid": cid, "msgs": 3})
        })
        .collect();
    json!({"server_id": server, "total": rows.len(), "subscriptions_list": rows})
}

fn jetstream(api: &str) -> Value {
    match api {
        "INFO" => json!({"memory": 0, "storage": 500, "streams": 1, "consumers": 1,
            "limits": {"max_memory": -1, "max_storage": -1}}),
        "STREAM.LIST" => json!({"total": 1, "streams": [{
            "config": {"name": "ORDERS", "subjects": ["orders.>"], "num_replicas": 1},
            "state": {"messages": 42, "consumer_count": 1}}]}),
        "CONSUMER.LIST.ORDERS" => json!({"total": 1, "consumers": [{
            "stream_name": "ORDERS", "name": "billing", "num_ack_pending": 5,
            "num_pending": 0, "config": {"filter_subject": "orders.new",
                                          "max_ack_pending": 5}}]}),
        _ => json!({"error": {"description": "not here"}}),
    }
}

/// A monitoring address of one server.
pub async fn http(id: &'static str, name: &'static str) -> String {
    listen(move |path| {
        let body = match path {
            "/varz" => varz(id, name, 1),
            "/jsz" => jsz(id),
            "/connz" => connz(id, None),
            "/subsz" => subsz(id),
            _ => return "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into(),
        };
        let body = body.to_string();
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        )
    })
    .await
}

/// An address that sends elsewhere.
pub async fn redirect() -> String {
    listen(|_| {
        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\n\
         Connection: close\r\n\r\n"
            .into()
    })
    .await
}

async fn listen(answer: impl Fn(&str) -> String + Send + Sync + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let answer = Arc::new(answer);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let answer = answer.clone();
            tokio::spawn(async move {
                let mut request = vec![0; 4096];
                let read = socket.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]);
                let target = request.split_whitespace().nth(1).unwrap_or("/");
                let path = target.split('?').next().unwrap_or("/");
                let _ = socket.write_all(answer(path).as_bytes()).await;
            });
        }
    });
    url
}
