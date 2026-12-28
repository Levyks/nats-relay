//! Schemas, profiles and recording through the backend, the last against a real
//! server when `RELAY_TEST_NATS_SERVER` names one.

use crate::schema::Cluster;
use crate::{Backend, Config, Listener, encode, read};
use async_nats::{Client, HeaderMap};
use futures_util::StreamExt as _;
use queria_sqlite::prelude::*;
use relay_api::clusters::ClusterConfig;
use relay_api::decode::*;
use relay_api::jetstream::{MessageGet, MessageList};
use relay_api::kv::KeyHistory;
use relay_api::messages::{Draft, Encoding, Publish, Reading};
use relay_api::{ApiError, Caller, ClusterId, Listen, LiveEvent, Op};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const ID: ClusterId = ClusterId(1);

const ORDERS: &str = r#"syntax = "proto3";
package shop.v1;
import "shop/v1/money.proto";
message GetOrderRequest { string order_id = 1; }
message Order { string order_id = 1; Money total = 2; }
message Error { int32 code = 1; string message = 2; }
message Window { uint32 receive_window = 1; }
message Control { bool close = 1; }
message Item { string data = 1; }
service Orders {
  rpc Get(GetOrderRequest) returns (Order);
  rpc Watch(stream Item) returns (stream Item);
}
"#;

const MONEY: &str = "syntax = \"proto3\"; package shop.v1; message Money { int64 units = 1; }";

struct Server {
    child: Child,
    port: u16,
    _store: tempfile::TempDir,
}

/// Also when a test fails.
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn server() -> Option<Server> {
    let Some(program) = std::env::var_os("RELAY_TEST_NATS_SERVER") else {
        println!("RELAY_TEST_NATS_SERVER is not set: nothing was tried against a server.");
        return None;
    };
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let store = tempfile::tempdir().unwrap();
    let child = Command::new(program)
        .args(["-a", "127.0.0.1", "-js", "-p", &port.to_string(), "-sd"])
        .arg(store.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the server starts");
    let server = Server {
        child,
        port,
        _store: store,
    };
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Some(server);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the server does not answer");
}

#[queries]
async fn backend(url: &str) -> (Backend, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::open(Config {
        data_dir: dir.path().to_owned(),
        key: Some([1; 32]),
        ldap: None,
    })
    .await
    .unwrap();
    let config = serde_json::to_string(&ClusterConfig {
        name: "test".into(),
        urls: vec![url.to_owned()],
        ..ClusterConfig::default()
    })
    .unwrap();
    backend
        .store()
        .run(move |db| {
            insert!(Cluster {
                id: 1,
                name: "test",
                config,
                created_ms: 0
            })
            .run(db)?;
            Ok(())
        })
        .await
        .unwrap();
    (backend, dir)
}

/// Asks as a screen does, through the gate and as JSON.
async fn ask<O: Op>(backend: &Backend, op: O) -> Result<O::Out, ApiError> {
    let body = serde_json::to_string(&op).unwrap();
    let answer = backend.call(&Caller::Local, O::NAME, &body).await?;
    Ok(serde_json::from_str(&answer).unwrap())
}

fn file(path: &str, source: &str) -> SchemaFile {
    SchemaFile {
        path: path.into(),
        source: source.into(),
    }
}

fn profile() -> Profile {
    Profile {
        id: 0,
        name: "Shop".into(),
        enabled: true,
        calls: Some(CallRules {
            call: "rpc.{service}.{caller}.{method}".into(),
            package: "shop.v1".into(),
            call_id_header: "Rpc-Id".into(),
            status_header: "Rpc-Status".into(),
            frame_header: "Rpc-Frame".into(),
            sequence_header: "Rpc-Seq".into(),
            count_header: "Rpc-Count".into(),
            error_type: "shop.v1.Error".into(),
            control_type: "shop.v1.Control".into(),
            open_type: "shop.v1.Window".into(),
            up: "stream.{caller}.{stream}.up".into(),
            down: "_INBOX.{caller}.str.{stream}".into(),
            ..CallRules::default()
        }),
        mappings: Vec::new(),
    }
}

async fn set_up(backend: &Backend) {
    let files = vec![
        file("shop/v1/orders.proto", ORDERS),
        file("shop/v1/money.proto", MONEY),
    ];
    ask(backend, SchemaAdd { cluster: ID, files })
        .await
        .unwrap();
    let save = ProfileSave {
        cluster: ID,
        profile: profile(),
    };
    ask(backend, save).await.unwrap();
}

#[tokio::test]
async fn files_are_added_together_and_an_imported_one_stays() {
    let (backend, _dir) = backend("nats://127.0.0.1:1").await;
    set_up(&backend).await;
    let bad = vec![
        file("a.proto", "syntax = \"proto3\"; message A {}"),
        file("b.proto", "syntax = \"proto3\";\nmessage B { nope x = 1; }"),
    ];
    let add = SchemaAdd {
        cluster: ID,
        files: bad,
    };
    let error = ask(&backend, add).await.unwrap_err();
    assert!(error.to_string().contains("b.proto:2:"), "{error}");
    let list = ask(&backend, SchemaList { cluster: ID }).await.unwrap();
    assert_eq!(list.len(), 2, "all or nothing");
    assert_eq!(list[1].methods.len(), 2);
    let delete = |path: &str| SchemaDelete {
        cluster: ID,
        path: path.into(),
    };
    let error = ask(&backend, delete("shop/v1/money.proto"))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("shop/v1/orders.proto"),
        "{error}"
    );
    ask(&backend, delete("shop/v1/orders.proto")).await.unwrap();
    ask(&backend, delete("shop/v1/money.proto")).await.unwrap();
    let large = SchemaAdd {
        cluster: ID,
        files: vec![file("c.proto", &" ".repeat((256 << 10) + 1))],
    };
    assert!(ask(&backend, large).await.is_err());
}

#[tokio::test]
async fn profiles_keep_their_order_and_reading_follows_changes() {
    let (backend, _dir) = backend("nats://127.0.0.1:1").await;
    set_up(&backend).await;
    let mut second = profile();
    second.name = "Second".into();
    second.calls = None;
    second.mappings = vec![Mapping {
        pattern: "rpc.>".into(),
        format: Format::Text,
    }];
    let save = |profile| ProfileSave {
        cluster: ID,
        profile,
    };
    let second = ask(&backend, save(second)).await.unwrap();
    let body = [0x0a, 1, b'a'];
    let subject = "rpc.Orders.web.Get";
    let payload = read::read_payload(&backend, ID, subject, &[], &body).await;
    let (line, format) = read::preview(&payload);
    assert_eq!(format, "shop.v1.GetOrderRequest");
    assert_eq!(line, r#"{"orderId": "a"}"#);
    let order = ProfileSetOrder {
        cluster: ID,
        ids: vec![second],
    };
    ask(&backend, order).await.unwrap();
    let names: Vec<_> = ask(&backend, ProfileList { cluster: ID })
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, ["Second", "Shop"]);
    let payload = read::read_payload(&backend, ID, subject, &[], &body).await;
    assert_eq!(read::preview(&payload).1, "Text", "the first rule wins");
    let draft = Draft {
        subject: subject.into(),
        body: r#"{"orderId":"a"}"#.into(),
        encoding: Encoding::Protobuf {
            type_name: "shop.v1.GetOrderRequest".into(),
        },
        headers: Vec::new(),
    };
    let bytes = encode::encode_draft(&backend, ID, &draft).await.unwrap();
    assert_eq!(bytes, body);
}

/// Many previews must not ask the database for the rules each time.
#[tokio::test]
async fn previews_are_quick() {
    let (backend, _dir) = backend("nats://127.0.0.1:1").await;
    set_up(&backend).await;
    let body = [0x0a, 1, b'a'];
    let start = std::time::Instant::now();
    for _ in 0..5000 {
        let payload = read::read_payload(&backend, ID, "rpc.Orders.web.Get", &[], &body).await;
        read::preview(&payload);
    }
    // A debug build on a busy computer; a release build is many times quicker.
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.insert(*name, *value);
    }
    map
}

async fn send(
    client: &Client,
    subject: &str,
    reply: Option<&str>,
    h: &[(&str, &str)],
    body: Vec<u8>,
) {
    let (subject, h) = (subject.to_owned(), headers(h));
    match reply {
        Some(reply) => {
            client
                .publish_with_reply_and_headers(subject, reply.to_owned(), h, body.into())
                .await
        }
        None => client.publish_with_headers(subject, h, body.into()).await,
    }
    .unwrap();
}

/// Answers `Get` at once: an error for the order `missing`, nothing for `silent`.
async fn callee(client: Client, order: Vec<u8>, error: Vec<u8>) {
    let mut requests = client.subscribe("rpc.Orders.*.Get").await.unwrap();
    client.flush().await.unwrap();
    tokio::spawn(async move {
        while let Some(request) = requests.next().await {
            let Some(reply) = request.reply.as_ref().map(ToString::to_string) else {
                continue;
            };
            if request.payload.ends_with(b"silent") {
                continue;
            }
            let (status, body) = if request.payload.ends_with(b"missing") {
                ("5", error.clone())
            } else {
                ("0", order.clone())
            };
            send(&client, &reply, None, &[("Rpc-Status", status)], body).await;
        }
    });
}

async fn bytes(backend: &Backend, type_name: &str, json: &str) -> Vec<u8> {
    let draft = Draft {
        subject: "x".into(),
        body: json.into(),
        encoding: Encoding::Protobuf {
            type_name: type_name.into(),
        },
        headers: Vec::new(),
    };
    encode::encode_draft(backend, ID, &draft).await.unwrap()
}

async fn started(listener: &mut Listener) {
    let first = tokio::time::timeout(Duration::from_secs(10), listener.next()).await;
    assert_eq!(first.unwrap(), Some(LiveEvent::Started));
    // Said once the subscriptions are written, not once the server has them.
    tokio::time::sleep(Duration::from_millis(300)).await;
}

/// Takes events until the recorded calls are as wanted.
async fn until(
    backend: &Backend,
    listener: &mut Listener,
    wanted: impl Fn(&[Call]) -> bool,
) -> Vec<Call> {
    let list = || CallList {
        cluster: ID,
        search: String::new(),
        limit: 1000,
    };
    let end = tokio::time::Instant::now() + Duration::from_secs(45);
    loop {
        let calls = ask(backend, list()).await.unwrap();
        if wanted(&calls) {
            return calls;
        }
        assert!(tokio::time::Instant::now() < end, "{calls:#?}");
        let next = tokio::time::timeout(Duration::from_millis(500), listener.next()).await;
        if let Ok(Some(LiveEvent::Ended { error })) = next {
            panic!("{error:?}");
        }
    }
}

async fn frames(backend: &Backend, id: &str) -> Vec<Frame> {
    let op = CallFrames {
        cluster: ID,
        id: id.into(),
    };
    ask(backend, op).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn calls_of_two_clients_are_recorded() {
    let Some(server) = server().await else {
        return;
    };
    let url = format!("nats://127.0.0.1:{}", server.port);
    let (backend, _dir) = backend(&url).await;
    set_up(&backend).await;
    let order = bytes(&backend, "shop.v1.Order", r#"{"orderId":"o-1"}"#).await;
    let error = bytes(
        &backend,
        "shop.v1.Error",
        r#"{"code":5,"message":"no such order"}"#,
    )
    .await;
    let get = |id| {
        let json = format!("{{\"orderId\":\"{id}\"}}");
        let backend = backend.clone();
        async move { bytes(&backend, "shop.v1.GetOrderRequest", &json).await }
    };
    let caller = async_nats::connect(&url).await.unwrap();
    callee(async_nats::connect(&url).await.unwrap(), order, error).await;
    let who = Caller::Local;
    let mut listener = backend
        .listen(&who, Listen::Calls { cluster: ID })
        .await
        .unwrap();
    started(&mut listener).await;

    for (call, id) in [("ok", "o-1"), ("error", "missing"), ("silent", "silent")] {
        let reply = format!("_INBOX.web.{call}");
        let body = get(id).await;
        send(
            &caller,
            "rpc.Orders.web.Get",
            Some(&reply),
            &[("Rpc-Id", call)],
            body,
        )
        .await;
    }

    // A two-way stream, whose frames come over three subscriptions.
    let window = bytes(&backend, "shop.v1.Window", r#"{"receiveWindow":8}"#).await;
    let item = bytes(&backend, "shop.v1.Item", r#"{"data":"x"}"#).await;
    let mut batch = Vec::new();
    for _ in 0..3 {
        batch.push(item.len() as u8);
        batch.extend(&item);
    }
    let mut opened = caller.subscribe("rpc.Orders.*.Watch").await.unwrap();
    let up = "stream.web.s1.up";
    let down = "_INBOX.web.str.s1";
    let reply = "_INBOX.web.watch";
    let open = [("Rpc-Id", "stream"), ("Rpc-Frame", "open")];
    send(
        &caller,
        "rpc.Orders.web.Watch",
        Some(reply),
        &open,
        window.clone(),
    )
    .await;
    // The callee answers only once it has the request, as a real one would.
    opened.next().await.unwrap();
    let other = async_nats::connect(&url).await.unwrap();
    let data = |seq| [("Rpc-Frame", "data"), ("Rpc-Seq", seq)];
    send(&other, reply, None, &[("Rpc-Frame", "ack")], window).await;
    send(&other, down, None, &data("1"), item.clone()).await;
    let three = [("Rpc-Frame", "data"), ("Rpc-Seq", "2"), ("Rpc-Count", "3")];
    send(&other, down, None, &three, batch).await;
    send(&other, down, None, &data("8"), item.clone()).await;
    other.flush().await.unwrap();
    send(&caller, up, None, &data("1"), item.clone()).await;
    caller.flush().await.unwrap();

    let calls = until(&backend, &mut listener, |calls| {
        let state = |id: &str| {
            calls
                .iter()
                .find(|c| c.id == id)
                .map(|c| (c.frames, c.outcome.clone()))
        };
        state("ok") == Some((2, Outcome::Ok))
            && matches!(state("error"), Some((2, Outcome::Error { .. })))
            && state("stream") == Some((6, Outcome::Gap))
            // Nobody answers: after a while that is what it is.
            && state("silent") == Some((1, Outcome::NoReply))
    })
    .await;
    let of = |id: &str| calls.iter().find(|c| c.id == id).unwrap();
    assert_eq!(
        of("error").outcome,
        Outcome::Error {
            code: 5,
            text: "no such order".into()
        }
    );
    assert_eq!(of("ok").caller.as_deref(), Some("web"));
    let stream = frames(&backend, "stream").await;
    let downs: Vec<_> = stream
        .iter()
        .filter(|f| f.direction == Direction::Down && f.kind == FrameKind::Data)
        .map(|f| (f.seq.unwrap(), f.count, f.expected))
        .collect();
    assert_eq!(downs, [(1, 1, None), (2, 3, None), (8, 1, Some(5))]);
    assert_eq!(stream[0].kind, FrameKind::Open);
    let Reading::Protobuf { messages, .. } =
        &stream.iter().find(|f| f.count == 3).unwrap().payload.read
    else {
        panic!("a batch reads as its messages")
    };
    assert_eq!(messages.len(), 3);

    // Many at once: a reply is often taken before its request.
    ask(&backend, CallsClear { cluster: ID }).await.unwrap();
    let body = get("o-1").await;
    for i in 0..300 {
        let (reply, id) = (format!("_INBOX.web.n{i}"), format!("n{i}"));
        let h = [("Rpc-Id", id.as_str())];
        send(
            &caller,
            "rpc.Orders.web.Get",
            Some(&reply),
            &h,
            body.clone(),
        )
        .await;
    }
    // Streams that answer before the recorder can have seen them open.
    for i in 0..50 {
        let id = format!("s{i}x");
        let (reply, down) = (format!("_INBOX.web.w{i}"), format!("_INBOX.web.str.{id}"));
        let h = [("Rpc-Id", id.as_str()), ("Rpc-Frame", "open")];
        send(
            &caller,
            "rpc.Orders.web.Watch",
            Some(&reply),
            &h,
            Vec::new(),
        )
        .await;
        for seq in ["1", "2", "3"] {
            let h = [
                ("Rpc-Id", id.as_str()),
                ("Rpc-Frame", "data"),
                ("Rpc-Seq", seq),
            ];
            send(&caller, &down, None, &h, item.clone()).await;
        }
    }
    caller.flush().await.unwrap();
    until(&backend, &mut listener, |calls| {
        calls.len() == 350
            && calls.iter().all(|c| match c.id.starts_with('n') {
                true => (c.frames, &c.outcome) == (2, &Outcome::Ok),
                false => (c.frames, &c.outcome) == (4, &Outcome::Running),
            })
    })
    .await;
    for i in 0..50 {
        let seqs: Vec<_> = frames(&backend, &format!("s{i}x"))
            .await
            .iter()
            .filter_map(|f| f.seq)
            .collect();
        assert_eq!(seqs, [1, 2, 3]);
    }
}

/// Schemas and a profile, then everything that reads or writes Protobuf: recorded
/// calls, a JSON draft, stored messages and the value of a key.
#[tokio::test(flavor = "multi_thread")]
async fn protobuf_from_the_schema_to_every_screen() {
    let Some(server) = server().await else {
        return;
    };
    let url = format!("nats://127.0.0.1:{}", server.port);
    let (backend, _dir) = backend(&url).await;
    let files = vec![
        file("shop/v1/orders.proto", ORDERS),
        file("shop/v1/money.proto", MONEY),
    ];
    ask(&backend, SchemaAdd { cluster: ID, files })
        .await
        .unwrap();
    // As a new profile is: no pattern for the way back, so the inboxes are watched.
    let mut profile = profile();
    let calls = profile.calls.as_mut().unwrap();
    (calls.down, calls.inboxes) = (String::new(), true);
    profile.mappings = ["orders.>", "$KV.orders.>"]
        .map(|pattern| Mapping {
            pattern: pattern.into(),
            format: Format::Protobuf {
                type_name: "shop.v1.Order".into(),
                reply_type: None,
            },
        })
        .to_vec();
    let save = |profile: &Profile| ProfileSave {
        cluster: ID,
        profile: profile.clone(),
    };
    profile.id = ask(&backend, save(&profile)).await.unwrap();

    let order = bytes(&backend, "shop.v1.Order", r#"{"orderId":"o-1"}"#).await;
    let request = bytes(&backend, "shop.v1.GetOrderRequest", r#"{"orderId":"o-1"}"#).await;
    let nats = async_nats::connect(&url).await.unwrap();
    callee(
        async_nats::connect(&url).await.unwrap(),
        order.clone(),
        order.clone(),
    )
    .await;
    let web = async_nats::connect(&url).await.unwrap();
    let mobile = async_nats::connect(&url).await.unwrap();
    let listen = Listen::Calls { cluster: ID };
    let mut listener = backend
        .listen(&Caller::Local, listen.clone())
        .await
        .unwrap();
    started(&mut listener).await;
    for (client, name) in [(&web, "web"), (&mobile, "mobile")] {
        let subject = format!("rpc.Orders.{name}.Get");
        let reply = format!("_INBOX.{name}.one");
        let id = [("Rpc-Id", name)];
        send(client, &subject, Some(&reply), &id, request.clone()).await;
    }
    let recorded = until(&backend, &mut listener, |calls| {
        calls.len() == 2 && calls.iter().all(|c| c.outcome == Outcome::Ok)
    })
    .await;
    let unary = recorded.iter().find(|c| c.id == "mobile").unwrap();
    assert_eq!(unary.caller.as_deref(), Some("mobile"));
    assert_eq!(unary.method.as_ref().unwrap().path, "shop.v1.Orders/Get");
    drop(listener);

    // The two-way stream has its own subjects in both directions.
    profile.calls.as_mut().unwrap().down = "_INBOX.{caller}.str.{stream}".into();
    ask(&backend, save(&profile)).await.unwrap();
    let mut listener = backend.listen(&Caller::Local, listen).await.unwrap();
    started(&mut listener).await;
    let window = bytes(&backend, "shop.v1.Window", r#"{"receiveWindow":8}"#).await;
    let item = bytes(&backend, "shop.v1.Item", r#"{"data":"x"}"#).await;
    let mut opened = nats.subscribe("rpc.Orders.*.Watch").await.unwrap();
    nats.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let reply = "_INBOX.web.watch";
    let open = [("Rpc-Id", "watch"), ("Rpc-Frame", "open")];
    send(
        &web,
        "rpc.Orders.web.Watch",
        Some(reply),
        &open,
        window.clone(),
    )
    .await;
    opened.next().await.unwrap();
    send(&mobile, reply, None, &[("Rpc-Frame", "ack")], window).await;
    let data = [("Rpc-Frame", "data"), ("Rpc-Seq", "1")];
    send(&mobile, "_INBOX.web.str.s1", None, &data, item.clone()).await;
    mobile.flush().await.unwrap();
    send(&web, "stream.web.s1.up", None, &data, item.clone()).await;
    until(&backend, &mut listener, |calls| {
        calls.iter().any(|c| c.id == "watch" && c.frames == 4)
    })
    .await;
    for frame in frames(&backend, "watch").await {
        assert!(
            matches!(frame.payload.read, Reading::Protobuf { .. }),
            "{frame:?}"
        );
    }
    drop(listener);

    // A JSON draft leaves as Protobuf, because its subject says so.
    let js = async_nats::jetstream::new(nats.clone());
    js.create_stream(async_nats::jetstream::stream::Config {
        name: "ORDERS".into(),
        subjects: vec!["orders.>".into()],
        allow_direct: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let mut heard = nats.subscribe("orders.new").await.unwrap();
    // A flush only writes: the server takes the subscription in a moment later.
    nats.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let publish = Publish {
        cluster: ID,
        draft: Draft {
            subject: "orders.new".into(),
            headers: Vec::new(),
            body: r#"{"orderId":"o-2","total":{"units":5}}"#.into(),
            encoding: Encoding::Auto,
        },
        confirm: true,
    };
    let sent = ask(&backend, publish).await.unwrap();
    let arrived = tokio::time::timeout(Duration::from_secs(5), heard.next())
        .await
        .unwrap()
        .unwrap();
    let expected = bytes(
        &backend,
        "shop.v1.Order",
        r#"{"orderId":"o-2","total":{"units":5}}"#,
    )
    .await;
    assert_eq!(arrived.payload, expected);
    assert_eq!(arrived.payload[0], 0x0a, "the first field, not a brace");

    let (stream, seq) = sent.stored.unwrap();
    assert_eq!(stream, "ORDERS");
    let list = MessageList {
        cluster: ID,
        stream: stream.clone(),
        from: relay_api::jetstream::From::Newest,
        subject: None,
        search: "o-2".into(),
        limit: 10,
        scan_limit: 100,
    };
    let page = ask(&backend, list).await.unwrap();
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0].format, "shop.v1.Order");
    assert!(page.rows[0].preview.contains("\"o-2\""), "{page:?}");
    let get = MessageGet {
        cluster: ID,
        stream,
        seq,
    };
    let stored = ask(&backend, get).await.unwrap();
    let Reading::Protobuf {
        type_name,
        messages,
        unknown_fields,
    } = stored.payload.read
    else {
        panic!("{:?}", stored.payload.read)
    };
    assert_eq!(
        (type_name.as_str(), unknown_fields),
        ("shop.v1.Order", false)
    );
    assert!(messages[0].contains("\"o-2\""), "{messages:?}");

    // The value of a key of a bucket, read by the mapping of its subject.
    let bucket = js
        .create_key_value(async_nats::jetstream::kv::Config {
            bucket: "orders".into(),
            history: 5,
            ..Default::default()
        })
        .await
        .unwrap();
    bucket.put("eu.o-1", order.into()).await.unwrap();
    let history = KeyHistory {
        cluster: ID,
        bucket: "orders".into(),
        key: "eu.o-1".into(),
    };
    let revisions = ask(&backend, history).await.unwrap();
    let value = revisions[0].value.as_ref().unwrap();
    assert!(
        matches!(&value.read, Reading::Protobuf { type_name, messages, .. }
            if type_name == "shop.v1.Order" && messages[0].contains("\"o-1\"")),
        "{value:?}"
    );
}
