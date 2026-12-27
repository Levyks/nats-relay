//! The pages of streams, messages and consumers.

mod common;

use common::{open, signed_in};
use relay_api::jetstream::*;
use relay_api::messages::{Payload, Reading};
use relay_api::{ApiError, Blob, ClusterId, Time};
use relay_ui::testing::Fake;
use relay_ui::{Page, Route, StreamTab};
use sagui::headless::{Role, TestApp};

const CLUSTER: ClusterId = ClusterId(1);

fn stream(name: &str) -> Stream {
    Stream {
        config: StreamConfig {
            name: name.into(),
            subjects: vec![format!("{name}.>")],
            replicas: 3,
            max_messages: Some(1_000_000),
            ..StreamConfig::default()
        },
        created: Time(1_700_000_000_000),
        messages: 12_482,
        bytes: 18_400_000,
        first_seq: 1,
        last_seq: 12_482,
        first_at: Some(Time(1_700_000_000_000)),
        last_at: Some(Time(1_700_000_100_000)),
        deleted: 0,
        subjects_seen: Some(3),
        consumers: 1,
        replicas: vec![Replica {
            server: "n1".into(),
            leader: true,
            current: true,
            offline: false,
            lag: 0,
            active_ms: None,
        }],
        backing: name.starts_with("KV_"),
        mirror: None,
        sources: Vec::new(),
    }
}

fn consumer() -> Consumer {
    Consumer {
        stream: "orders".into(),
        config: ConsumerConfig {
            name: "billing".into(),
            max_ack_pending: Some(1000),
            ack_wait_ms: 30_000,
            ..ConsumerConfig::default()
        },
        created: Time(1_700_000_000_000),
        pending: 5,
        ack_pending: 1000,
        redelivered: 2,
        waiting: 0,
        delivered_seq: 100,
        ack_floor_seq: 90,
        last_delivered: Some(Time(1_700_000_000_000)),
        last_ack: None,
        push_bound: false,
        paused_until: None,
        replicas: Vec::new(),
    }
}

fn row(seq: u64) -> MessageRow {
    MessageRow {
        seq,
        at: Time(1_700_000_000_000),
        subject: "orders.created.a-rather-long-subject-name.eu-west".into(),
        size: 120,
        preview: "{\"order\":1}".into(),
        format: "JSON".into(),
    }
}

fn fake() -> Fake {
    signed_in()
        .on::<StreamList>(|_| {
            Ok(StreamPage {
                rows: vec![stream("orders"), stream("KV_settings")],
                more: false,
            })
        })
        .on::<StreamGet>(|op| match op.stream.as_str() {
            "orders" => Ok(stream("orders")),
            _ => Err(ApiError::NotFound("stream not found".into())),
        })
        .on::<StreamRaw>(|_| Ok("{\n  \"config\": {}\n}".into()))
        .on::<ConsumerList>(|_| {
            Ok(ConsumerPage {
                rows: vec![consumer()],
                more: false,
            })
        })
        .on::<ConsumerGet>(|_| Ok(consumer()))
        .on::<ConsumerRaw>(|_| Ok("{}".into()))
        .on::<MessageList>(|op| {
            let next = (!op.search.is_empty()).then_some(From::Before { seq: 100 });
            Ok(MessagePage {
                rows: vec![row(123), row(122)],
                scanned: 12_482,
                scanned_bytes: 18_400_000,
                next,
            })
        })
        .on::<MessageGet>(|op| {
            Ok(StoredMessage {
                seq: op.seq,
                at: Time(1_700_000_000_000),
                subject: "orders.created".into(),
                headers: vec![("Nats-Msg-Id".into(), "a-1".into())],
                payload: Payload {
                    size: 11,
                    bytes: Blob(b"{\"order\":1}".to_vec()),
                    read: Reading::Json {
                        text: "{\n  \"order\": 1\n}".into(),
                    },
                    steps: Vec::new(),
                },
            })
        })
}

fn settle(ui: &mut TestApp) {
    for _ in 0..4 {
        ui.run_tasks();
    }
}

fn check(page: Page) -> Vec<(u32, Fake, TestApp)> {
    [1280, 420]
        .into_iter()
        .map(|width| {
            let fake = fake();
            let (_, mut ui) = open(&fake, Route::Cluster(CLUSTER, page.clone()), width);
            settle(&mut ui);
            ui.expect_no_overflow();
            ui.assert_accessible();
            (width, fake, ui)
        })
        .collect()
}

#[test]
fn the_list_of_streams_hides_the_stores_until_asked() {
    for (_, _, mut ui) in check(Page::Streams) {
        ui.by_text("KV_settings").expect_count(0);
        ui.by_text("Show Key-Value and object stores").click();
        settle(&mut ui);
        ui.by_text("KV_settings").expect_visible();
        ui.expect_no_overflow();
    }
}

#[test]
fn one_stream_and_its_delete_that_wants_the_name() {
    for (_, fake, mut ui) in check(Page::Stream("orders".into(), StreamTab::Overview)) {
        ui.button("Delete…").click();
        settle(&mut ui);
        ui.button("Delete stream").expect_disabled();
        ui.input("Type the name of the stream to confirm")
            .fill("order");
        ui.button("Delete stream").expect_disabled();
        ui.input("Type the name of the stream to confirm")
            .fill("orders");
        assert!(fake.asked::<StreamDelete>().is_empty());
        ui.expect_no_overflow();
        ui.button("Delete stream").click();
        settle(&mut ui);
        assert_eq!(fake.asked::<StreamDelete>().len(), 1);
    }
}

#[test]
fn a_stream_that_is_not_there_says_so() {
    let fake = fake();
    let route = Route::Cluster(CLUSTER, Page::Stream("gone".into(), StreamTab::Overview));
    let (relay, mut ui) = open(&fake, route, 1280);
    settle(&mut ui);
    ui.by_text("This stream is not here").expect_visible();
    ui.button("Go to all streams").click();
    assert_eq!(
        relay.router.current(),
        Route::Cluster(CLUSTER, Page::Streams)
    );
}

#[test]
fn an_address_opens_its_message() {
    let route = Page::Messages("orders".into(), Some(123));
    for (width, fake, mut ui) in check(route) {
        assert_eq!(fake.asked::<MessageGet>()[0].seq, 123, "{width}");
        ui.button("Copy body").expect_visible();
    }
}

#[test]
fn a_search_says_what_it_scanned_and_goes_on() {
    for (_, fake, mut ui) in check(Page::Messages("orders".into(), None)) {
        ui.input("Words in headers and body").fill("order");
        ui.button("Show").click();
        settle(&mut ui);
        ui.by_text("Scanned 12,482 messages, 17.5 MB, 2 matches")
            .expect_count(1);
        ui.button("Search on").click();
        settle(&mut ui);
        let asked = fake.asked::<MessageList>();
        assert_eq!(asked.last().unwrap().from, From::Before { seq: 100 });
        ui.expect_no_overflow();
    }
}

#[test]
fn consumers_tell_their_trouble() {
    for (_, _, mut ui) in check(Page::Consumers) {
        ui.by_text("At the ack limit").expect_count(1);
    }
    for (_, _, mut ui) in check(Page::Consumer("orders".into(), "billing".into())) {
        ui.by_text("At the ack limit").expect_count(1);
        ui.button("Pause…").expect_visible();
    }
}

#[test]
fn a_change_that_discards_is_shown_and_warned_about_before_it_is_saved() {
    for (width, fake, mut ui) in check(Page::Stream("orders".into(), StreamTab::Overview)) {
        ui.tab("Configuration").click();
        settle(&mut ui);
        ui.expect_no_overflow();
        ui.button("Edit configuration").click();
        settle(&mut ui);
        ui.expect_no_overflow();
        ui.input("Maximum messages").scroll_into_view();
        ui.input("Maximum messages").fill("10");
        ui.button("Review changes").click();
        settle(&mut ui);
        ui.by_text("This can discard messages").expect_count(1);
        ui.by_text("Now: 1,000,000").expect_count(1);
        ui.by_text("After saving: 10").expect_count(1);
        ui.expect_no_overflow();
        assert!(fake.asked::<StreamUpdate>().is_empty(), "{width}");
        ui.button("Save").click();
        settle(&mut ui);
        let sent = fake.asked::<StreamUpdate>();
        assert_eq!(sent[0].config.max_messages, Some(10));
        assert_eq!(sent[0].config.replicas, 3);
    }
}

#[test]
fn new_messages_are_counted_and_do_not_move_the_list() {
    let last = std::rc::Rc::new(std::cell::Cell::new(123));
    let seen = last.clone();
    let fake = fake().on::<StreamGet>(move |_| {
        Ok(Stream {
            last_seq: seen.get(),
            ..stream("orders")
        })
    });
    let route = Route::Cluster(CLUSTER, Page::Messages("orders".into(), None));
    let (_, mut ui) = open(&fake, route, 1280);
    settle(&mut ui);
    last.set(128);
    ui.advance_time(std::time::Duration::from_secs(4));
    settle(&mut ui);
    assert_eq!(fake.asked::<MessageList>().len(), 1);
    ui.button("5 new in the stream").click();
    settle(&mut ui);
    assert_eq!(fake.asked::<MessageList>().len(), 2);
}

#[test]
fn the_address_follows_the_tab_and_the_message_and_the_page_stays() {
    let fake = fake();
    let stream = |tab| Route::Cluster(CLUSTER, Page::Stream("orders".into(), tab));
    let (relay, mut ui) = open(&fake, Route::Cluster(CLUSTER, Page::Streams), 1280);
    settle(&mut ui);
    relay.router.go(stream(StreamTab::Overview));
    settle(&mut ui);
    let asked = fake.asked::<StreamGet>().len();
    ui.tab("Configuration").click();
    settle(&mut ui);
    assert_eq!(relay.router.current(), stream(StreamTab::Configuration));
    assert_eq!(
        fake.asked::<StreamGet>().len(),
        asked,
        "the page was built again"
    );
    // A tab is no page of its own.
    relay.router.back();
    settle(&mut ui);
    assert_eq!(
        relay.router.current(),
        Route::Cluster(CLUSTER, Page::Streams)
    );

    let messages = |seq| Route::Cluster(CLUSTER, Page::Messages("orders".into(), seq));
    relay.router.go(messages(None));
    settle(&mut ui);
    let lists = fake.asked::<MessageList>().len();
    ui.by_role(Role::ListBoxOption)
        .name("orders.created.a-rather-long-subject-name.eu-west, #122")
        .click();
    settle(&mut ui);
    assert_eq!(relay.router.current(), messages(Some(122)));
    assert_eq!(
        fake.asked::<MessageList>().len(),
        lists,
        "the list was asked again"
    );
}
