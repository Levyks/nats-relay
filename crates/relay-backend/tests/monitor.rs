//! Monitoring from end to end: against a stand-in that speaks enough of the NATS
//! protocol and of HTTP, and against a real cluster where one is there.

#[path = "monitor/accounts.rs"]
mod accounts;
#[path = "monitor/fake.rs"]
mod fake;
#[path = "monitor/real.rs"]
mod real;

use fake::{Fake, http};
use queria_sqlite::prelude::*;
use relay_api::clusters::{Auth, ClusterConfig, Secret};
use relay_api::monitor::*;
use relay_api::{ApiError, Caller, ClusterId, Level, Listen, LiveEvent, Op, UserId};
use relay_backend::schema::{Cluster, Grant, User};
use relay_backend::{Backend, Config};
use serde_json::json;
use std::time::{Duration, Instant};

#[queries]
async fn add(backend: &Backend, config: ClusterConfig) -> ClusterId {
    let text = serde_json::to_string(&config).unwrap();
    backend
        .store()
        .run(move |db| {
            insert!(Cluster {
                id: 1,
                name: "test",
                config: text,
                created_ms: 0
            })
            .run(db)?;
            Ok(())
        })
        .await
        .unwrap();
    ClusterId(1)
}

pub async fn backend(config: ClusterConfig) -> (Backend, ClusterId, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::open(Config {
        data_dir: dir.path().to_owned(),
        key: Some([1; 32]),
    })
    .await
    .unwrap();
    let id = add(&backend, config).await;
    (backend, id, dir)
}

/// A user with a grant on the cluster.
#[queries]
pub async fn user(backend: &Backend, id: i64, level: Level) -> Caller {
    let level = match level {
        Level::View => "view",
        Level::Publish => "publish",
        Level::Manage => "manage",
    };
    backend
        .store()
        .run(move |db| {
            insert!(User {
                id,
                name: level,
                password: "",
                created_ms: 0
            })
            .run(db)?;
            insert!(Grant {
                user_id: id,
                cluster_id: 1,
                level
            })
            .run(db)?;
            Ok(())
        })
        .await
        .unwrap();
    Caller::User(UserId(id))
}

pub async fn ask_as<O: Op>(backend: &Backend, who: &Caller, op: O) -> Result<O::Out, ApiError> {
    let body = serde_json::to_string(&op).unwrap();
    let answer = backend.call(who, O::NAME, &body).await?;
    Ok(serde_json::from_str(&answer).unwrap())
}

pub async fn ask<O: Op>(backend: &Backend, op: O) -> Result<O::Out, ApiError> {
    ask_as(backend, &Caller::Local, op).await
}

/// Asks until the answer passes, for what takes some rounds.
pub async fn until<O: Op + Clone>(
    backend: &Backend,
    op: O,
    enough: impl Fn(&O::Out) -> bool,
) -> O::Out
where
    O::Out: std::fmt::Debug,
{
    until_within(20, backend, op, enough).await
}

pub async fn until_within<O: Op + Clone>(
    seconds: u64,
    backend: &Backend,
    op: O,
    enough: impl Fn(&O::Out) -> bool,
) -> O::Out
where
    O::Out: std::fmt::Debug,
{
    let end = Instant::now() + Duration::from_secs(seconds);
    loop {
        let answer = ask(backend, op.clone()).await;
        match answer {
            Ok(answer) if enough(&answer) => return answer,
            other if Instant::now() > end => panic!("{}: {other:?}", O::NAME),
            _ => tokio::time::sleep(Duration::from_millis(200)).await,
        }
    }
}

fn config(url: &str) -> ClusterConfig {
    ClusterConfig {
        name: "test".into(),
        urls: vec![url.to_owned()],
        ..ClusterConfig::default()
    }
}

fn list(cluster: ClusterId, search: &str, order: ConnectionOrder) -> ConnectionList {
    ConnectionList {
        cluster,
        search: search.into(),
        server: None,
        closed: false,
        order,
        offset: 0,
        limit: 2,
    }
}

#[tokio::test]
async fn through_the_system_account() {
    let fake = Fake::start(true).await;
    let mut config = config(&fake.url);
    config.system = Auth::Password {
        user: "sys".into(),
        password: Secret::New("sys".into()),
    };
    let (backend, cluster, _dir) = backend(config).await;

    let overview = ask(&backend, OverviewGet { cluster }).await.unwrap();
    let value = &overview.value;
    let names: Vec<&str> = value.servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["n1", "n2"]);
    assert!(value.servers[0].meta_leader);
    assert_eq!(value.connections, 6);
    assert_eq!((value.streams, value.consumers), (Some(1), Some(1)));
    assert_eq!(value.messages, Some(42));
    assert!(
        value
            .problems
            .iter()
            .any(|p| p.what == Trouble::AckLimit { limit: 5 }),
        "{:?}",
        value.problems
    );
    assert!(overview.missing.is_empty(), "{:?}", overview.missing);

    let page = ask(&backend, list(cluster, "", ConnectionOrder::Name))
        .await
        .unwrap();
    assert_eq!(page.value.total, 4);
    let names: Vec<&str> = page.value.rows.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["audit", "billing"]);
    let found = list(cluster, "ship", ConnectionOrder::OutMsgs);
    let page = ask(&backend, found).await.unwrap();
    assert_eq!(page.value.total, 1);
    assert_eq!(page.value.rows[0].server_name, "n2");

    let one = ConnectionGet {
        cluster,
        server: "N1".into(),
        cid: 1,
    };
    let one = ask(&backend, one).await.unwrap();
    assert_eq!(one.subscriptions[0].subject, "orders.*");

    let reach = ReachOf {
        cluster,
        subject: "orders.new".into(),
    };
    let reach = ask(&backend, reach).await.unwrap();
    let names: Vec<&str> = reach
        .subscriptions
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    // The one of another account is not there.
    assert_eq!(names, ["billing", "shipping"], "{reach:?}");
    assert_eq!(reach.streams, [("ORDERS".into(), "orders.>".into())]);
    assert_eq!(reach.consumers, [("ORDERS".into(), "billing".into())]);
    assert!(reach.complete);
    let wild = ReachOf {
        cluster,
        subject: "orders.*".into(),
    };
    assert!(matches!(
        ask(&backend, wild).await,
        Err(ApiError::Invalid(_))
    ));

    let roots = SubjectTree {
        cluster,
        under: None,
    };
    let roots = ask(&backend, roots).await.unwrap();
    let tokens: Vec<&str> = roots.iter().map(|n| n.token.as_str()).collect();
    assert_eq!(tokens, ["audit", "orders"]);

    let raw = ServerRaw {
        cluster,
        id: "N2".into(),
    };
    assert!(ask(&backend, raw).await.unwrap().contains("\"n2\""));
    let bad = ServerRaw {
        cluster,
        id: "N2.>".into(),
    };
    assert!(matches!(
        ask(&backend, bad).await,
        Err(ApiError::NotFound(_))
    ));

    fake.publish(
        "$JS.EVENT.ADVISORY.CONSUMER.MAX_DELIVERIES.ORDERS.billing",
        json!({"type": "io.nats.jetstream.advisory.v1.max_deliver", "stream": "ORDERS",
               "consumer": "billing", "stream_seq": 9, "deliveries": 5}),
    );
    let page = EventPage {
        cluster,
        before: None,
        limit: 50,
    };
    let events = until(&backend, page, |events| {
        events.iter().any(|e| e.kind.ends_with("max_deliver"))
    })
    .await;
    assert!(events.iter().any(|e| e.kind == "relay.problem.began"));

    let rates = Listen::Rates { cluster };
    let mut listener = backend.listen(&Caller::Local, rates).await.unwrap();
    let sample = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), listener.next());
        match event.await.unwrap().unwrap() {
            LiveEvent::Rates(sample) => break sample,
            LiveEvent::Ended { error } => panic!("{error:?}"),
            _ => {}
        }
    };
    assert!(sample.in_msgs > 0.0, "{sample:?}");
    let history = RateHistory {
        cluster,
        minutes: 15,
        points: 100,
    };
    assert!(!ask(&backend, history).await.unwrap().is_empty());

    fake.silence("N2");
    let partial = until(&backend, ServerList { cluster }, |p| !p.missing.is_empty()).await;
    assert_eq!(partial.missing[0].0, "n2");
    assert_eq!(partial.value.len(), 1);
    let overview = ask(&backend, OverviewGet { cluster }).await.unwrap();
    assert!(overview.value.problems.iter().any(|p| matches!(
        (&p.about, &p.what),
        (Subject::Server { name, .. }, Trouble::ServerUnreachable { .. }) if name == "n2"
    )));
}

#[tokio::test]
async fn over_the_monitoring_addresses() {
    let fake = Fake::start(false).await;
    let one = http("N1", "n1").await;
    let moved = fake::redirect().await;
    let mut config = config(&fake.url);
    config.monitoring = vec![one, moved.clone()];
    let (backend, cluster, _dir) = backend(config).await;
    let servers = ask(&backend, ServerList { cluster }).await.unwrap();
    assert_eq!(servers.value.len(), 1);
    assert_eq!(servers.value[0].name, "n1");
    // A redirect is not followed: that address counts as not answering.
    assert!(
        servers
            .missing
            .iter()
            .any(|m| m.0 == moved && m.1.contains("302")),
        "{:?}",
        servers.missing
    );
    let page = ask(&backend, list(cluster, "", ConnectionOrder::Pending))
        .await
        .unwrap();
    assert_eq!(page.value.total, 2);
    assert_eq!(page.value.rows[0].server_name, "n1");
}

#[tokio::test]
async fn without_any_source() {
    let fake = Fake::start(false).await;
    let (backend, cluster, _dir) = backend(config(&fake.url)).await;
    let error = ask(&backend, ServerList { cluster }).await.unwrap_err();
    let ApiError::Unavailable(text) = error else {
        panic!("{error:?}");
    };
    assert!(text.contains("system account"), "{text}");
    let overview = ask(&backend, OverviewGet { cluster }).await.unwrap();
    assert!(overview.value.servers.is_empty());
    assert_eq!(overview.value.streams, Some(1));
    assert!(overview.missing[0].1.contains("monitoring address"));
    let reach = ReachOf {
        cluster,
        subject: "orders.new".into(),
    };
    let reach = ask(&backend, reach).await.unwrap();
    assert!(!reach.complete && reach.subscriptions.is_empty());
    assert_eq!(reach.streams.len(), 1);
}

#[tokio::test]
async fn what_a_viewer_of_the_cluster_sees() {
    // The stand-in ignores the account asked for, so this is Relay's own filter.
    let fake = Fake::start(true).await;
    let mut config = config(&fake.url);
    config.system = Auth::Password {
        user: "sys".into(),
        password: Secret::New("sys".into()),
    };
    let (backend, cluster, _dir) = backend(config).await;
    let viewer = user(&backend, 1, Level::View).await;
    let manager = user(&backend, 2, Level::Manage).await;

    let scope = ask_as(&backend, &viewer, ScopeGet { cluster }).await;
    assert_eq!(scope, Ok(Some("APP".into())));
    let scope = ask_as(&backend, &manager, ScopeGet { cluster }).await;
    assert_eq!(scope, Ok(None));
    for order in [ConnectionOrder::Name, ConnectionOrder::Pending] {
        let mut all = list(cluster, "", order);
        all.limit = 10;
        let page = ask_as(&backend, &viewer, all.clone()).await.unwrap().value;
        assert_eq!((page.total, page.rows.len()), (3, 3), "{order:?}");
        assert!(page.rows.iter().all(|c| c.account == "APP"), "{page:?}");
        let page = ask_as(&backend, &manager, all).await.unwrap().value;
        assert_eq!(page.total, 4, "{order:?}");
    }
    let get = |server: &str, cid| ConnectionGet {
        cluster,
        server: server.into(),
        cid,
    };
    let other = ask_as(&backend, &viewer, get("N2", 2)).await.unwrap_err();
    let none = ask_as(&backend, &viewer, get("N2", 77)).await.unwrap_err();
    assert_eq!(other, none);
    assert!(ask_as(&backend, &manager, get("N2", 2)).await.is_ok());

    let raw = ServerRaw {
        cluster,
        id: "N1".into(),
    };
    let refused = ask_as(&backend, &viewer, raw.clone()).await.unwrap_err();
    assert!(matches!(refused, ApiError::Forbidden(_)), "{refused:?}");
    assert!(ask_as(&backend, &manager, raw).await.is_ok());

    for account in ["OTHER", "APP"] {
        fake.publish(
            &format!("$SYS.ACCOUNT.{account}.CONNECT"),
            json!({"type": "io.nats.server.advisory.v1.client_connect",
                   "server": {"id": "N1", "name": "n1"},
                   "client": {"id": 5, "name": format!("new of {account}")}}),
        );
    }
    let page = EventPage {
        cluster,
        before: None,
        limit: 50,
    };
    let summaries = |events: &[Event]| {
        let all = events.iter().map(|e| e.summary.clone());
        all.collect::<Vec<_>>().join(" ")
    };
    let all = until(&backend, page.clone(), |e| {
        summaries(e).contains("new of APP")
    })
    .await;
    assert!(summaries(&all).contains("new of OTHER"));
    let own = ask_as(&backend, &viewer, page).await.unwrap();
    assert!(summaries(&own).contains("new of APP"));
    assert!(!summaries(&own).contains("new of OTHER"), "{own:?}");
}

#[tokio::test]
async fn a_viewer_sees_no_connection_when_the_own_account_is_not_known() {
    let fake = Fake::start_without_user_info().await;
    let mut config = config(&fake.url);
    config.system = Auth::Password {
        user: "sys".into(),
        password: Secret::New("sys".into()),
    };
    let (backend, cluster, _dir) = backend(config).await;
    let viewer = user(&backend, 1, Level::View).await;
    let closed = |error: ApiError| {
        let ApiError::Unavailable(text) = error else {
            panic!("{error:?}");
        };
        assert!(text.contains("manages this cluster"), "{text}");
    };
    let all = list(cluster, "", ConnectionOrder::Name);
    closed(ask_as(&backend, &viewer, all.clone()).await.unwrap_err());
    let get = ConnectionGet {
        cluster,
        server: "N1".into(),
        cid: 1,
    };
    closed(ask_as(&backend, &viewer, get).await.unwrap_err());
    let page = EventPage {
        cluster,
        before: None,
        limit: 50,
    };
    closed(ask_as(&backend, &viewer, page).await.unwrap_err());
    let mut listener = backend
        .listen(&viewer, Listen::Events { cluster })
        .await
        .unwrap();
    let Some(LiveEvent::Ended { error: Some(error) }) = listener.next().await else {
        panic!("it goes on");
    };
    closed(error);
    let reach = ReachOf {
        cluster,
        subject: "orders.new".into(),
    };
    let reach = ask_as(&backend, &viewer, reach).await.unwrap();
    assert!(reach.subscriptions.is_empty() && !reach.complete);
    let roots = SubjectTree {
        cluster,
        under: None,
    };
    // Only what the streams say.
    let roots = ask_as(&backend, &viewer, roots).await.unwrap();
    assert!(roots.iter().all(|n| n.subscriptions == 0), "{roots:?}");
    // Who manages the cluster sees them all the same.
    let page = ask(&backend, all).await.unwrap();
    assert_eq!(page.value.total, 4);
}
