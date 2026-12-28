//! The key-value store and messages against a real server.
//! `RELAY_TEST_NATS_SERVER` holds the path of a `nats-server`; without it these
//! tests say so and pass.

use futures_util::StreamExt as _;
use queria_sqlite::prelude::*;
use relay_api::clusters::ClusterConfig;
use relay_api::jetstream::Storage;
use relay_api::kv::*;
use relay_api::messages::*;
use relay_api::{ApiError, Blob, Caller, ClusterId, Listen, LiveEvent, Op};
use relay_backend::schema::Cluster;
use relay_backend::{Backend, Config, Listener};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Server {
    process: Child,
    url: String,
    monitor: String,
    _store: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

async fn server() -> Option<Server> {
    server_with(None).await
}

/// A server, with a configuration file holding `config` if there is one.
async fn server_with(config: Option<&str>) -> Option<Server> {
    let Ok(program) = std::env::var("RELAY_TEST_NATS_SERVER") else {
        eprintln!("RELAY_TEST_NATS_SERVER is not set: nothing is tried against a server.");
        return None;
    };
    let free = || {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    };
    let (port, monitor) = (free(), free());
    let store = tempfile::tempdir().unwrap();
    let mut command = Command::new(program);
    if let Some(config) = config {
        let file = store.path().join("server.conf");
        std::fs::write(&file, config).unwrap();
        command.arg("-c").arg(file);
    }
    let process = command
        .args(["-a", "127.0.0.1", "-js", "-p", &port.to_string()])
        .args(["-m", &monitor.to_string(), "-sd"])
        .arg(store.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the server starts");
    let server = Server {
        process,
        url: format!("127.0.0.1:{port}"),
        monitor: format!("127.0.0.1:{monitor}"),
        _store: store,
    };
    let started = Instant::now();
    while std::net::TcpStream::connect(&server.url).is_err() {
        assert!(started.elapsed() < Duration::from_secs(10), "no server");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Some(server)
}

/// A backend that knows the server as cluster 1.
struct Relay {
    backend: Backend,
    nats: async_nats::Client,
    js: async_nats::jetstream::Context,
    _data: tempfile::TempDir,
}

#[queries]
async fn relay(server: &Server) -> Relay {
    let data = tempfile::tempdir().unwrap();
    let backend = Backend::open(Config {
        data_dir: data.path().to_owned(),
        key: Some([1; 32]),
        ldap: None,
    })
    .await
    .unwrap();
    let config = serde_json::to_string(&ClusterConfig {
        name: "test".into(),
        urls: vec![format!("nats://{}", server.url)],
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
    let nats = async_nats::connect(&server.url).await.unwrap();
    Relay {
        backend,
        js: async_nats::jetstream::new(nats.clone()),
        nats,
        _data: data,
    }
}

const CLUSTER: ClusterId = ClusterId(1);

/// Gives the server time to take in a subscription of the test's own client.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(200)).await;
}

impl Relay {
    async fn ask<O: Op>(&self, op: O) -> Result<O::Out, ApiError> {
        let body = serde_json::to_string(&op).unwrap();
        let answer = self.backend.call(&Caller::Local, O::NAME, &body).await?;
        Ok(serde_json::from_str(&answer).unwrap())
    }

    async fn consumers(&self, stream: &str) -> usize {
        let mut stream = self.js.get_stream(stream).await.unwrap();
        stream.info().await.unwrap().state.consumer_count
    }

    async fn put(&self, key: &str, value: &str, expect: Expect) -> Result<u64, ApiError> {
        self.ask(KeyPut {
            cluster: CLUSTER,
            bucket: "FLAGS".into(),
            key: key.into(),
            value: Blob(value.as_bytes().to_vec()),
            expect,
        })
        .await
    }

    async fn keys(
        &self,
        search: &str,
        deleted: bool,
        after: Option<String>,
        limit: u32,
    ) -> KeyPage {
        self.ask(KeyList {
            cluster: CLUSTER,
            bucket: "FLAGS".into(),
            search: search.into(),
            deleted,
            after,
            limit,
        })
        .await
        .unwrap()
    }
}

fn bucket() -> BucketConfig {
    BucketConfig {
        name: "FLAGS".into(),
        description: "Switches".into(),
        history: 5,
        ttl_ms: None,
        max_bytes: None,
        max_value_size: None,
        storage: Storage::File,
        replicas: 1,
    }
}

fn names(page: &KeyPage) -> Vec<&str> {
    page.rows.iter().map(|r| r.key.as_str()).collect()
}

async fn next(listener: &mut Listener) -> LiveEvent {
    tokio::time::timeout(Duration::from_secs(5), listener.next())
        .await
        .expect("an event in time")
        .expect("it goes on")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bucket_from_creation_to_deletion() {
    let Some(server) = server().await else { return };
    let relay = relay(&server).await;
    let create = || BucketCreate {
        cluster: CLUSTER,
        config: bucket(),
    };
    relay.ask(create()).await.unwrap();
    assert!(matches!(
        relay.ask(create()).await,
        Err(ApiError::Conflict(_))
    ));

    // A setting that the form does not show survives an update.
    let mut stream = relay.js.get_stream("KV_FLAGS").await.unwrap();
    let mut config = stream.info().await.unwrap().config.clone();
    config.compression = Some(async_nats::jetstream::stream::Compression::S2);
    relay.js.update_stream(config).await.unwrap();
    let mut changed = bucket();
    changed.history = 3;
    changed.ttl_ms = Some(60_000);
    let update = BucketUpdate {
        cluster: CLUSTER,
        config: changed.clone(),
    };
    relay.ask(update).await.unwrap();
    let config = stream.info().await.unwrap().config.clone();
    assert!(config.compression.is_some());
    let listed = relay.ask(BucketList { cluster: CLUSTER }).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].config, changed);

    let mut changes = relay
        .backend
        .listen(
            &Caller::Local,
            Listen::Keys {
                cluster: CLUSTER,
                bucket: "FLAGS".into(),
                pattern: "shop.>".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(next(&mut changes).await, LiveEvent::Started);

    let first = relay.put("shop.a", "1", Expect::New).await.unwrap();
    let LiveEvent::Key(row) = next(&mut changes).await else {
        panic!("a change")
    };
    assert_eq!(
        (row.key.as_str(), row.revision, row.size),
        ("shop.a", first, 1)
    );
    drop(changes);

    let again = relay.put("shop.a", "x", Expect::New).await;
    assert!(
        matches!(&again, Err(ApiError::Conflict(t)) if t.contains(&first.to_string())),
        "{again:?}"
    );
    let second = relay
        .put("shop.a", "22", Expect::Revision { revision: first })
        .await
        .unwrap();
    let stale = relay
        .put("shop.a", "3", Expect::Revision { revision: first })
        .await;
    let text = format!("had revision {first}, now it is {second}");
    assert!(
        matches!(&stale, Err(ApiError::Conflict(t)) if t.contains(&text)),
        "{stale:?}"
    );
    relay
        .put("shop.b", "{\"on\":true}", Expect::Anything)
        .await
        .unwrap();
    for key in ["z", "other.c", "shop.c"] {
        relay.put(key, "v", Expect::New).await.unwrap();
    }

    let delete = |expect| KeyDelete {
        cluster: CLUSTER,
        bucket: "FLAGS".into(),
        key: "shop.b".into(),
        expect,
    };
    let stale = relay.ask(delete(Expect::Revision { revision: 1 })).await;
    assert!(matches!(stale, Err(ApiError::Conflict(_))), "{stale:?}");
    relay.ask(delete(Expect::Anything)).await.unwrap();

    let page = relay.keys("", false, None, 2).await;
    assert_eq!(names(&page), ["other.c", "shop.a"]);
    assert_eq!(page.after.as_deref(), Some("shop.a"));
    assert_eq!(page.rows[1].size, 2);
    let page = relay.keys("", false, page.after, 2).await;
    assert_eq!(names(&page), ["shop.c", "z"]);
    assert_eq!(page.after, None);
    let all = relay.keys("shop.*", true, None, 10).await;
    assert_eq!(names(&all), ["shop.a", "shop.b", "shop.c"]);
    assert_eq!(all.rows[1].operation, Operation::Delete);
    assert_eq!(
        names(&relay.keys("HER", false, None, 10).await),
        ["other.c"]
    );

    let history = relay
        .ask(KeyHistory {
            cluster: CLUSTER,
            bucket: "FLAGS".into(),
            key: "shop.b".into(),
        })
        .await
        .unwrap();
    assert_eq!(history[0].operation, Operation::Delete);
    assert!(history[0].value.is_none() && history[0].revision > history[1].revision);
    let value = history[1].value.as_ref().unwrap();
    assert!(
        matches!(value.read, Reading::Json { .. }),
        "{:?}",
        value.read
    );

    // A deleted key can be made again as a new one.
    relay.put("shop.b", "back", Expect::New).await.unwrap();
    relay
        .ask(KeyPurge {
            cluster: CLUSTER,
            bucket: "FLAGS".into(),
            key: "shop.b".into(),
            expect: Expect::Anything,
        })
        .await
        .unwrap();
    let history = relay
        .ask(KeyHistory {
            cluster: CLUSTER,
            bucket: "FLAGS".into(),
            key: "shop.b".into(),
        })
        .await
        .unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].operation, Operation::Purge);

    // The listener, the lists and the histories left no consumer.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(relay.consumers("KV_FLAGS").await, 0);

    let gone = relay.keys_of("NOPE").await;
    assert!(matches!(gone, Err(ApiError::NotFound(_))), "{gone:?}");
    relay
        .ask(BucketDelete {
            cluster: CLUSTER,
            bucket: "FLAGS".into(),
        })
        .await
        .unwrap();
    assert!(
        relay
            .ask(BucketList { cluster: CLUSTER })
            .await
            .unwrap()
            .is_empty()
    );
}

impl Relay {
    async fn keys_of(&self, bucket: &str) -> Result<KeyPage, ApiError> {
        self.ask(KeyList {
            cluster: CLUSTER,
            bucket: bucket.into(),
            search: String::new(),
            deleted: false,
            after: None,
            limit: 10,
        })
        .await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn more_keys_than_one_answer_of_the_server_holds_are_paged_in_order() {
    let Some(server) = server().await else { return };
    let relay = relay(&server).await;
    let mut config = bucket();
    config.storage = Storage::Memory;
    relay
        .ask(BucketCreate {
            cluster: CLUSTER,
            config,
        })
        .await
        .unwrap();
    // The server names at most 100,000 subjects in one answer.
    for i in 0..101_000 {
        relay
            .nats
            .publish(format!("$KV.FLAGS.k{i:06}"), "v".into())
            .await
            .unwrap();
    }
    relay.nats.flush().await.unwrap();
    let mut stream = relay.js.get_stream("KV_FLAGS").await.unwrap();
    while stream.info().await.unwrap().state.messages < 101_000 {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let started = Instant::now();
    let page = relay.keys("", false, None, 200).await;
    eprintln!("a page of 101,000 keys took {:?}", started.elapsed());
    assert_eq!(page.rows.len(), 200);
    assert_eq!(page.rows[0].key, "k000000");
    assert_eq!(page.after.as_deref(), Some("k000199"));
    let page = relay.keys("", false, Some("k100899".into()), 200).await;
    assert_eq!(names(&page).first(), Some(&"k100900"));
    assert_eq!(page.rows.len(), 100);
    assert_eq!(page.after, None);
    assert_eq!(relay.consumers("KV_FLAGS").await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn publishing_and_requesting_tell_their_failures_apart() {
    let Some(server) = server().await else { return };
    let relay = relay(&server).await;
    let draft = |subject: &str| Draft {
        subject: subject.into(),
        headers: vec![("Tag".into(), "a".into()), ("Tag".into(), "b".into())],
        body: "{\"id\":1}".into(),
        encoding: Encoding::Auto,
    };
    let publish = |subject: &str, confirm| Publish {
        cluster: CLUSTER,
        draft: draft(subject),
        confirm,
    };
    let request = |subject: &str| Request {
        cluster: CLUSTER,
        draft: draft(subject),
        timeout_ms: 500,
    };
    let sent = relay.ask(publish("orders.new", false)).await.unwrap();
    assert_eq!((sent.stored, sent.size), (None, 8));
    let none = relay.ask(publish("orders.new", true)).await;
    assert!(matches!(none, Err(ApiError::NotFound(_))), "{none:?}");
    assert!(matches!(
        relay.ask(request("orders.new")).await,
        Err(ApiError::NoResponders)
    ));
    assert!(matches!(
        relay.ask(publish("orders.*", false)).await,
        Err(ApiError::Invalid(_))
    ));
    let mut large = publish("orders.new", false);
    large.draft.body = "x".repeat(2 * 1024 * 1024);
    assert!(matches!(relay.ask(large).await, Err(ApiError::Invalid(_))));

    // Somebody who listens and says nothing.
    let silent = relay.nats.subscribe("silent").await.unwrap();
    settle().await;
    let late = relay.ask(request("silent")).await;
    assert!(matches!(late, Err(ApiError::Timeout(_))), "{late:?}");
    let none = relay.ask(publish("silent", true)).await;
    assert!(matches!(none, Err(ApiError::NotFound(_))), "{none:?}");
    drop(silent);

    let mut echo = relay.nats.subscribe("echo").await.unwrap();
    settle().await;
    let client = relay.nats.clone();
    tokio::spawn(async move {
        while let Some(message) = echo.next().await {
            let mut headers = async_nats::HeaderMap::new();
            headers.insert("Nats-Service-Error", "no such order");
            let tags = message.headers.unwrap().get_all("Tag").count();
            client
                .publish_with_headers(message.reply.unwrap(), headers, tags.to_string().into())
                .await
                .unwrap();
        }
    });
    let reply = relay.ask(request("echo")).await.unwrap();
    assert_eq!(reply.payload.bytes.0, b"2", "both values of the header");
    assert!(reply.headers.iter().any(|(n, _)| n == "Nats-Service-Error"));

    relay
        .js
        .create_stream(async_nats::jetstream::stream::Config {
            name: "ORDERS".into(),
            subjects: vec!["orders.>".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    let stored = relay.ask(publish("orders.new", true)).await.unwrap();
    assert_eq!(stored.stored, Some(("ORDERS".into(), 1)));
    assert_eq!(relay.consumers("ORDERS").await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn watching_cuts_bodies_and_ends_with_the_listener() {
    let Some(server) = server().await else { return };
    let relay = relay(&server).await;
    let watch = Listen::Messages {
        cluster: CLUSTER,
        subjects: vec!["orders.*".into(), "users.>".into()],
    };
    let mut listener = relay.backend.listen(&Caller::Local, watch).await.unwrap();
    assert_eq!(next(&mut listener).await, LiveEvent::Started);
    // Relay's flush only writes, so on a busy computer the server may not have the
    // subscriptions yet.
    settle().await;
    let body = "x".repeat(40_000);
    relay.nats.publish("orders.new", body.into()).await.unwrap();
    relay
        .nats
        .publish("users.a.b", "{\"n\": 1}".into())
        .await
        .unwrap();
    let mut seen = Vec::new();
    for _ in 0..2 {
        let LiveEvent::Message(message) = next(&mut listener).await else {
            panic!("a message")
        };
        seen.push(message);
    }
    seen.sort_by(|a, b| a.subject.cmp(&b.subject));
    assert_eq!(seen[0].size, 40_000);
    assert_eq!(seen[0].body.0.len(), 16 * 1024);
    assert_eq!(seen[1].format, "JSON");
    assert_eq!(seen[1].preview, "{\"n\": 1}");
    let mut numbers: Vec<_> = seen.iter().map(|m| m.nr).collect();
    numbers.sort();
    assert_eq!(numbers, [1, 2]);

    drop(listener);
    // Nobody is left on the subject once the unsubscribe arrived.
    let started = Instant::now();
    loop {
        let answer = relay.nats.request("orders.new", "".into()).await;
        if let Err(error) = answer
            && error.kind() == async_nats::RequestErrorKind::NoResponders
        {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "still listened"
        );
    }
}

/// A second program writes while this one holds a revision: what each expectation
/// does then.
#[tokio::test(flavor = "multi_thread")]
async fn every_expectation_against_a_key_that_somebody_else_changed() {
    let Some(server) = server().await else { return };
    let relay = relay(&server).await;
    relay
        .ask(BucketCreate {
            cluster: CLUSTER,
            config: bucket(),
        })
        .await
        .unwrap();
    // The other writes without Relay.
    let other = relay.js.get_key_value("FLAGS").await.unwrap();
    let conflict = |answer: Result<u64, ApiError>| {
        assert!(matches!(answer, Err(ApiError::Conflict(_))), "{answer:?}");
    };

    other.put("k", "theirs".into()).await.unwrap();
    conflict(relay.put("k", "mine", Expect::New).await);
    let had = relay.put("k", "mine", Expect::Anything).await.unwrap();
    let now = other.put("k", "theirs".into()).await.unwrap();
    conflict(
        relay
            .put("k", "mine", Expect::Revision { revision: had })
            .await,
    );
    for purge in [false, true] {
        let answer = relay
            .remove("k", Expect::Revision { revision: had }, purge)
            .await;
        assert!(matches!(answer, Err(ApiError::Conflict(_))), "{answer:?}");
        let answer = relay.remove("k", Expect::New, purge).await;
        assert!(matches!(answer, Err(ApiError::Conflict(_))), "{answer:?}");
    }
    assert_eq!(other.entry("k").await.unwrap().unwrap().revision, now);
    relay
        .remove("k", Expect::Revision { revision: now }, false)
        .await
        .unwrap();
    // Deleted by this one, written again by the other: the old revision is no good.
    let again = other.put("k", "back".into()).await.unwrap();
    let marker = relay.history("k").await[1].revision;
    conflict(
        relay
            .put("k", "mine", Expect::Revision { revision: marker })
            .await,
    );

    // An old revision comes back as a new one, on the condition of the latest.
    let history = relay.history("k").await;
    let old = history
        .iter()
        .rfind(|r| r.value.is_some())
        .and_then(|r| r.value.clone())
        .unwrap();
    let restored = relay
        .ask(KeyPut {
            cluster: CLUSTER,
            bucket: "FLAGS".into(),
            key: "k".into(),
            value: old.bytes.clone(),
            expect: Expect::Revision { revision: again },
        })
        .await
        .unwrap();
    let history = relay.history("k").await;
    assert_eq!(history[0].revision, restored);
    assert_eq!(history[0].value.as_ref().unwrap().bytes, old.bytes);
    assert_eq!(history.len(), 5, "no more than the bucket keeps");

    // Anything goes through whatever happened.
    other.put("k", "theirs".into()).await.unwrap();
    relay.remove("k", Expect::Anything, true).await.unwrap();
    assert_eq!(relay.history("k").await.len(), 1);
    relay.put("k", "new", Expect::New).await.unwrap();
    assert_eq!(relay.consumers("KV_FLAGS").await, 0);
}

/// How many subscriptions the server holds, as its monitoring says.
async fn subscriptions(monitor: &str, subject: &str) -> usize {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let mut stream = tokio::net::TcpStream::connect(monitor).await.unwrap();
    let request =
        format!("GET /connz?subs=1 HTTP/1.1\r\nHost: {monitor}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    // The server writes `>` as `\u003e`.
    answer.matches(&format!("\"{subject}")).count()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flood_stays_bounded_and_the_subscription_goes_with_the_listener() {
    let Some(server) = server().await else { return };
    let relay = relay(&server).await;
    let watch = Listen::Messages {
        cluster: CLUSTER,
        subjects: vec!["flood.>".into()],
    };
    let mut listener = relay.backend.listen(&Caller::Local, watch).await.unwrap();
    assert_eq!(next(&mut listener).await, LiveEvent::Started);
    settle().await;
    assert_eq!(subscriptions(&server.monitor, "flood.").await, 1);

    // Nobody reads while it pours.
    const SENT: u64 = 100_000;
    let body = bytes::Bytes::from(vec![b'x'; 1024]);
    for _ in 0..SENT {
        relay.nats.publish("flood.a", body.clone()).await.unwrap();
    }
    relay.nats.flush().await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let (mut taken, mut dropped) = (0, 0);
    while let Ok(Some(event)) = tokio::time::timeout(Duration::from_secs(1), listener.next()).await
    {
        match event {
            LiveEvent::Message(_) => taken += 1,
            LiveEvent::Dropped { count } => dropped += count,
            other => panic!("{other:?}"),
        }
    }
    eprintln!("of {SENT}: {taken} taken, {dropped} told as dropped");
    // The queue to the screen and the one before it bound what is kept.
    assert!(taken <= 4096 + 1024 + 16, "{taken}");
    // Nothing goes unsaid: what was not shown was counted.
    assert_eq!(taken + dropped, SENT);

    drop(listener);
    let started = Instant::now();
    while subscriptions(&server.monitor, "flood.").await > 0 {
        assert!(started.elapsed() < Duration::from_secs(5), "still there");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

impl Relay {
    async fn remove(&self, key: &str, expect: Expect, purge: bool) -> Result<(), ApiError> {
        let (cluster, bucket, key) = (CLUSTER, "FLAGS".to_owned(), key.to_owned());
        if purge {
            self.ask(KeyPurge {
                cluster,
                bucket,
                key,
                expect,
            })
            .await
        } else {
            self.ask(KeyDelete {
                cluster,
                bucket,
                key,
                expect,
            })
            .await
        }
    }

    async fn history(&self, key: &str) -> Vec<Revision> {
        self.ask(KeyHistory {
            cluster: CLUSTER,
            bucket: "FLAGS".into(),
            key: key.into(),
        })
        .await
        .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_value_is_restored_whole_and_written_down() {
    let Some(server) = server().await else { return };
    let relay = relay(&server).await;
    relay
        .ask(BucketCreate {
            cluster: CLUSTER,
            config: bucket(),
        })
        .await
        .unwrap();
    // More than a screen ever gets.
    let large = "é".repeat(Payload::SHOWN);
    let old = relay.put("k", &large, Expect::New).await.unwrap();
    let now = relay.put("k", "small", Expect::Anything).await.unwrap();
    let restore = |revision, expect| KeyRestore {
        cluster: CLUSTER,
        bucket: "FLAGS".into(),
        key: "k".into(),
        revision,
        expect,
    };
    let stale = relay
        .ask(restore(old, Expect::Revision { revision: old }))
        .await;
    assert!(matches!(stale, Err(ApiError::Conflict(_))), "{stale:?}");
    let new = relay
        .ask(restore(old, Expect::Revision { revision: now }))
        .await
        .unwrap();
    let body = |revision| KeyBody {
        cluster: CLUSTER,
        bucket: "FLAGS".into(),
        key: "k".into(),
        revision,
    };
    assert_eq!(relay.ask(body(new)).await.unwrap().0, large.as_bytes());
    let none = relay.ask(restore(9999, Expect::Anything)).await;
    assert!(matches!(none, Err(ApiError::NotFound(_))), "{none:?}");
    // A revision of another key is not to be had through this one.
    let other = relay.put("other", "theirs", Expect::New).await.unwrap();
    let none = relay.ask(body(other)).await;
    assert!(matches!(none, Err(ApiError::NotFound(_))), "{none:?}");

    let written = relay
        .backend
        .store()
        .run(|db| relay_backend::schema::audit().order_by(|a| a.id).to_vec(db))
        .await
        .unwrap();
    let restored: Vec<_> = written
        .iter()
        .filter(|row| row.action == "KeyRestore" && row.error.is_none())
        .map(|row| row.target.as_str())
        .collect();
    assert_eq!(restored, [format!("FLAGS / k / revision {old}")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn watches_are_limited_and_given_back_when_they_end() {
    let Some(server) = server().await else { return };
    let relay = relay(&server).await;
    let watch = || Listen::Messages {
        cluster: CLUSTER,
        subjects: vec!["limit.>".into()],
    };
    let listen = async || relay.backend.listen(&Caller::Local, watch()).await.unwrap();
    let mut all = Vec::new();
    for _ in 0..8 {
        let mut listener = listen().await;
        assert_eq!(next(&mut listener).await, LiveEvent::Started);
        all.push(listener);
    }
    let LiveEvent::Ended { error } = next(&mut listen().await).await else {
        panic!("no ninth")
    };
    assert!(matches!(error, Some(ApiError::Unavailable(_))), "{error:?}");
    drop(all.pop());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(next(&mut listen().await).await, LiveEvent::Started);
}

#[queries]
async fn watch_refused(backend: &Backend, port_url: &str) -> Vec<LiveEvent> {
    use relay_api::clusters::{Auth, Secret};
    let config = serde_json::to_string(&ClusterConfig {
        name: "denied".into(),
        urls: vec![format!("nats://{port_url}")],
        ..ClusterConfig::default()
    })
    .unwrap();
    let mut with_user: ClusterConfig = serde_json::from_str(&config).unwrap();
    // The password is kept in the configuration here; Relay keeps it sealed.
    with_user.auth = Auth::Password {
        user: "relay".into(),
        password: Secret::New("secret".into()),
    };
    let config = serde_json::to_string(&with_user).unwrap();
    backend
        .store()
        .run(move |db| {
            insert!(Cluster {
                id: 1,
                name: "denied",
                config,
                created_ms: 0
            })
            .run(db)?;
            Ok(())
        })
        .await
        .unwrap();
    let watch = Listen::Messages {
        cluster: CLUSTER,
        subjects: vec!["open.>".into(), "private.>".into()],
    };
    let mut listener = backend.listen(&Caller::Local, watch).await.unwrap();
    let mut events = Vec::new();
    loop {
        let event = next(&mut listener).await;
        let over = matches!(event, LiveEvent::Ended { .. });
        events.push(event);
        if over {
            return events;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_subscription_ends_the_watch_and_names_the_subject() {
    let config = r#"
        authorization {
            users: [
                { user: relay, password: secret,
                  permissions: { subscribe: { deny: ["private.>"] } } }
            ]
        }
    "#;
    let Some(server) = server_with(Some(config)).await else {
        return;
    };
    let data = tempfile::tempdir().unwrap();
    let backend = Backend::open(Config {
        data_dir: data.path().to_owned(),
        key: Some([1; 32]),
        ldap: None,
    })
    .await
    .unwrap();
    let events = watch_refused(&backend, &server.url).await;
    let Some(LiveEvent::Ended {
        error: Some(ApiError::Forbidden(text)),
    }) = events.last()
    else {
        panic!("{events:?}")
    };
    assert!(text.contains("private.>"), "{text}");
}
