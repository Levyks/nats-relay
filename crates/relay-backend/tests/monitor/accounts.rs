//! Two accounts on a real server: what somebody who only looks at the cluster is
//! told says nothing of the account that is not Relay's.

use super::real::{Server, ports};
use super::{ask_as, backend, until, user};
use relay_api::clusters::{Auth, ClusterConfig, Secret};
use relay_api::monitor::*;
use relay_api::{ApiError, Caller, ClusterId, Listen, Op, Rights};
use relay_backend::{Backend, Listener};
use std::process::{Command, Stdio};
use std::time::Duration;

/// One server, with `accounts` as the text of its configuration.
fn start(program: &str, dir: &std::path::Path, accounts: &str) -> (Server, String, String) {
    let [client, http] = ports::<2>();
    let store = dir.join("js").display().to_string().replace('\\', "/");
    let config = format!(
        "server_name: solo\nlisten: \"127.0.0.1:{client}\"\nhttp: \"127.0.0.1:{http}\"\n\
         jetstream {{ store_dir: \"{store}\", max_file_store: 1GB, max_memory_store: 64MB }}\n\
         {accounts}"
    );
    let file = dir.join("solo.conf");
    std::fs::write(&file, config).unwrap();
    let child = Command::new(program)
        .arg("-c")
        .arg(file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("nats-server starts");
    (
        Server(child),
        format!("127.0.0.1:{client}"),
        format!("http://127.0.0.1:{http}"),
    )
}

async fn connect(address: &str, user: Option<&str>, name: &str) -> async_nats::Client {
    for _ in 0..50 {
        let options = match user {
            Some(user) => {
                async_nats::ConnectOptions::with_user_and_password(user.into(), "pw".into())
            }
            None => async_nats::ConnectOptions::new(),
        };
        let url = format!("nats://{address}");
        if let Ok(client) = options.name(name).connect(url).await {
            return client;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("the server does not come up");
}

async fn subscribe(client: &async_nats::Client, subject: &str, queue: Option<&str>) {
    let subject = subject.to_owned();
    let subscription = match queue {
        Some(queue) => client.queue_subscribe(subject, queue.into()).await,
        None => client.subscribe(subject).await,
    };
    // Kept for as long as the test runs.
    std::mem::forget(subscription.unwrap());
    client.flush().await.unwrap();
}

/// The answer as the screen gets it, or the error.
async fn raw<O: Op>(backend: &Backend, who: &Caller, op: O) -> String {
    let body = serde_json::to_string(&op).unwrap();
    match backend.call(who, O::NAME, &body).await {
        Ok(json) => json,
        Err(error) => serde_json::to_string(&error).unwrap(),
    }
}

fn list(cluster: ClusterId, search: &str, closed: bool, order: ConnectionOrder) -> ConnectionList {
    ConnectionList {
        cluster,
        search: search.into(),
        server: None,
        closed,
        order,
        offset: 0,
        limit: 100,
    }
}

/// Everything the listener has, until it is quiet.
async fn drain(listener: &mut Listener) -> String {
    let mut all = String::new();
    while let Ok(Some(event)) =
        tokio::time::timeout(Duration::from_millis(800), listener.next()).await
    {
        // Rates go on for ever; events do not.
        all.push_str(&serde_json::to_string(&event).unwrap());
    }
    all
}

const SECRET: &str = "zzsecret";

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_learns_nothing_of_another_account() {
    let Ok(program) = std::env::var("RELAY_TEST_NATS_SERVER") else {
        eprintln!("RELAY_TEST_NATS_SERVER is not set: not run against a real server");
        return;
    };
    for system in [true, false] {
        eprintln!("two accounts, system account: {system}");
        let dir = tempfile::tempdir().unwrap();
        let accounts = "accounts {\n\
             APP { jetstream: enabled, users: [ { user: app, password: pw } ] }\n\
             ZZSECRET { users: [ { user: zzsecret_user, password: pw } ] }\n\
             SYS { users: [ { user: sys, password: pw } ] }\n\
             }\nsystem_account: SYS\n";
        let (_server, address, http) = start(&program, dir.path(), accounts);
        let own = connect(&address, Some("app"), "billing service").await;
        subscribe(&own, "orders.*", None).await;
        let js = async_nats::jetstream::new(own.clone());
        let config = async_nats::jetstream::stream::Config {
            name: "ORDERS".into(),
            subjects: vec!["orders.>".into()],
            ..Default::default()
        };
        js.create_stream(config).await.unwrap();
        let other = connect(&address, Some("zzsecret_user"), "zzsecret-service").await;
        subscribe(&other, "zzsecret.payments", None).await;
        subscribe(&other, "orders.new", Some("zzsecret-workers")).await;
        let gone = connect(&address, Some("zzsecret_user"), "zzsecret-gone").await;
        drop(gone);

        let config = ClusterConfig {
            name: "test".into(),
            urls: vec![format!("nats://{address}")],
            auth: Auth::Password {
                user: "app".into(),
                password: Secret::New("pw".into()),
            },
            system: if system {
                Auth::Password {
                    user: "sys".into(),
                    password: Secret::New("pw".into()),
                }
            } else {
                Auth::None
            },
            monitoring: if system { Vec::new() } else { vec![http] },
            ..ClusterConfig::default()
        };
        let (backend, cluster, _data) = backend(config).await;
        let viewer = user(&backend, 1, Rights::READ).await;
        let manager = user(&backend, 2, Rights::ALL).await;

        let events = Listen::Events { cluster };
        let mut seen_live = backend.listen(&viewer, events.clone()).await.unwrap();
        let mut all_live = backend.listen(&manager, events).await.unwrap();
        // Started, and listening: now both accounts come and go.
        let mut live = drain(&mut seen_live).await;
        drain(&mut all_live).await;
        let late = connect(&address, Some("zzsecret_user"), "zzsecret-late").await;
        drop(late);
        let late = connect(&address, Some("app"), "shipping service").await;
        drop(late);
        live.push_str(&drain(&mut seen_live).await);
        let everything = drain(&mut all_live).await;

        // What the manager sees, so that the viewer's silence means something.
        let by_name = ConnectionOrder::Name;
        let full = list(cluster, "", false, by_name);
        let full = ask_as(&backend, &manager, full).await.unwrap().value;
        let secret = full
            .rows
            .iter()
            .find(|c| c.name == "zzsecret-service")
            .unwrap_or_else(|| panic!("{full:?}"));
        assert_eq!(secret.account, "ZZSECRET");
        let own_rows = full.rows.iter().filter(|c| c.account == "APP").count() as u64;
        assert!(full.total > own_rows);
        if system {
            assert!(everything.contains("zzsecret-late"), "{everything}");
            assert!(live.contains("shipping service"), "{live}");
        }

        // NATS itself narrows the list, so that pages and totals are exact.
        if system {
            let sys = connect(&address, Some("sys"), "check").await;
            let body = r#"{"auth":true,"acc":"APP","limit":1,"state":0}"#;
            let answer = sys
                .request("$SYS.REQ.SERVER.PING.CONNZ", body.into())
                .await
                .unwrap();
            let answer: serde_json::Value = serde_json::from_slice(&answer.payload).unwrap();
            assert_eq!(answer["data"]["total"], own_rows, "{answer}");
            assert_eq!(answer["data"]["connections"][0]["account"], "APP");
        }
        let mut one = list(cluster, "", false, ConnectionOrder::Pending);
        (one.offset, one.limit) = (1, 1);
        let page = ask_as(&backend, &viewer, one).await.unwrap().value;
        assert_eq!((page.total, page.unseen, page.rows.len()), (own_rows, 0, 1));

        let mut told = vec![live];
        for order in [
            ConnectionOrder::Name,
            ConnectionOrder::Newest,
            ConnectionOrder::Subscriptions,
            ConnectionOrder::InMsgs,
            ConnectionOrder::Rtt,
        ] {
            for closed in [false, true] {
                for search in ["", "zzsecret", "orders"] {
                    let question = list(cluster, search, closed, order);
                    told.push(raw(&backend, &viewer, question).await);
                }
            }
        }
        // The other's connections asked for by their numbers.
        let get = |cid| ConnectionGet {
            cluster,
            server: secret.server.clone(),
            cid,
        };
        let refused = ask_as(&backend, &viewer, get(secret.cid)).await;
        let unknown = ask_as(&backend, &viewer, get(999_999)).await;
        assert_eq!(refused, unknown);
        assert!(matches!(refused, Err(ApiError::NotFound(_))), "{refused:?}");
        for cid in 1..=secret.cid + 12 {
            told.push(raw(&backend, &viewer, get(cid)).await);
        }
        let page = EventPage {
            cluster,
            before: None,
            limit: 500,
        };
        if system {
            until(&backend, page.clone(), |events| {
                events.iter().any(|e| e.summary.contains("zzsecret-late"))
            })
            .await;
        }
        told.push(raw(&backend, &viewer, page).await);
        for subject in ["orders.new", "zzsecret.payments"] {
            let question = ReachOf {
                cluster,
                subject: subject.into(),
            };
            let mut json = raw(&backend, &viewer, question).await;
            // The subject that was typed is the viewer's own word, not the answer.
            json = json.replace("zzsecret.payments", "");
            told.push(json);
        }
        for under in [None, Some("orders"), Some("zzsecret")] {
            let question = SubjectTree {
                cluster,
                under: under.map(str::to_owned),
            };
            told.push(raw(&backend, &viewer, question).await);
        }
        told.push(raw(&backend, &viewer, ScopeGet { cluster }).await);
        told.push(raw(&backend, &viewer, OverviewGet { cluster }).await);
        told.push(raw(&backend, &viewer, ServerList { cluster }).await);
        let history = RateHistory {
            cluster,
            minutes: 5,
            points: 50,
        };
        told.push(raw(&backend, &viewer, history).await);
        let server = ServerRaw {
            cluster,
            id: secret.server.clone(),
        };
        let refused = raw(&backend, &viewer, server).await;
        assert!(refused.contains("forbidden"), "{refused}");
        told.push(refused);

        let port = format!("\"port\":{},", secret.port);
        for answer in &told {
            let lower = answer.to_lowercase();
            assert!(!lower.contains(SECRET), "{answer}");
            assert!(!answer.contains(&port), "{answer}");
        }
        assert!(told.iter().any(|a| a.contains("billing service")));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_of_a_server_without_accounts_sees_its_connections() {
    let Ok(program) = std::env::var("RELAY_TEST_NATS_SERVER") else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (_server, address, http) = start(&program, dir.path(), "");
    let own = connect(&address, None, "billing service").await;
    subscribe(&own, "orders.*", None).await;
    let config = ClusterConfig {
        name: "test".into(),
        urls: vec![format!("nats://{address}")],
        monitoring: vec![http],
        ..ClusterConfig::default()
    };
    let (backend, cluster, _data) = backend(config).await;
    let viewer = user(&backend, 1, Rights::READ).await;
    let question = list(cluster, "billing", false, ConnectionOrder::Name);
    let page = ask_as(&backend, &viewer, question).await.unwrap().value;
    assert_eq!(page.total, 1, "{page:?}");
    let reach = ReachOf {
        cluster,
        subject: "orders.new".into(),
    };
    let reach = ask_as(&backend, &viewer, reach).await.unwrap();
    assert_eq!(reach.subscriptions.len(), 1, "{reach:?}");
    let roots = SubjectTree {
        cluster,
        under: None,
    };
    let roots = ask_as(&backend, &viewer, roots).await.unwrap();
    assert!(roots.iter().any(|n| n.token == "orders"), "{roots:?}");
}
