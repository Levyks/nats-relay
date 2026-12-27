//! The message lab.

mod common;

use common::{cluster, open, signed_in};
use relay_api::clusters::ClusterList;
use relay_api::messages::*;
use relay_api::{ApiError, ClusterId, Time};
use relay_ui::testing::Fake;
use relay_ui::{Page, Route};

fn answered() -> Fake {
    signed_in().on::<DraftList>(|_| {
        Ok(vec![SavedDraft {
            id: 3,
            name: "A new order".into(),
            draft: Draft {
                subject: "orders.new".into(),
                headers: vec![("Tag".into(), "a".into())],
                body: "{\"id\": 1}".into(),
                encoding: Encoding::Auto,
            },
            request: false,
            shared: true,
            owner: None,
            changed: Time(0),
        }])
    })
}

fn route() -> Route {
    Route::Cluster(ClusterId(1), Page::Lab)
}

#[test]
fn the_lab_fits_wide_and_narrow() {
    for width in [1280, 420] {
        let (_, mut ui) = open(&answered(), route(), width);
        ui.button("Publish").expect_disabled();
        ui.expect_no_overflow();
        ui.assert_accessible();
    }
}

#[test]
fn a_loaded_draft_is_sent_and_a_failure_is_told_in_words() {
    let fake = answered().on::<Request>(|_| Err(ApiError::NoResponders));
    let (_, mut ui) = open(&fake, route(), 1280);
    ui.cell("A new order").scroll_into_view();
    ui.cell("A new order").click();
    ui.button("Send request").scroll_into_view();
    ui.button("Send request").click();
    ui.run_tasks();
    ui.expect_text(
        "Nobody is listening. No subscription takes requests on this subject, so nothing received it.",
    );
    let asked = fake.asked::<Request>();
    assert_eq!(asked[0].draft.subject, "orders.new");
    assert_eq!(asked[0].draft.headers, [("Tag".into(), "a".into())]);
    assert_eq!(asked[0].timeout_ms, 5000);
}

#[test]
fn on_production_nothing_leaves_before_one_says_yes() {
    let fake = answered()
        .on::<ClusterList>(|_| {
            let mut production = cluster(1, "prod");
            production.production = true;
            Ok(vec![production])
        })
        .on::<Publish>(|_| {
            Ok(Published {
                stored: Some(("ORDERS".into(), 12)),
                duplicate: false,
                size: 9,
            })
        });
    let (_, mut ui) = open(&fake, route(), 1280);
    ui.input("Subject").fill("orders.new");
    ui.button("Publish").scroll_into_view();
    ui.button("Publish").click();
    ui.run_tasks();
    assert!(fake.asked::<Publish>().is_empty());
    ui.button("Send").click();
    ui.run_tasks();
    assert_eq!(fake.asked::<Publish>().len(), 1);
    ui.by_text("Stored in ORDERS at sequence 12.")
        .expect_count(1);
}

#[test]
fn what_takes_the_right_to_manage_is_said_beforehand() {
    let fake = answered().on::<ClusterList>(|_| {
        let mut only_publishes = cluster(1, "prod");
        only_publishes.level = relay_api::Level::Publish;
        Ok(vec![only_publishes])
    });
    let (_, mut ui) = open(&fake, route(), 420);
    ui.input("Subject").fill("$KV.FLAGS.theme");
    ui.button("Publish").expect_enabled();
    ui.input("Subject").fill("$JS.API.STREAM.PURGE.X");
    ui.button("Publish").expect_disabled();
    ui.button("Send request").expect_disabled();
    ui.by_role(sagui::headless::Role::Status)
        .name("A subject that begins with $ (other than a key of a bucket) or a Nats-Rollup header can change what NATS keeps. Sending this takes the right to manage the cluster.")
        .expect_count(1);
    ui.expect_no_overflow();
}
