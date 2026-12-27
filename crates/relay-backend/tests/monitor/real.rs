//! Against three real servers in a cluster, with JetStream and a system account.
//! Runs when `RELAY_TEST_NATS_SERVER` holds the path of `nats-server`.

use super::{ask, backend, until_within};
use relay_api::clusters::{Auth, ClusterConfig, Secret};
use relay_api::monitor::*;
use relay_api::{Caller, ClusterId, Listen, LiveEvent};
use relay_backend::Backend;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// Stops its server also when the test fails.
pub struct Server(pub Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Ports that were free a moment ago.
pub fn ports<const N: usize>() -> [u16; N] {
    let held: Vec<TcpListener> = (0..N)
        .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
        .collect();
    std::array::from_fn(|i| held[i].local_addr().unwrap().port())
}

fn start(program: &str, dir: &std::path::Path) -> (Vec<Server>, Vec<u16>, Vec<u16>) {
    let [c1, c2, c3, r1, r2, r3, h1, h2, h3] = ports::<9>();
    let (clients, routes, http) = ([c1, c2, c3], [r1, r2, r3], [h1, h2, h3]);
    let all: Vec<String> = routes
        .iter()
        .map(|p| format!("nats://127.0.0.1:{p}"))
        .collect();
    let servers = (0..3)
        .map(|i| {
            let store = dir.join(format!("n{i}")).display().to_string();
            let store = store.replace('\\', "/");
            let config = format!(
                r#"server_name: n{i}
listen: "127.0.0.1:{}"
http: "127.0.0.1:{}"
jetstream {{ store_dir: "{store}", max_file_store: 1GB, max_memory_store: 64MB }}
cluster {{ name: test, listen: "127.0.0.1:{}", routes: {:?} }}
accounts {{
  APP {{ jetstream: enabled, users: [ {{ user: app, password: app }} ] }}
  SYS {{ users: [ {{ user: sys, password: sys }} ] }}
}}
system_account: SYS
"#,
                clients[i], http[i], routes[i], all
            );
            let file = dir.join(format!("n{i}.conf"));
            std::fs::write(&file, config).unwrap();
            let child = Command::new(program)
                .arg("-c")
                .arg(file)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("nats-server starts");
            Server(child)
        })
        .collect();
    (servers, clients.to_vec(), http.to_vec())
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Source {
    System,
    Http,
    Neither,
}

async fn connect(url: &str) -> async_nats::Client {
    for _ in 0..50 {
        let options =
            async_nats::ConnectOptions::with_user_and_password("app".into(), "app".into());
        if let Ok(client) = options.name("billing service").connect(url).await {
            return client;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("the server does not come up");
}

async fn stream(js: &async_nats::jetstream::Context) -> async_nats::jetstream::stream::Stream {
    for _ in 0..60 {
        let config = async_nats::jetstream::stream::Config {
            name: "ORDERS".into(),
            subjects: vec!["orders.>".into()],
            num_replicas: 3,
            ..Default::default()
        };
        match js.create_stream(config).await {
            Ok(stream) => return stream,
            Err(_) => tokio::time::sleep(Duration::from_millis(300)).await,
        }
    }
    panic!("the cluster does not form");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cluster_of_three() {
    let Ok(program) = std::env::var("RELAY_TEST_NATS_SERVER") else {
        eprintln!("RELAY_TEST_NATS_SERVER is not set: not run against a real server");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (mut servers, clients, http) = start(&program, dir.path());
    let url = format!("nats://127.0.0.1:{}", clients[0]);
    let client = connect(&url).await;
    let js = async_nats::jetstream::new(client.clone());
    let stream = stream(&js).await;
    let consumer = async_nats::jetstream::consumer::pull::Config {
        durable_name: Some("billing".into()),
        max_ack_pending: 2,
        ack_wait: Duration::from_secs(600),
        num_replicas: 3,
        ..Default::default()
    };
    let consumer = stream.create_consumer(consumer).await.unwrap();
    for _ in 0..5 {
        js.publish("orders.new", "x".into())
            .await
            .unwrap()
            .await
            .unwrap();
    }
    // Taken and never acknowledged.
    let mut taken = consumer.fetch().max_messages(2).messages().await.unwrap();
    while futures_util::StreamExt::next(&mut taken).await.is_some() {}
    let _subscription = client.subscribe("orders.*").await.unwrap();
    let _queued = client
        .queue_subscribe("orders.>", "workers".into())
        .await
        .unwrap();
    client.flush().await.unwrap();

    let password = |name: &str| Auth::Password {
        user: name.into(),
        password: Secret::New(name.into()),
    };
    let mut backends = Vec::new();
    for source in [Source::System, Source::Http, Source::Neither] {
        let config = ClusterConfig {
            name: "test".into(),
            urls: vec![url.clone()],
            auth: password("app"),
            system: if source == Source::System {
                password("sys")
            } else {
                Auth::None
            },
            monitoring: if source == Source::Http {
                let all = http.iter();
                all.map(|p| format!("http://127.0.0.1:{p}")).collect()
            } else {
                Vec::new()
            },
            ..ClusterConfig::default()
        };
        let (backend, cluster, data) = backend(config).await;
        healthy(source, &backend, cluster).await;
        backends.push((source, backend, cluster, data));
    }

    // The third one goes away while they watch.
    servers.truncate(2);
    for (source, backend, cluster, _) in &backends {
        one_gone(*source, backend, *cluster).await;
    }
}

async fn healthy(source: Source, backend: &Backend, cluster: ClusterId) {
    eprintln!("healthy, {source:?}");
    let overview = until_within(30, backend, OverviewGet { cluster }, |o| {
        let servers = o.value.servers.len();
        let all = source == Source::Neither || servers == 3;
        all && o.value.streams == Some(1)
            && o.value
                .problems
                .iter()
                .any(|p| p.what == Trouble::AckLimit { limit: 2 })
    })
    .await;
    assert_eq!(overview.value.consumers, Some(1));
    assert_eq!(overview.value.messages, Some(5));

    let reach = ReachOf {
        cluster,
        subject: "orders.new".into(),
    };
    let reach = ask(backend, reach).await.unwrap();
    assert_eq!(reach.streams, [("ORDERS".into(), "orders.>".into())]);
    assert_eq!(reach.consumers, [("ORDERS".into(), "billing".into())]);

    let tree = SubjectTree {
        cluster,
        under: None,
    };
    let tree = ask(backend, tree).await.unwrap();
    assert!(tree.iter().any(|n| n.token == "orders"), "{tree:?}");

    if source == Source::Neither {
        assert!(overview.value.servers.is_empty());
        assert!(!overview.missing.is_empty());
        assert!(!reach.complete && reach.subscriptions.is_empty());
        return;
    }
    assert!(overview.missing.is_empty(), "{:?}", overview.missing);
    let found: Vec<(&str, Option<&str>, &str)> = reach
        .subscriptions
        .iter()
        .map(|s| (s.pattern.as_str(), s.queue.as_deref(), s.name.as_str()))
        .collect();
    assert!(
        found.contains(&("orders.*", None, "billing service"))
            && found.contains(&("orders.>", Some("workers"), "billing service")),
        "{found:?}"
    );
    // The stream's own subscription is the server's, not a client's.
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(reach.complete, "{reach:?}");

    // What the parsers read from real answers.
    for server in &overview.value.servers {
        assert!(
            server.name.starts_with('n') && !server.id.is_empty(),
            "{server:?}"
        );
        // A server on Windows says nothing of its memory and processor.
        assert!(!server.version.is_empty() && server.cores > 0, "{server:?}");
        assert!(cfg!(windows) || server.memory > 0, "{server:?}");
        assert!(
            server.started.0 > 0 && server.address.contains(':'),
            "{server:?}"
        );
        let js = server.jetstream.as_ref().expect("JetStream figures");
        assert!(js.max_store > 0 && js.max_memory > 0, "{js:?}");
        // R3: every server holds the stream and the consumer.
        assert_eq!((js.streams, js.consumers), (1, 1), "{js:?}");
    }
    let leaders = overview
        .value
        .servers
        .iter()
        .filter(|s| s.meta_leader)
        .count();
    assert_eq!(leaders, 1);

    for order in [
        ConnectionOrder::Name,
        ConnectionOrder::Newest,
        ConnectionOrder::Subscriptions,
        ConnectionOrder::Pending,
        ConnectionOrder::InMsgs,
        ConnectionOrder::OutMsgs,
        ConnectionOrder::Rtt,
    ] {
        let list = ConnectionList {
            cluster,
            search: String::new(),
            server: None,
            closed: false,
            order,
            offset: 0,
            limit: 50,
        };
        let page = ask(backend, list).await.unwrap();
        assert!(
            page.value.total >= 1 && page.value.unseen == 0,
            "{order:?} {page:?}"
        );
    }
    let search = ConnectionList {
        cluster,
        search: "billing orders".into(),
        server: None,
        closed: false,
        order: ConnectionOrder::Name,
        offset: 0,
        limit: 50,
    };
    let page = ask(backend, search).await.unwrap().value;
    assert_eq!(page.total, 1, "{page:?}");
    let row = &page.rows[0];
    assert_eq!(
        (row.account.as_str(), row.user.as_str()),
        ("APP", "app"),
        "{row:?}"
    );
    assert!(row.started.0 > 0 && row.subscription_count >= 2, "{row:?}");
    let get = ConnectionGet {
        cluster,
        server: row.server.clone(),
        cid: row.cid,
    };
    let one = ask(backend, get).await.unwrap();
    assert_eq!(one.lang, "rust");
    assert!(one.rtt_us.is_some(), "{one:?}");
    assert!(
        one.subscriptions
            .iter()
            .any(|s| s.queue.as_deref() == Some("workers")),
        "{one:?}"
    );

    // Closed connections, with the reason.
    let url = format!("nats://{}", overview.value.servers[0].address);
    drop(connect(&url).await);
    let closed = ConnectionList {
        cluster,
        search: String::new(),
        server: None,
        closed: true,
        order: ConnectionOrder::Name,
        offset: 0,
        limit: 500,
    };
    let page = until_within(10, backend, closed, |p| !p.value.rows.is_empty()).await;
    let row = &page.value.rows[0];
    assert!(
        row.closed.as_ref().is_some_and(|c| !c.1.is_empty()),
        "{row:?}"
    );

    let raw = ServerRaw {
        cluster,
        id: overview.value.servers[0].id.clone(),
    };
    assert!(ask(backend, raw).await.unwrap().contains("\"server_id\""));

    let mut listener = backend
        .listen(&Caller::Local, Listen::Rates { cluster })
        .await
        .unwrap();
    loop {
        let next = tokio::time::timeout(Duration::from_secs(10), listener.next());
        match next.await.unwrap().unwrap() {
            LiveEvent::Rates(_) => break,
            LiveEvent::Ended { error } => panic!("{error:?}"),
            _ => {}
        }
    }
}

async fn one_gone(source: Source, backend: &Backend, cluster: ClusterId) {
    eprintln!("one gone, {source:?}");
    let offline = Trouble::ReplicaOffline {
        server: "n2".into(),
    };
    let overview = until_within(60, backend, OverviewGet { cluster }, |o| {
        let problems = &o.value.problems;
        let replica = problems
            .iter()
            .any(|p| p.what == offline && matches!(p.about, Subject::Stream { .. }));
        let server = problems
            .iter()
            .any(|p| matches!(p.what, Trouble::ServerUnreachable { .. }));
        replica && (source == Source::Neither || (server && o.value.servers.len() == 2))
    })
    .await;
    eprintln!("missing: {:?}", overview.missing);
    if source != Source::Neither {
        // Said once, not as a server and again as an address.
        assert_eq!(overview.missing.len(), 1, "{:?}", overview.missing);
        if source == Source::System {
            assert_eq!(overview.missing[0].0, "n2");
        }
        let list = ask(backend, ServerList { cluster }).await.unwrap();
        assert_eq!(list.value.len(), 2);
        assert_eq!(list.missing.len(), 1);
    }
}
