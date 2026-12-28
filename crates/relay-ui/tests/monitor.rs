//! The pages about the state of a cluster.

mod common;

use common::{open, signed_in};
use relay_api::monitor::*;
use relay_api::{ApiError, ClusterId, Listen, LiveEvent, Time};
use relay_ui::testing::Fake;
use relay_ui::{Page, Relay, Route};
use sagui::headless::{Role, TestApp};
use sagui::localization::packs;

const C: ClusterId = ClusterId(1);

fn server(name: &str) -> Server {
    Server {
        id: format!("ID{name}"),
        name: name.into(),
        version: "2.15.4".into(),
        address: "10.0.0.1:4222".into(),
        cpu: 12.0,
        cores: 4,
        memory: 40_000_000,
        connections: 3,
        subscriptions: 9,
        slow_consumers: 0,
        in_msgs: 100,
        out_msgs: 200,
        in_bytes: 1000,
        out_bytes: 2000,
        started: Time(1_000),
        jetstream: Some(ServerStorage {
            memory: 0,
            max_memory: 1 << 30,
            store: 1 << 20,
            max_store: 1 << 30,
            streams: 2,
            consumers: 3,
        }),
        meta_leader: name == "n1",
    }
}

fn partial<T>(value: T) -> Partial<T> {
    Partial {
        value,
        missing: vec![("n3".into(), "did not answer".into())],
        at: Time(0),
    }
}

fn connection(cid: u64, name: &str) -> Connection {
    Connection {
        server: "IDn1".into(),
        server_name: "n1".into(),
        cid,
        name: name.into(),
        ip: "10.1.2.3".into(),
        port: 50000,
        account: "APP".into(),
        user: "app".into(),
        lang: "rust".into(),
        version: "0.53.0".into(),
        tls: None,
        rtt_us: Some(420),
        started: Time(1_000),
        last_activity: Time(2_000),
        pending_bytes: 0,
        in_msgs: 5,
        out_msgs: 7,
        in_bytes: 50,
        out_bytes: 70,
        subscription_count: 1,
        subscriptions: vec![Subscription {
            subject: "orders.eu.new".into(),
            queue: Some("workers".into()),
            delivered: 3,
        }],
        closed: None,
    }
}

fn event(id: u64, severity: Severity, summary: &str) -> Event {
    Event {
        id,
        at: Time(3_600_000),
        severity,
        about: Subject::Stream {
            name: "ORDERS".into(),
        },
        kind: "relay.test".into(),
        summary: summary.into(),
        json: Some("{\"a\":1}".into()),
    }
}

/// About the consumer `billing`, always the same one.
fn problem(what: Trouble) -> Problem {
    Problem {
        severity: Severity::Danger,
        about: Subject::Consumer {
            stream: "ORDERS".into(),
            name: "billing".into(),
        },
        what,
        since: Time(0),
    }
}

fn behind(lag: u64) -> Trouble {
    Trouble::ReplicaBehind {
        server: "n2".into(),
        lag,
    }
}

fn backend() -> Fake {
    signed_in()
        .on::<OverviewGet>(|_| {
            Ok(partial(Overview {
                servers: vec![server("n1"), server("n2")],
                connections: 6,
                subscriptions: 18,
                streams: Some(2),
                consumers: Some(3),
                messages: Some(12345),
                problems: vec![problem(Trouble::AckLimit { limit: 1000 })],
            }))
        })
        .on::<RateHistory>(|_| {
            Ok((0..10)
                .map(|i| Sample {
                    at: Time(i * 2000),
                    in_msgs: 10.0,
                    out_msgs: 20.0,
                    in_bytes: 1000.0,
                    out_bytes: 2000.0,
                })
                .collect())
        })
        .on::<ServerList>(|_| Ok(partial(vec![server("n1"), server("n2")])))
        .on::<ServerRaw>(|_| Ok("{\n  \"server_id\": \"IDn1\"\n}".into()))
        .on::<ConnectionList>(|_| {
            Ok(partial(ConnectionPage {
                rows: vec![connection(1, "billing"), connection(2, "")],
                total: 230,
                unseen: 0,
            }))
        })
        .on::<ConnectionGet>(|op| Ok(connection(op.cid, "billing")))
        .on::<ScopeGet>(|_| Ok(None))
        .on::<ReachOf>(|_| {
            Ok(Reach {
                subscriptions: vec![ReachSubscription {
                    pattern: "orders.>".into(),
                    queue: Some("workers".into()),
                    server: "n1".into(),
                    server_id: "IDn1".into(),
                    cid: 1,
                    name: "billing".into(),
                }],
                streams: vec![("ORDERS".into(), "orders.>".into())],
                consumers: vec![("ORDERS".into(), "billing".into())],
                complete: false,
            })
        })
        .on::<SubjectTree>(|op| {
            let node = |path: &str, token: &str, children| SubjectNode {
                path: path.into(),
                token: token.into(),
                children,
                subscriptions: 1,
                streams: vec!["ORDERS".into()],
            };
            Ok(match op.under.as_deref() {
                None => vec![node("orders", "orders", true)],
                _ => vec![node("orders.eu", "eu", false)],
            })
        })
        .on::<EventPage>(|_| {
            Ok(vec![
                event(2, Severity::Warning, "Something to look at."),
                event(1, Severity::Info, "Nothing to worry about."),
            ])
        })
}

fn at(page: Page, width: u32) -> (Fake, Relay, TestApp) {
    let fake = backend();
    let (relay, mut ui) = open(&fake, Route::Cluster(C, page), width);
    ui.run_tasks();
    (fake, relay, ui)
}

/// Lets what came over a listener reach the screen.
fn frame(ui: &mut TestApp) {
    ui.run_tasks();
    ui.advance_time(std::time::Duration::from_millis(50));
    ui.run_tasks();
}

#[test]
fn every_page_fits_wide_and_narrow() {
    let pages = [
        Page::Overview,
        Page::Events,
        Page::Servers,
        Page::Server("n1".into()),
        Page::Connections,
        Page::ServerConnections("n1".into()),
        Page::Connection("IDn1".into(), 1),
        Page::Subjects(None),
        Page::Subjects(Some("orders.eu.new".into())),
    ];
    for page in pages {
        for width in [1280, 420] {
            eprintln!("{page:?} at {width}");
            let (_, _, ui) = at(page.clone(), width);
            ui.expect_no_overflow();
            ui.assert_accessible();
        }
    }
}

#[test]
fn the_overview_says_what_is_missing_and_what_is_wrong() {
    let (fake, relay, mut ui) = at(Page::Overview, 1280);
    ui.by_text("2 / 3").expect_visible();
    ui.expect_text("Showing partial data. 2 of 3 servers answered.\nn3: did not answer");
    ui.expect_text(
        "It has 1,000 unacknowledged messages, which is its limit. NATS delivers nothing more \
         until some are acknowledged.",
    );
    let rates = Listen::Rates { cluster: C };
    let sample = Sample {
        at: Time(i64::MAX / 2),
        in_msgs: 4321.0,
        out_msgs: 1.0,
        in_bytes: 1.0,
        out_bytes: 1.0,
    };
    assert_eq!(fake.emit(&rates, LiveEvent::Rates(sample)), 1);
    frame(&mut ui);
    ui.expect_text("In: 4,321/s");
    ui.by_role(Role::Link)
        .name("Consumer ORDERS / billing")
        .click();
    assert_eq!(
        relay.router.current(),
        Route::Cluster(C, Page::Consumer("ORDERS".into(), "billing".into()))
    );
}

#[test]
fn a_consumer_with_several_problems_counts_once() {
    let fake = backend().on::<OverviewGet>(|_| {
        Ok(partial(Overview {
            servers: Vec::new(),
            connections: 0,
            subscriptions: 0,
            streams: Some(2),
            consumers: Some(3),
            messages: Some(0),
            problems: vec![
                problem(Trouble::AckLimit { limit: 1 }),
                problem(behind(1)),
                problem(behind(2000)),
            ],
        }))
    });
    let (_, mut ui) = open(&fake, Route::Cluster(C, Page::Overview), 1280);
    ui.run_tasks();
    ui.expect_text("1 needs attention");
    ui.by_text("Its replica on n2 is 1 operation behind.")
        .expect_count(1);
    ui.by_text("Its replica on n2 is 2,000 operations behind.")
        .expect_count(1);
}

#[test]
fn without_server_figures_nothing_is_zero() {
    let fake = backend()
        .on::<OverviewGet>(|_| {
            Ok(Partial {
                value: Overview {
                    servers: Vec::new(),
                    connections: 0,
                    subscriptions: 0,
                    streams: None,
                    consumers: None,
                    messages: None,
                    problems: Vec::new(),
                },
                missing: vec![(String::new(), "Set up the system account.".into())],
                at: Time(0),
            })
        })
        .on::<RateHistory>(|_| Err(ApiError::Unavailable("No figures.".into())));
    let (_, mut ui) = open(&fake, Route::Cluster(C, Page::Overview), 420);
    ui.run_tasks();
    ui.expect_text("Showing partial data. Set up the system account.");
    ui.by_text("0").expect_count(0);
    ui.expect_no_overflow();
}

#[test]
fn another_question_leaves_the_table_where_it_is_until_answered() {
    let (fake, _, mut ui) = at(Page::Connections, 1280);
    let before = ui.by_role(Role::Grid).bounds();
    fake.hold();
    ui.button("Next").click();
    ui.run_tasks();
    assert_eq!(fake.asked::<ConnectionList>().last().unwrap().offset, 100);
    // On its way, also for longer than it takes to dim.
    ui.advance_time(std::time::Duration::from_millis(600));
    assert_eq!(ui.by_role(Role::Grid).bounds(), before);
    ui.by_text("billing").expect_count(1);
    fake.release();
    ui.run_tasks();
    assert_eq!(ui.by_role(Role::Grid).bounds(), before);
}

#[test]
fn connections_page_by_page() {
    let (fake, relay, mut ui) = at(Page::Connections, 1280);
    ui.expect_text("1 to 2 of 230");
    ui.button("Previous").expect_disabled();
    ui.button("Next").click();
    ui.run_tasks();
    let asked = fake.asked::<ConnectionList>();
    assert_eq!(asked.last().unwrap().offset, 100);
    ui.input("Search").fill("bill");
    ui.advance_time(std::time::Duration::from_millis(400));
    ui.run_tasks();
    let asked = fake.asked::<ConnectionList>();
    let last = asked.last().unwrap();
    assert_eq!((last.search.as_str(), last.offset), ("bill", 0));
    ui.by_text("billing").click();
    assert_eq!(
        relay.router.current(),
        Route::Cluster(C, Page::Connection("IDn1".into(), 1))
    );
}

#[test]
fn a_link_from_a_server_narrows_the_connections_to_it() {
    let (fake, _, _ui) = at(Page::ServerConnections("n2".into()), 1280);
    let asked = fake.asked::<ConnectionList>();
    assert!(!asked.is_empty());
    assert!(
        asked.iter().all(|q| q.server.as_deref() == Some("IDn2")),
        "{asked:?}"
    );
}

#[test]
fn who_gets_a_subject_and_the_tree_beside_it() {
    let (fake, _, mut ui) = at(Page::Subjects(None), 1280);
    ui.input("Who gets a message on this subject?")
        .fill("orders.eu.new");
    ui.button("Ask").click();
    ui.run_tasks();
    assert_eq!(fake.asked::<ReachOf>()[0].subject, "orders.eu.new");
    ui.expect_text(
        "The answer may be incomplete: Relay cannot see all connections of this account.",
    );
    ui.by_role(Role::Link)
        .name("ORDERS / billing")
        .expect_visible();
    // Opening a branch asks for its children.
    ui.tree_item("orders  (ORDERS \u{00d7}1)").click();
    ui.press_key(sagui::prelude::Key::Right, Default::default());
    for _ in 0..3 {
        ui.run_tasks();
    }
    ui.by_text("eu  (ORDERS \u{00d7}1)").expect_visible();
    ui.by_text("eu  (ORDERS \u{00d7}1)").click();
    ui.run_tasks();
    assert_eq!(fake.asked::<ReachOf>().last().unwrap().subject, "orders.eu");
}

#[test]
fn events_arrive_and_filter_by_severity() {
    let (fake, _, mut ui) = at(Page::Events, 1280);
    ui.by_text("Nothing to worry about.").expect_visible();
    let events = Listen::Events { cluster: C };
    let new = event(3, Severity::Danger, "A leader was lost.");
    assert_eq!(fake.emit(&events, LiveEvent::Event(new)), 1);
    frame(&mut ui);
    ui.by_text("A leader was lost.").expect_visible();
    ui.radio("Serious").click();
    ui.run_tasks();
    ui.by_text("Nothing to worry about.").expect_count(0);
    ui.by_text("A leader was lost.").click();
    ui.run_tasks();
    ui.expect_text("Kind: relay.test");
}

#[test]
fn a_viewer_is_told_what_is_narrowed_and_offered_no_raw_answer() {
    let viewer = || {
        let mut cluster = common::cluster(1, "prod");
        cluster.rights = relay_api::Rights::READ;
        backend()
            .on::<relay_api::clusters::ClusterList>(move |_| Ok(vec![cluster.clone()]))
            .on::<ScopeGet>(|_| Ok(Some("ORDERS".into())))
    };
    let narrowed = "Only connections of the account ORDERS are shown.";
    for page in [Page::Connections, Page::Events] {
        let (_, mut ui) = open(&viewer(), Route::Cluster(C, page), 420);
        ui.run_tasks();
        ui.expect_text(narrowed);
        ui.expect_no_overflow();
    }
    let (_, mut ui) = open(
        &viewer(),
        Route::Cluster(C, Page::Server("n1".into())),
        1280,
    );
    ui.run_tasks();
    ui.by_text("Raw answer (/varz)").expect_count(0);
    let (_, _, mut manager) = at(Page::Server("n1".into()), 1280);
    manager.by_text("Raw answer (/varz)").expect_count(1);
}

#[test]
fn a_subscription_leads_to_its_connection() {
    let (_, relay, mut ui) = at(Page::Subjects(Some("orders.eu.new".into())), 1280);
    ui.by_role(Role::Link).name("billing").click();
    assert_eq!(
        relay.router.current(),
        Route::Cluster(C, Page::Connection("IDn1".into(), 1))
    );
}

#[test]
fn relays_own_events_are_in_the_language_of_the_user() {
    let problem = Problem {
        severity: Severity::Danger,
        about: Subject::Stream {
            name: "ORDERS".into(),
        },
        what: Trouble::NoLeader,
        since: Time(0),
    };
    let mut told = event(1, Severity::Danger, "Stream ORDERS has no leader.");
    told.kind = "relay.problem.began".into();
    told.json = Some(serde_json::to_string(&problem).unwrap());
    let fake = backend().on::<EventPage>(move |_| Ok(vec![told.clone()]));
    let said = [
        "Stream ORDERS: It has no leader, so it accepts nothing until one is elected.",
        "Stream ORDERS: Não há líder, então nada é aceito até que um seja eleito.",
    ];
    for (pack, language, said) in [
        (packs::english(), 0, said[0]),
        (packs::brazilian_portuguese(), 1, said[1]),
    ] {
        let relay = fake.relay();
        relay.locale.set(relay_ui::languages()[language].clone());
        relay.router.replace(Route::Cluster(C, Page::Events));
        let mut ui = TestApp::builder()
            .size(1280, 800)
            .reduced_motion(true)
            .locale(pack)
            .mount(move || relay_ui::root(relay));
        for _ in 0..4 {
            frame(&mut ui);
        }
        ui.by_text(said).expect_count(1);
    }
}
