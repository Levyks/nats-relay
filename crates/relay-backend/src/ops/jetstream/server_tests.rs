//! Against a real server, when `RELAY_TEST_NATS_SERVER` holds the path of one.

use crate::schema::Cluster;
use crate::{Backend, Config};
use queria_sqlite::prelude::*;
use relay_api::clusters::{Auth, ClusterConfig};
use relay_api::jetstream::*;
use relay_api::{ApiError, Caller, ClusterId, Op};
use std::process::{Child, Command, Stdio};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Relay {
    backend: Backend,
    cluster: ClusterId,
    url: String,
    _server: Server,
    _dir: tempfile::TempDir,
}

impl Relay {
    async fn call<O: Op>(&self, op: O) -> Result<O::Out, ApiError> {
        let body = serde_json::to_string(&op).unwrap();
        let answer = self.backend.call(&Caller::Local, O::NAME, &body).await?;
        Ok(serde_json::from_str(&answer).unwrap())
    }
}

#[queries]
async fn add_cluster(backend: &Backend, config: String) -> ClusterId {
    let id = backend
        .store()
        .run(move |db| {
            insert!(Cluster {
                name: "test",
                config,
                secrets: None::<Vec<u8>>,
                created_ms: 0,
            })
            .id(db)
        })
        .await
        .unwrap();
    ClusterId(id)
}

async fn start() -> Option<Relay> {
    let Ok(program) = std::env::var("RELAY_TEST_NATS_SERVER") else {
        eprintln!("RELAY_TEST_NATS_SERVER is not set: not tried against a server.");
        return None;
    };
    let dir = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let server = Command::new(program)
        .args(["-js", "-a", "127.0.0.1", "-p", &port.to_string(), "-sd"])
        .arg(dir.path().join("js"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("nats-server starts");
    let server = Server(server);
    let url = format!("nats://127.0.0.1:{port}");
    for _ in 0..100 {
        if async_nats::connect(&url).await.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let backend = Backend::open(Config {
        data_dir: dir.path().join("data"),
        key: Some([7; 32]),
    })
    .await
    .unwrap();
    let config = ClusterConfig {
        name: "test".into(),
        urls: vec![url.clone()],
        auth: Auth::None,
        ..ClusterConfig::default()
    };
    let text = serde_json::to_string(&config).unwrap();
    // Straight into the store: how clusters are added is another area's business.
    let cluster = add_cluster(&backend, text).await;
    Some(Relay {
        backend,
        cluster,
        url,
        _server: server,
        _dir: dir,
    })
}

#[tokio::test]
async fn streams_messages_and_consumers_from_end_to_end() {
    let Some(relay) = start().await else { return };
    let cluster = relay.cluster;
    let stream = || "orders".to_owned();
    let mut config = StreamConfig {
        name: stream(),
        subjects: vec!["orders.>".into()],
        replicas: 1,
        allow_direct: true,
        ..StreamConfig::default()
    };
    relay
        .call(StreamCreate {
            cluster,
            config: config.clone(),
        })
        .await
        .unwrap();
    let client = async_nats::connect(&relay.url).await.unwrap();
    let js = async_nats::jetstream::new(client);
    for n in 1..=50 {
        let subject = format!("orders.{}", if n % 2 == 0 { "even" } else { "odd" });
        let body = format!("{{\"n\":{n}}}");
        js.publish(subject, body.into())
            .await
            .unwrap()
            .await
            .unwrap();
    }
    for seq in 10..40 {
        relay
            .call(MessageDelete {
                cluster,
                stream: stream(),
                seq,
                erase: false,
            })
            .await
            .unwrap();
    }
    for allow_direct in [true, false] {
        config.allow_direct = allow_direct;
        relay
            .call(StreamUpdate {
                cluster,
                config: config.clone(),
            })
            .await
            .unwrap();
        let list = |from, subject: Option<&str>, search: &str, limit| MessageList {
            cluster,
            stream: stream(),
            from,
            subject: subject.map(str::to_owned),
            search: search.into(),
            limit,
            scan_limit: 1000,
        };
        let page = relay.call(list(From::Newest, None, "", 15)).await.unwrap();
        let seqs: Vec<u64> = page.rows.iter().map(|r| r.seq).collect();
        assert_eq!(seqs, [50, 49, 48, 47, 46, 45, 44, 43, 42, 41, 40, 9, 8, 7, 6]);
        let page = relay
            .call(list(From::Sequence { seq: 8 }, Some("orders.even"), "", 3))
            .await
            .unwrap();
        let seqs: Vec<u64> = page.rows.iter().map(|r| r.seq).collect();
        assert_eq!(seqs, [8, 40, 42]);
        let page = relay.call(list(From::Newest, None, "\"n\": 7", 5)).await.unwrap();
        assert_eq!(page.rows.len(), 2, "47 and 7: {:?}", page.rows);
        let at = relay
            .call(MessageGet {
                cluster,
                stream: stream(),
                seq: 41,
            })
            .await
            .unwrap();
        let page = relay
            .call(list(From::Time { time: at.at }, None, "", 1))
            .await
            .unwrap();
        assert!(page.rows[0].seq <= 41);
    }
    let gone = relay
        .call(MessageGet {
            cluster,
            stream: stream(),
            seq: 20,
        })
        .await;
    assert!(matches!(gone, Err(ApiError::NotFound(_))), "{gone:?}");

    let consumers = relay
        .call(ConsumerList {
            cluster,
            stream: None,
        })
        .await
        .unwrap();
    assert!(consumers.is_empty(), "reading leaves none behind: {consumers:?}");

    let consumer = ConsumerConfig {
        name: "billing".into(),
        ..ConsumerConfig::default()
    };
    relay
        .call(ConsumerCreate {
            cluster,
            stream: stream(),
            config: consumer.clone(),
        })
        .await
        .unwrap();
    let mut changed = consumer;
    changed.description = "bills".into();
    relay
        .call(ConsumerUpdate {
            cluster,
            stream: stream(),
            config: changed,
        })
        .await
        .unwrap();
    let all = relay
        .call(ConsumerList {
            cluster,
            stream: None,
        })
        .await
        .unwrap();
    assert_eq!(all[0].config.description, "bills");
    let purged = relay
        .call(StreamPurge {
            cluster,
            stream: stream(),
            subject: None,
            before: None,
            keep: Some(5),
        })
        .await
        .unwrap();
    assert_eq!(purged, 15);
    relay
        .call(StreamDelete {
            cluster,
            stream: stream(),
        })
        .await
        .unwrap();
}
