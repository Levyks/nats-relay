//! The window around the pages.

mod common;

use common::{cluster, open, signed_in};
use relay_api::ClusterId;
use relay_api::access::WhoAmI;
use relay_api::clusters::ClusterList;
use relay_api::jetstream::StreamList;
use relay_api::{ApiError, Code};
use relay_ui::testing::Fake;
use relay_ui::{Page, Route};
use sagui::headless::{Role, TestApp};

#[test]
fn the_sidebar_is_that_of_the_cluster_on_show() {
    let fake = signed_in().on::<ClusterList>(|_| Ok(vec![cluster(1, "prod"), cluster(2, "dev")]));
    let (relay, mut ui) = open(&fake, Route::Clusters, 1280);
    ui.by_role(Role::Link).name("Clusters").expect_visible();
    ui.by_text("JetStream").expect_count(0);
    relay.open(ClusterId(1), Page::Overview);
    ui.run_tasks();
    ui.by_text("JetStream").expect_visible();
    ui.by_role(Role::Button).name("prod").expect_count(1);
    ui.expect_no_overflow();
    ui.assert_accessible();
}

#[test]
fn a_cluster_that_is_gone_says_so() {
    let fake = signed_in().on::<ClusterList>(|_| Ok(vec![cluster(1, "prod")]));
    let (_, mut ui) = open(&fake, Route::Cluster(ClusterId(9), Page::Streams), 1280);
    ui.by_text("This cluster is not here").expect_visible();
}

#[test]
fn an_unknown_address_leads_home() {
    let fake = signed_in();
    let (relay, mut ui) = open(&fake, Route::NotFound("/nowhere".into()), 420);
    ui.expect_no_overflow();
    ui.button("Go to all clusters").click();
    assert_eq!(relay.router.current(), Route::Clusters);
}

#[test]
fn without_a_session_nothing_of_the_console_shows() {
    let fake = Fake::new().on::<WhoAmI>(|_| Err(ApiError::SignedOut));
    let (_, mut ui) = open(&fake, Route::Cluster(ClusterId(1), Page::Streams), 1280);
    ui.by_text("JetStream").expect_count(0);
    assert!(
        fake.asked::<ClusterList>().is_empty(),
        "it asks for nothing else"
    );
}

#[test]
fn an_error_on_screen_changes_with_the_language() {
    let fake = signed_in().on::<StreamList>(|_| Err(ApiError::Timeout(Code::NatsTimeout.say())));
    let relay = fake.relay();
    let [english, brazilian] = relay_ui::languages();
    relay.locale.set(english);
    relay
        .router
        .replace(Route::Cluster(ClusterId(1), Page::Streams));
    let mut ui = TestApp::with_localization_signal(
        sagui::core::tree::scoped_view(move |_| relay_ui::root(relay)),
        relay.locale,
    );
    for _ in 0..4 {
        ui.run_tasks();
    }
    ui.expect_text("NATS did not answer in time.");
    let asked = fake.asked::<StreamList>().len();
    relay.locale.set(brazilian);
    ui.pump_frame();
    ui.expect_text("O NATS não respondeu a tempo.");
    assert_eq!(fake.asked::<StreamList>().len(), asked);
}
