//! What leads from one page to another, and what is kept or told across them.

mod common;

use common::{open, signed_in};
use relay_api::access::{Language, Preferences, PreferencesGet, PreferencesSet, ThemeChoice};
use relay_api::decode::{DecodeBytes, ProfileList, TypeNames};
use relay_api::jetstream::*;
use relay_api::live::LiveMessage;
use relay_api::messages::{DraftList, Payload, Publish, Reading};
use relay_api::{Blob, ClusterId, Listen, LiveEvent, Time};
use relay_ui::testing::Fake;
use relay_ui::{Page, Route, StreamTab};
use sagui::headless::TestApp;
use sagui::prelude::*;
use std::time::Duration;

const ID: ClusterId = ClusterId(1);

fn settle(ui: &mut TestApp) {
    for _ in 0..4 {
        ui.run_tasks();
    }
}

fn at(fake: &Fake, page: Page, width: u32) -> TestApp {
    let (_, mut ui) = open(fake, Route::Cluster(ID, page), width);
    settle(&mut ui);
    ui
}

fn json(size: u64) -> Payload {
    Payload {
        size,
        bytes: Blob(b"{\"order\":1}".to_vec()),
        read: Reading::Json {
            text: "{\n  \"order\": 1\n}".into(),
        },
        steps: Vec::new(),
    }
}

fn messages(payload: Payload) -> Fake {
    signed_in()
        .on::<StreamGet>(|_| {
            Ok(Stream {
                config: StreamConfig {
                    name: "orders".into(),
                    ..StreamConfig::default()
                },
                created: Time(0),
                messages: 1,
                bytes: 11,
                first_seq: 1,
                last_seq: 1,
                first_at: None,
                last_at: None,
                deleted: 0,
                subjects_seen: None,
                consumers: 0,
                replicas: Vec::new(),
                backing: false,
                mirror: None,
                sources: Vec::new(),
            })
        })
        .on::<MessageList>(|_| {
            Ok(MessagePage {
                rows: vec![MessageRow {
                    seq: 1,
                    at: Time(0),
                    subject: "orders.new".into(),
                    size: 11,
                    preview: "{}".into(),
                    format: "JSON".into(),
                }],
                scanned: 1,
                scanned_bytes: 11,
                next: None,
            })
        })
        .on::<MessageGet>(move |op| {
            Ok(StoredMessage {
                seq: op.seq,
                at: Time(0),
                subject: "orders.new".into(),
                headers: vec![("Trace".into(), "abc".into())],
                payload: payload.clone(),
            })
        })
        .on::<DraftList>(|_| Ok(Vec::new()))
}

#[test]
fn a_stored_message_fills_the_lab_and_nothing_is_sent() {
    for width in [1280, 420] {
        let fake = messages(json(11));
        let mut ui = at(&fake, Page::Messages("orders".into(), Some(1)), width);
        ui.button("Open in Message lab").click();
        settle(&mut ui);
        ui.input("Subject").expect_value("orders.new");
        ui.input("Body").expect_value("{\n  \"order\": 1\n}");
        ui.input("Name").expect_value("Trace");
        ui.input("Value").expect_value("abc");
        assert!(fake.asked::<Publish>().is_empty());
        ui.expect_no_overflow();
        ui.assert_accessible();
    }
}

#[test]
fn a_body_of_which_only_a_part_is_here_is_not_brought_to_the_lab() {
    for width in [1280, 420] {
        let fake = messages(json(1 << 20));
        let mut ui = at(&fake, Page::Messages("orders".into(), Some(1)), width);
        ui.button("Open in Message lab").expect_disabled();
        ui.expect_no_overflow();
    }
}

#[test]
fn a_live_message_goes_to_the_lab_as_the_rules_read_it() {
    let fake = signed_in()
        .on::<DraftList>(|_| Ok(Vec::new()))
        .on::<DecodeBytes>(|op| {
            Ok(Payload {
                size: op.body.0.len() as u64,
                bytes: op.body,
                read: Reading::Protobuf {
                    type_name: "shop.v1.Order".into(),
                    messages: vec!["{\"orderId\": \"o-7\"}".into()],
                    unknown_fields: true,
                },
                steps: Vec::new(),
            })
        });
    let mut ui = at(&fake, Page::Live, 1280);
    ui.input("Subjects to watch").fill("orders.>");
    ui.button("Watch").click();
    ui.run_tasks();
    let what = Listen::Messages {
        cluster: ID,
        subjects: vec!["orders.>".into()],
    };
    fake.emit(&what, LiveEvent::Started);
    fake.emit(
        &what,
        LiveEvent::Message(LiveMessage {
            nr: 1,
            at: Time(0),
            subject: "orders.new".into(),
            reply: None,
            headers: Vec::new(),
            size: 4,
            body: Blob(vec![10, 2, 111, 55]),
            preview: String::new(),
            format: "shop.v1.Order".into(),
        }),
    );
    // And the socket was away for a while.
    fake.emit(&what, LiveEvent::Interrupted);
    ui.run_tasks();
    ui.advance_time(Duration::from_millis(100));
    ui.run_tasks();
    ui.expect_text("The connection was interrupted. Messages in between are missing.");
    ui.by_text("orders.new").click();
    settle(&mut ui);
    ui.button("Open in Message lab").click();
    settle(&mut ui);
    ui.input("Subject").expect_value("orders.new");
    ui.input("Message type").expect_value("shop.v1.Order");
    ui.expect_text("Fields that the schema does not know are not in this JSON.");
}

#[test]
fn what_a_person_chose_is_on_before_the_first_page_and_a_new_choice_is_kept() {
    let fake = signed_in()
        .on::<PreferencesGet>(|_| {
            Ok(Preferences {
                theme: Some(ThemeChoice::Dark),
                language: Some(Language::Portuguese),
            })
        })
        .on::<PreferencesSet>(|_| Ok(()));
    let (relay, mut ui) = open(&fake, Route::Settings, 1280);
    settle(&mut ui);
    let tag = relay
        .locale
        .with_untracked(|l| l.formats().language_tag.clone());
    assert!(tag.starts_with("pt"), "{tag}");
    assert_eq!(relay.theme.get_untracked(), ThemeMode::Dark);
    assert!(fake.asked::<PreferencesSet>().is_empty());
    ui.by_text("English").click();
    settle(&mut ui);
    let kept = fake.asked::<PreferencesSet>();
    assert_eq!(
        kept.last().unwrap().preferences.language,
        Some(Language::English)
    );
    assert_eq!(kept.last().unwrap().preferences.theme, None);
}

#[test]
fn an_address_opens_its_tab_and_a_cut_list_says_so() {
    let fake = messages(json(11)).on::<ConsumerList>(|_| {
        Ok(ConsumerPage {
            rows: Vec::new(),
            more: true,
        })
    });
    for width in [1280, 420] {
        let mut ui = at(
            &fake,
            Page::Stream("orders".into(), StreamTab::Consumers),
            width,
        );
        ui.expect_text("Only the first 0 consumers are shown. There are more.");
        ui.expect_no_overflow();
    }
}

#[test]
fn a_new_profile_for_calls_watches_the_reply_inboxes_and_says_so() {
    let fake = signed_in()
        .on::<ProfileList>(|_| Ok(Vec::new()))
        .on::<TypeNames>(|_| Ok(Vec::new()));
    for width in [1280, 420] {
        let mut ui = at(&fake, Page::Profiles, width);
        ui.button("New profile").click();
        settle(&mut ui);
        ui.by_text("Describes remote calls").click();
        settle(&mut ui);
        ui.by_text("Watch reply inboxes (_INBOX.>)").expect_count(1);
        assert!(ui.dump().contains("Turn this off to record calls"));
        ui.expect_no_overflow();
    }
}
