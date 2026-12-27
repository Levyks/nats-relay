//! The pages about who gets in: clusters, their settings, users and sign-in.

mod common;

use common::{cluster, open, signed_in};
use relay_api::access::*;
use relay_api::clusters::*;
use relay_api::{ApiError, ClusterId, Level, Time};
use relay_ui::Route;
use relay_ui::testing::Fake;

const WIDTHS: [u32; 2] = [1280, 420];

fn user(id: i64, name: &str, admin: bool) -> User {
    User {
        id: UserId(id),
        name: name.into(),
        admin,
        can_add_clusters: admin,
        disabled: false,
        created: Time(0),
    }
}

/// The web console, signed in as the administrator, with one cluster.
fn web() -> Fake {
    Fake::new()
        .signing_in()
        .on::<WhoAmI>(|_| {
            Ok(Me {
                user: Some(user(1, "admin", true)),
                can_add_clusters: true,
                version: "test".into(),
            })
        })
        .on::<ClusterList>(|_| Ok(vec![cluster(1, "prod")]))
}

fn stored() -> ClusterConfig {
    ClusterConfig {
        name: "prod".into(),
        urls: vec!["nats://nats.example.com:4222".into()],
        auth: Auth::Password {
            user: "relay".into(),
            password: Secret::Kept,
        },
        ..ClusterConfig::default()
    }
}

#[test]
fn a_console_without_clusters_offers_to_add_one() {
    for width in WIDTHS {
        let fake = signed_in().on::<ClusterList>(|_| Ok(Vec::new()));
        let (relay, mut ui) = open(&fake, Route::Clusters, width);
        ui.by_text("No clusters yet").expect_visible();
        ui.expect_no_overflow();
        ui.assert_accessible();
        // The one in the empty state and the one of the title.
        ui.by_role(sagui::headless::Role::Button)
            .name("Add cluster")
            .expect_count(2);
        relay.router.go(Route::ClusterSettings(None));
        ui.run_tasks();
        ui.input("Name").fill("orders");
        ui.input("Server addresses").fill("nats://127.0.0.1:4222");
        ui.expect_no_overflow();
        ui.assert_accessible();
    }
}

#[test]
fn clusters_show_as_cards() {
    for width in WIDTHS {
        let fake = web().on::<ClusterList>(|_| {
            let mut prod = cluster(1, "orders-production-europe-west");
            prod.production = true;
            prod.read_only = true;
            let mut dev = cluster(2, "dev");
            dev.level = Level::View;
            dev.link = Link::Lost {
                since: Time(0),
                error: "Cannot connect: connection refused by 10.0.0.1:4222".into(),
            };
            Ok(vec![prod, dev])
        });
        let (_, mut ui) = open(&fake, Route::Clusters, width);
        ui.by_text("dev").expect_visible();
        // Only the cluster the user manages has settings.
        ui.by_role(sagui::headless::Role::Button)
            .name("Settings")
            .expect_count(1);
        ui.expect_no_overflow();
        ui.assert_accessible();
    }
}

#[test]
fn a_stored_secret_stays_unless_a_new_one_is_typed() {
    for width in WIDTHS {
        let fake = web()
            .on::<ClusterConfigGet>(|_| Ok(stored()))
            .on::<GrantList>(|_| Ok(vec![(user(2, "ann", false), Level::View)]))
            .on::<UserNames>(|_| Ok(vec![(UserId(2), "ann".into()), (UserId(3), "bo".into())]))
            .on::<ClusterChange>(|_| Ok(()))
            .on::<ClusterTest>(|_| Err(ApiError::Offline("Cannot connect: refused".into())));
        let (_, mut ui) = open(&fake, Route::ClusterSettings(Some(ClusterId(1))), width);
        ui.expect_no_overflow();
        ui.assert_accessible();
        ui.button("Test connection").scroll_into_view();
        ui.button("Test connection").click();
        ui.run_tasks();
        ui.by_text("Cannot connect: refused").expect_count(1);
        assert_eq!(fake.asked::<ClusterTest>()[0].like, Some(ClusterId(1)));
        ui.button("Save").scroll_into_view();
        ui.button("Save").click();
        ui.run_tasks();
        assert_eq!(fake.asked::<ClusterChange>()[0].config, stored());
        // The toast lies over the foot of a small window for a while.
        ui.advance_time(std::time::Duration::from_secs(20));
        ui.input("Password").scroll_into_view();
        ui.input("Password").fill("new-secret");
        ui.button("Save").scroll_into_view();
        ui.button("Save").click();
        ui.run_tasks();
        assert_eq!(
            fake.asked::<ClusterChange>()[1].config.auth,
            Auth::Password {
                user: "relay".into(),
                password: Secret::New("new-secret".into())
            }
        );
        ui.expect_no_overflow();
    }
}

#[test]
fn forgetting_asks_first_and_the_desktop_shows_nothing_about_users() {
    let fake = signed_in()
        .on::<ClusterConfigGet>(|_| Ok(stored()))
        .on::<ClusterForget>(|_| Ok(()));
    let (_, mut ui) = open(&fake, Route::ClusterSettings(Some(ClusterId(1))), 1280);
    ui.by_text("Who can use this cluster").expect_count(0);
    assert!(fake.asked::<GrantList>().is_empty());
    ui.button("Forget cluster…").scroll_into_view();
    ui.button("Forget cluster…").click();
    assert!(fake.asked::<ClusterForget>().is_empty());
    ui.button("Forget cluster").click();
    ui.run_tasks();
    assert_eq!(fake.asked::<ClusterForget>().len(), 1);
}

#[test]
fn users_are_listed_and_edited() {
    for width in WIDTHS {
        let fake = web()
            .on::<UserList>(|_| Ok(vec![user(1, "admin", true), user(2, "ann", false)]))
            .on::<UserSave>(|_| Ok(user(3, "bo", false)));
        let (_, mut ui) = open(&fake, Route::Users, width);
        ui.by_text("ann").expect_visible();
        ui.expect_no_overflow();
        ui.assert_accessible();
        ui.button("Add user").click();
        ui.run_tasks();
        ui.input("Name").fill("bo");
        ui.input("Password").fill("short");
        ui.button("Save").click();
        assert!(fake.asked::<UserSave>().is_empty(), "too short a password");
        ui.input("Password").fill("long enough");
        ui.expect_no_overflow();
        ui.assert_accessible();
        ui.button("Save").click();
        ui.run_tasks();
        assert_eq!(fake.asked::<UserSave>()[0].id, None);
    }
}

#[test]
fn the_audit_log_and_the_settings_fit() {
    for width in WIDTHS {
        let fake = web().on::<AuditPage>(|_| {
            Ok(vec![AuditEntry {
                id: 1,
                at: Time(0),
                user: "admin".into(),
                cluster: "prod".into(),
                action: "StreamPurge".into(),
                target: "ORDERS".into(),
                error: None,
            }])
        });
        let (relay, mut ui) = open(&fake, Route::Audit, width);
        ui.by_text("StreamPurge").expect_count(1);
        ui.expect_no_overflow();
        ui.assert_accessible();
        relay.router.go(Route::Settings);
        ui.run_tasks();
        ui.by_text("Change password").expect_count(2);
        ui.expect_no_overflow();
        ui.assert_accessible();
    }
}

#[test]
fn without_a_session_the_page_for_signing_in_is_asked_for() {
    let gone = std::rc::Rc::new(std::cell::Cell::new(false));
    let now = gone.clone();
    let who = web();
    let fake = who.on::<WhoAmI>(move |_| {
        if now.get() {
            return Err(ApiError::SignedOut);
        }
        Ok(Me {
            user: Some(user(1, "admin", true)),
            can_add_clusters: true,
            version: "test".into(),
        })
    });
    let (_, mut ui) = open(&fake, Route::Clusters, 1280);
    assert_eq!(fake.signed_out_times(), 0);
    gone.set(true);
    ui.button("Sign out").click();
    ui.run_tasks();
    assert_eq!(fake.signed_out_times(), 1);
    // Nothing of the one who was here stays on the screen.
    ui.by_text("prod").expect_count(0);
}
