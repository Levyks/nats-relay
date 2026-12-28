//! Against a real server, when `RELAY_TEST_NATS_SERVER` holds the path of one.

use crate::schema::Cluster;
use crate::{Backend, Config};
use async_nats::jetstream;
use futures_util::StreamExt;
use queria_sqlite::prelude::*;
use relay_api::clusters::{Auth, ClusterConfig};
use relay_api::jetstream::*;
use relay_api::{ApiError, Caller, ClusterId, Op, Time};
use serde_json::{Value, json};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Killed when the test is over, also when it fails.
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
    client: async_nats::Client,
    js: jetstream::Context,
    _server: Server,
    _dir: tempfile::TempDir,
}

impl Relay {
    async fn call<O: Op>(&self, op: O) -> Result<O::Out, ApiError> {
        let body = serde_json::to_string(&op).unwrap();
        let answer = self.backend.call(&Caller::Local, O::NAME, &body).await?;
        Ok(serde_json::from_str(&answer).unwrap())
    }

    async fn api(&self, subject: &str, body: Value) -> Value {
        let answer: Value = self.js.request(subject.to_owned(), &body).await.unwrap();
        assert!(answer.get("error").is_none(), "{subject}: {answer}");
        answer
    }

    async fn publish(&self, subject: &str, body: String) {
        self.js
            .publish(subject.to_owned(), body.into())
            .await
            .unwrap()
            .await
            .unwrap();
    }

    async fn create(&self, config: &StreamConfig) {
        let config = config.clone();
        let cluster = self.cluster;
        self.call(StreamCreate { cluster, config }).await.unwrap();
    }

    async fn update(&self, config: &StreamConfig) {
        let config = config.clone();
        let cluster = self.cluster;
        self.call(StreamUpdate { cluster, config }).await.unwrap();
    }

    async fn delete_message(&self, stream: &str, seq: u64, erase: bool) {
        self.call(MessageDelete {
            cluster: self.cluster,
            stream: stream.into(),
            seq,
            erase,
        })
        .await
        .unwrap();
    }

    async fn purge(
        &self,
        stream: &str,
        subject: Option<&str>,
        before: Option<u64>,
        keep: Option<u64>,
    ) -> u64 {
        self.call(StreamPurge {
            cluster: self.cluster,
            stream: stream.into(),
            subject: subject.map(str::to_owned),
            before,
            keep,
        })
        .await
        .unwrap()
    }

    async fn page(
        &self,
        stream: &str,
        from: From,
        subject: Option<&str>,
        search: &str,
        limit: u32,
        scan_limit: u32,
    ) -> MessagePage {
        self.call(MessageList {
            cluster: self.cluster,
            stream: stream.into(),
            from,
            subject: subject.map(str::to_owned),
            search: search.into(),
            limit,
            scan_limit,
        })
        .await
        .unwrap()
    }

    async fn consumers(&self) -> Vec<Consumer> {
        let cluster = self.cluster;
        self.call(ConsumerList {
            cluster,
            stream: None,
        })
        .await
        .unwrap()
        .rows
    }

    async fn state(&self, stream: &str) -> Stream {
        self.call(StreamGet {
            cluster: self.cluster,
            stream: stream.into(),
        })
        .await
        .unwrap()
    }
}

fn seqs(page: &MessagePage) -> Vec<u64> {
    page.rows.iter().map(|r| r.seq).collect()
}

fn config(name: &str, allow_direct: bool) -> StreamConfig {
    StreamConfig {
        name: name.into(),
        subjects: vec![format!("{name}.>")],
        replicas: 1,
        allow_direct,
        duplicate_window_ms: 120_000,
        ..StreamConfig::default()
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
    let mut client = None;
    for _ in 0..100 {
        if let Ok(connected) = async_nats::connect(&url).await {
            client = Some(connected);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let client = client.expect("the server answers");
    let backend = Backend::open(Config {
        data_dir: dir.path().join("data"),
        key: Some([7; 32]),
        ldap: None,
    })
    .await
    .unwrap();
    let config = ClusterConfig {
        name: "test".into(),
        urls: vec![url],
        auth: Auth::None,
        ..ClusterConfig::default()
    };
    // Straight into the store: how clusters are added is another area's business.
    let cluster = add_cluster(&backend, serde_json::to_string(&config).unwrap()).await;
    Some(Relay {
        backend,
        cluster,
        js: jetstream::new(client.clone()),
        client,
        _server: server,
        _dir: dir,
    })
}

#[tokio::test]
async fn a_change_keeps_what_the_form_does_not_know() {
    let Some(relay) = start().await else { return };
    let cluster = relay.cluster;
    let mut stream = config("orders", true);
    relay.create(&stream).await;
    let again = relay
        .call(StreamCreate {
            cluster,
            config: stream.clone(),
        })
        .await;
    assert!(matches!(again, Err(ApiError::Conflict(_))), "{again:?}");

    // Settings the form has no field for, as another tool would set them.
    let mut raw = relay.api("STREAM.INFO.orders", json!({})).await["config"].take();
    raw["compression"] = json!("s2");
    raw["metadata"] = json!({"owner": "shop"});
    raw["max_consumers"] = json!(-1);
    raw["consumer_limits"] = json!({"max_ack_pending": 500});
    relay.api("STREAM.UPDATE.orders", raw).await;

    stream = relay.state("orders").await.config;
    stream.max_age_ms = Some(3_600_000);
    stream.max_messages = Some(1000);
    stream.description = "Orders".into();
    relay.update(&stream).await;
    let raw = relay.api("STREAM.INFO.orders", json!({})).await["config"].take();
    assert_eq!(raw["compression"], "s2");
    assert_eq!(raw["metadata"]["owner"], "shop");
    assert_eq!(raw["consumer_limits"]["max_ack_pending"], 500);
    assert_eq!(relay.state("orders").await.config, stream);
    let text = relay
        .call(StreamRaw {
            cluster,
            stream: "orders".into(),
        })
        .await
        .unwrap();
    assert!(text.contains("\"compression\": \"s2\""), "{text}");

    // The limits go away again.
    stream.max_age_ms = None;
    stream.max_messages = None;
    relay.update(&stream).await;
    assert_eq!(relay.state("orders").await.config, stream);

    // What NATS refuses is told in its words.
    let mut memory = stream.clone();
    memory.storage = Storage::Memory;
    let refused = relay
        .call(StreamUpdate {
            cluster,
            config: memory,
        })
        .await;
    assert!(
        matches!(&refused, Err(ApiError::Nats(text)) if text.contains("storage") && text.contains("error")),
        "{refused:?}"
    );

    let consumer = ConsumerConfig {
        name: "billing".into(),
        ..ConsumerConfig::default()
    };
    relay
        .call(ConsumerCreate {
            cluster,
            stream: "orders".into(),
            config: consumer,
        })
        .await
        .unwrap();
    let mut raw = relay.api("CONSUMER.INFO.orders.billing", json!({})).await["config"].take();
    raw["metadata"] = json!({"team": "money"});
    raw["backoff"] = json!([1_000_000_000_u64, 5_000_000_000_u64]);
    raw["max_deliver"] = json!(7);
    relay
        .api(
            "CONSUMER.CREATE.orders.billing",
            json!({"stream_name": "orders", "config": raw, "action": "update"}),
        )
        .await;
    let get = ConsumerGet {
        cluster,
        stream: "orders".into(),
        consumer: "billing".into(),
    };
    let mut changed = relay.call(get.clone()).await.unwrap().config;
    changed.description = "bills".into();
    changed.max_ack_pending = Some(20);
    changed.filters = vec!["orders.a".into(), "orders.b".into()];
    relay
        .call(ConsumerUpdate {
            cluster,
            stream: "orders".into(),
            config: changed.clone(),
        })
        .await
        .unwrap();
    let raw = relay.api("CONSUMER.INFO.orders.billing", json!({})).await["config"].take();
    assert_eq!(raw["metadata"]["team"], "money");
    assert_eq!(raw["backoff"].as_array().unwrap().len(), 2);
    assert_eq!(relay.call(get.clone()).await.unwrap().config, changed);

    // Pause and go on.
    let until = Time(crate::now().0 + 600_000);
    let pause = |until| ConsumerPause {
        cluster,
        stream: "orders".into(),
        consumer: "billing".into(),
        until,
    };
    relay.call(pause(Some(until))).await.unwrap();
    let paused = relay.call(get.clone()).await.unwrap().paused_until;
    assert_eq!(paused, Some(until));
    relay.call(pause(None)).await.unwrap();
    assert_eq!(relay.call(get.clone()).await.unwrap().paused_until, None);

    relay
        .call(ConsumerDelete {
            cluster,
            stream: "orders".into(),
            consumer: "billing".into(),
        })
        .await
        .unwrap();
    let gone = relay.call(get).await;
    assert!(matches!(gone, Err(ApiError::NotFound(_))), "{gone:?}");
    let delete = StreamDelete {
        cluster,
        stream: "orders".into(),
    };
    relay.call(delete.clone()).await.unwrap();
    let gone = relay.call(delete).await;
    assert!(matches!(gone, Err(ApiError::NotFound(_))), "{gone:?}");
}

#[tokio::test]
async fn each_way_of_purging() {
    let Some(relay) = start().await else { return };
    relay.create(&config("p", true)).await;
    for n in 1..=100 {
        let kind = if n % 2 == 0 { "even" } else { "odd" };
        relay.publish(&format!("p.{kind}"), n.to_string()).await;
    }
    assert_eq!(relay.purge("p", Some("p.odd"), None, None).await, 50);
    assert_eq!(relay.purge("p", None, Some(21), None).await, 10);
    assert_eq!(relay.purge("p", None, Some(0), None).await, 0);
    assert_eq!(relay.purge("p", Some("p.even"), None, Some(30)).await, 10);
    assert_eq!(relay.purge("p", None, None, Some(5)).await, 25);
    assert_eq!(relay.state("p").await.messages, 5);
    assert_eq!(relay.purge("p", None, None, None).await, 5);
    assert_eq!(relay.state("p").await.messages, 0);
    assert!(
        relay
            .page("p", From::Newest, None, "", 10, 10)
            .await
            .rows
            .is_empty()
    );
}

#[tokio::test]
async fn reading_both_ways_changes_nothing() {
    let Some(relay) = start().await else { return };
    let cluster = relay.cluster;
    let mut stream = config("r", true);
    relay.create(&stream).await;
    for n in 1..=3000 {
        let kind = if n % 2 == 0 { "even" } else { "odd" };
        relay
            .publish(&format!("r.{kind}"), format!("{{\"n\":{n}}}"))
            .await;
    }
    // Two holes: one of a single message, and one of most of the stream.
    relay.delete_message("r", 2995, true).await;
    for seq in 100..2900 {
        relay
            .js
            .send_request(
                "STREAM.MSG.DELETE.r",
                async_nats::Request::new()
                    .payload(json!({"seq": seq, "no_erase": true}).to_string().into()),
            )
            .await
            .unwrap();
    }
    relay.client.flush().await.unwrap();
    while relay.state("r").await.messages > 199 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // An application at work on the stream.
    let consumer = relay
        .js
        .get_stream("r")
        .await
        .unwrap()
        .create_consumer(jetstream::consumer::pull::Config {
            durable_name: Some("app".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut batch = consumer.fetch().max_messages(10).messages().await.unwrap();
    let mut n = 0;
    while let Some(message) = batch.next().await {
        n += 1;
        if n <= 4 {
            message.unwrap().double_ack().await.unwrap();
        }
    }
    let before = relay.consumers().await;
    assert_eq!(before.len(), 1);

    for allow_direct in [true, false] {
        stream.allow_direct = allow_direct;
        relay.update(&stream).await;
        let page = relay.page("r", From::Newest, None, "", 100, 1000).await;
        let mut expected: Vec<u64> = (2900..=3000).rev().filter(|s| *s != 2995).collect();
        assert_eq!(seqs(&page), expected, "{allow_direct}");
        let next = page.next.expect("there is more");
        let page = relay.page("r", next, None, "", 100, 1000).await;
        expected = (1..100).rev().collect();
        assert_eq!(seqs(&page), expected, "{allow_direct}");
        assert_eq!(page.next, None);

        let page = relay
            .page("r", From::Sequence { seq: 98 }, None, "", 4, 1000)
            .await;
        assert_eq!(seqs(&page), [98, 99, 2900, 2901]);
        assert_eq!(page.next, Some(From::Sequence { seq: 2902 }));

        let page = relay
            .page("r", From::Newest, Some("r.odd"), "", 4, 1000)
            .await;
        assert_eq!(seqs(&page), [2999, 2997, 2993, 2991]);
        let page = relay
            .page("r", From::Before { seq: 2902 }, Some("r.even"), "", 3, 1000)
            .await;
        assert_eq!(seqs(&page), [2900, 98, 96]);

        // By time: from the place of a message on.
        let at = relay
            .call(MessageGet {
                cluster,
                stream: "r".into(),
                seq: 2950,
            })
            .await
            .unwrap();
        let page = relay
            .page("r", From::Time { time: at.at }, None, "", 3, 1000)
            .await;
        assert!(page.rows[0].at >= at.at || page.rows[0].at.0 == at.at.0);
        assert!(
            page.rows[0].seq <= 2950 && page.rows[0].seq > 2900,
            "{page:?}"
        );

        // A search that stops at what it may look at, and goes on.
        let page = relay
            .page("r", From::Newest, None, "\"n\": 2901", 5, 50)
            .await;
        assert_eq!((page.scanned, page.rows.len()), (50, 0));
        assert!(page.scanned_bytes > 0);
        let page = relay
            .page("r", page.next.unwrap(), None, "\"n\": 2901", 5, 1000)
            .await;
        assert_eq!(seqs(&page), [2901]);
        assert_eq!(page.next, None);
    }

    let after = relay.consumers().await;
    assert_eq!(after.len(), 1, "reading leaves no consumer behind");
    assert_eq!(after[0].config.name, "app");
    assert_eq!(
        (
            after[0].delivered_seq,
            after[0].ack_floor_seq,
            after[0].ack_pending,
            after[0].pending
        ),
        (
            before[0].delivered_seq,
            before[0].ack_floor_seq,
            before[0].ack_pending,
            before[0].pending
        )
    );
}

#[tokio::test]
async fn a_work_queue_is_read_without_taking_from_it() {
    let Some(relay) = start().await else { return };
    let cluster = relay.cluster;
    let mut stream = config("jobs", false);
    stream.retention = Retention::WorkQueue;
    relay.create(&stream).await;
    for n in 1..=20 {
        relay.publish("jobs.a", n.to_string()).await;
    }
    let worker = |name: &str| ConsumerCreate {
        cluster,
        stream: "jobs".into(),
        config: ConsumerConfig {
            name: name.into(),
            ..ConsumerConfig::default()
        },
    };
    relay.call(worker("one")).await.unwrap();
    let second = relay.call(worker("two")).await;
    assert!(
        matches!(&second, Err(ApiError::Nats(text)) if text.contains("workqueue")),
        "{second:?}"
    );
    for allow_direct in [false, true] {
        stream.allow_direct = allow_direct;
        relay.update(&stream).await;
        let page = relay.page("jobs", From::Newest, None, "", 50, 100).await;
        assert_eq!(page.rows.len(), 20);
    }
    assert_eq!(relay.state("jobs").await.messages, 20);
    let consumers = relay.consumers().await;
    assert_eq!(consumers.len(), 1);
    assert_eq!((consumers[0].pending, consumers[0].delivered_seq), (20, 0));
}

#[tokio::test]
async fn large_bodies_and_headers() {
    let Some(relay) = start().await else { return };
    let cluster = relay.cluster;
    let mut stream = config("big", true);
    relay.create(&stream).await;
    let mut headers = async_nats::HeaderMap::new();
    headers.insert("Trace", "abc: def");
    let body = "x".repeat(900_000);
    relay
        .js
        .publish_with_headers("big.a", headers, body.clone().into())
        .await
        .unwrap()
        .await
        .unwrap();
    for allow_direct in [true, false] {
        stream.allow_direct = allow_direct;
        relay.update(&stream).await;
        let get = MessageGet {
            cluster,
            stream: "big".into(),
            seq: 1,
        };
        let message = relay.call(get).await;
        let page = relay.page("big", From::Newest, None, "", 10, 10).await;
        assert_eq!(page.rows.len(), 1, "{allow_direct}");
        let message = message.unwrap_or_else(|error| panic!("{allow_direct}: {error}"));
        assert_eq!(message.payload.size, 900_000);
        assert!(message.payload.is_cut());
        assert_eq!(message.headers, [("Trace".into(), "abc: def".into())]);
        let whole = relay
            .call(MessageBody {
                cluster,
                stream: "big".into(),
                seq: 1,
            })
            .await
            .unwrap();
        assert_eq!(whole.0.len(), body.len());
    }
}

/// Prints how long each way into a long stream takes, and fails when one is slow.
async fn timed(relay: &Relay, what: &str, from: From, search: &str) -> MessagePage {
    let start = Instant::now();
    let page = relay.page("long", from, None, search, 100, 5000).await;
    let took = start.elapsed();
    eprintln!(
        "{what}: {took:?}, {} rows, {} scanned",
        page.rows.len(),
        page.scanned
    );
    assert!(took < Duration::from_secs(4), "{what}: {took:?}");
    page
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_stream_opens_quickly_also_with_a_great_hole() {
    let Some(relay) = start().await else { return };
    let mut stream = config("long", true);
    relay.create(&stream).await;
    const BULK: u64 = 300_000;
    // In batches that are acknowledged: a server drops what comes faster than it
    // stores.
    let send = |subject: &'static str, n: u64| {
        let js = relay.js.clone();
        async move {
            let mut acks = Vec::new();
            for i in 0..n {
                acks.push(js.publish(subject, format!("{i}").into()).await.unwrap());
                if acks.len() == 1000 || i + 1 == n {
                    for ack in acks.drain(..) {
                        ack.await.unwrap();
                    }
                }
            }
        }
    };
    send("long.keep", 100).await;
    send("long.bulk", BULK).await;
    send("long.keep", 50).await;
    let total = BULK + 150;
    let started = Instant::now();
    while relay.state("long").await.messages < total {
        assert!(started.elapsed() < Duration::from_secs(60));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let middle = relay
        .call(MessageGet {
            cluster: relay.cluster,
            stream: "long".into(),
            seq: total / 2,
        })
        .await
        .unwrap();
    for allow_direct in [true, false] {
        stream.allow_direct = allow_direct;
        relay.update(&stream).await;
        eprintln!("-- allow_direct {allow_direct}, full");
        let page = timed(&relay, "newest", From::Newest, "").await;
        assert_eq!(page.rows[0].seq, total);
        timed(&relay, "oldest", From::Sequence { seq: 0 }, "").await;
        let page = timed(&relay, "by time", From::Time { time: middle.at }, "").await;
        assert!(page.rows[0].seq <= total / 2);
        let page = timed(&relay, "search", From::Newest, "no-such-word").await;
        assert!(page.scanned <= 5000 && page.next.is_some());
    }
    // All of the bulk goes, which leaves a hole of 300,000 sequences.
    assert_eq!(
        relay.purge("long", Some("long.bulk"), None, None).await,
        BULK
    );
    for allow_direct in [true, false] {
        stream.allow_direct = allow_direct;
        relay.update(&stream).await;
        eprintln!("-- allow_direct {allow_direct}, with the hole");
        let page = timed(&relay, "newest", From::Newest, "").await;
        let expected: Vec<u64> = (total - 49..=total).rev().chain((51..=100).rev()).collect();
        assert_eq!(seqs(&page), expected);
        let page = timed(&relay, "across", From::Sequence { seq: 99 }, "").await;
        assert_eq!(seqs(&page)[..3], [99, 100, total - 49]);
        let page = timed(
            &relay,
            "from the hole back",
            From::Before { seq: total / 2 },
            "",
        )
        .await;
        assert_eq!(page.rows.len(), 100);
        assert_eq!(page.rows[0].seq, 100);
    }
    assert!(relay.consumers().await.is_empty());
}
