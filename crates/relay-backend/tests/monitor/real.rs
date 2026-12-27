//! Against three real servers in a cluster, with JetStream and a system account.
//! Runs when `RELAY_TEST_NATS_SERVER` holds the path of `nats-server`.

use super::{ask, backend, until};
use relay_api::clusters::{Auth, ClusterConfig, Secret};
use relay_api::monitor::*;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Ports that were free a moment ago.
fn ports<const N: usize>() -> [u16; N] {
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
            let store = dir
                .join(format!("n{i}"))
                .display()
                .to_string()
                .replace('\\', "/");
            let config = format!(
                r#"server_name: n{i}
listen: "127.0.0.1:{}"
http: "127.0.0.1:{}"
jetstream {{ store_dir: "{store}" }}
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

#[tokio::test(flavor = "multi_thread")]
async fn a_cluster_of_three() {
    let Ok(program) = std::env::var("RELAY_TEST_NATS_SERVER") else {
        eprintln!("RELAY_TEST_NATS_SERVER is not set: not run against a real server");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (mut servers, clients, http) = start(&program, dir.path());
    let url = format!("nats://127.0.0.1:{}", clients[0]);
    let client = loop {
        match connect(&url).await {
            Ok(client) => break client,
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
        }
    };
    let js = async_nats::jetstream::new(client.clone());
    let stream = loop {
        let config = async_nats::jetstream::stream::Config {
            name: "ORDERS".into(),
            subjects: vec!["orders.>".into()],
            num_replicas: 3,
            ..Default::default()
        };
        match js.create_stream(config).await {
            Ok(stream) => break stream,
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(300)).await,
        }
    };
    let consumer = async_nats::jetstream::consumer::pull::Config {
        durable_name: Some("billing".into()),
        ..Default::default()
    };
    stream.create_consumer(consumer).await.unwrap();
    let _subscription = client.subscribe("orders.*").await.unwrap();

    let password = |name: &str| Auth::Password {
        user: name.into(),
        password: Secret::New(name.into()),
    };
    // Over HTTP first: the system account's turn ends with a server stopped.
    for system in [false, true] {
        let config = ClusterConfig {
            name: "test".into(),
            urls: vec![url.clone()],
            auth: password("app"),
            system: if system { password("sys") } else { Auth::None },
            monitoring: if system {
                Vec::new()
            } else {
                http.iter()
                    .map(|p| format!("http://127.0.0.1:{p}"))
                    .collect()
            },
            ..ClusterConfig::default()
        };
        let (backend, cluster, _data) = backend(config).await;
        let overview = until(&backend, OverviewGet { cluster }, |o| {
            o.value.servers.len() == 3 && o.value.streams == Some(1)
        })
        .await;
        assert_eq!(overview.value.consumers, Some(1));
        let reach = ReachOf {
            cluster,
            subject: "orders.new".into(),
        };
        let reach = ask(&backend, reach).await.unwrap();
        assert_eq!(reach.consumers, [("ORDERS".into(), "billing".into())]);
        assert!(
            reach.subscriptions.iter().any(|s| s.pattern == "orders.*"),
            "{reach:?}"
        );
        for order in [ConnectionOrder::Name, ConnectionOrder::Rtt] {
            let list = ConnectionList {
                cluster,
                search: String::new(),
                server: None,
                closed: false,
                order,
                offset: 0,
                limit: 50,
            };
            let page = ask(&backend, list).await.unwrap();
            assert!(page.value.total >= 1, "{page:?}");
        }
        if system {
            servers.truncate(2);
            let list = ServerList { cluster };
            let partial = until(&backend, list, |p| !p.missing.is_empty()).await;
            assert_eq!(partial.value.len(), 2);
        }
    }
}

async fn connect(url: &str) -> Result<async_nats::Client, async_nats::ConnectError> {
    async_nats::ConnectOptions::with_user_and_password("app".into(), "app".into())
        .connect(url)
        .await
}
