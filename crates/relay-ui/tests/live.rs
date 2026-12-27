//! Live messages.

mod common;

use common::{open, signed_in};
use relay_api::live::LiveMessage;
use relay_api::{Blob, ClusterId, Listen, LiveEvent, Time};
use relay_ui::{Page, Route};

fn message(nr: u64) -> LiveEvent {
    LiveEvent::Message(LiveMessage {
        nr,
        at: Time(0),
        subject: format!("orders.n{nr}"),
        reply: None,
        headers: Vec::new(),
        size: 7,
        body: Blob(b"{\"a\":1}".to_vec()),
        preview: "{ \"a\": 1 }".into(),
        format: "json".into(),
    })
}

fn route() -> Route {
    Route::Cluster(ClusterId(1), Page::Live)
}

#[test]
fn live_messages_fit_wide_and_narrow() {
    for width in [1280, 420] {
        let (_, mut ui) = open(&signed_in(), route(), width);
        ui.button("Watch").expect_disabled();
        ui.expect_no_overflow();
        ui.assert_accessible();
    }
}

#[test]
fn a_pause_holds_still_and_what_was_left_out_is_told() {
    let fake = signed_in();
    let (_, mut ui) = open(&fake, route(), 1280);
    ui.input("Subjects to watch").fill("orders.>");
    ui.button("Watch").click();
    ui.run_tasks();
    let what = Listen::Messages {
        cluster: ClusterId(1),
        subjects: vec!["orders.>".into()],
    };
    assert_eq!(fake.emit(&what, LiveEvent::Started), 1);
    fake.emit(&what, message(1));
    ui.run_tasks();
    ui.advance_time(std::time::Duration::from_millis(100));
    ui.run_tasks();
    ui.expect_text("Watching orders.>");
    ui.by_text("orders.n1").expect_count(1);
    ui.button("Pause").click();
    fake.emit(&what, message(2));
    fake.emit(&what, LiveEvent::Dropped { count: 40 });
    ui.run_tasks();
    ui.advance_time(std::time::Duration::from_millis(100));
    ui.by_text("orders.n2").expect_count(0);
    ui.expect_text("Paused: 1 waiting");
    ui.expect_text("40 left out");
    ui.button("Resume").click();
    ui.run_tasks();
    ui.by_text("orders.n2").expect_count(1);

    ui.by_text("orders.n2").click();
    ui.run_tasks();
    ui.button("Close").expect_visible();
    ui.expect_no_overflow();
}
