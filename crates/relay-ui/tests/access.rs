//! The pages about who gets in: clusters, their settings, users and sign-in.

mod common;

use common::{cluster, open, signed_in};
use relay_api::access::*;
use relay_api::clusters::*;
use relay_api::{ApiError, ClusterId, Right, Rights, Time};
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
        ldap: false,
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
                ldap: true,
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
            dev.rights = Rights::READ;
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
            .on::<AccessList>(|_| Ok(given()))
            .on::<AccessNames>(|_| Ok(holders()))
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
    assert!(fake.asked::<AccessList>().is_empty());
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
                token: None,
                cluster: "prod".into(),
                action: "StreamPurge".into(),
                target: "ORDERS".into(),
                error: None,
            }])
        });
        let (relay, mut ui) = open(&fake, Route::Audit, width);
        ui.by_text("Purge stream").expect_count(1);
        ui.expect_no_overflow();
        ui.assert_accessible();
        relay.router.go(Route::Settings);
        ui.run_tasks();
        ui.by_text("Change password").expect_count(2);
        ui.by_text("Made by Levy Barbosa").expect_count(1);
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
            ldap: true,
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

fn given() -> Vec<Access> {
    vec![
        Access {
            holder: Holder::Group(GroupId(1)),
            name: "support".into(),
            rights: Rights::READ,
        },
        Access {
            holder: Holder::User(UserId(2)),
            name: "ann".into(),
            rights: Rights::of(&[Right::View, Right::Consumers, Right::Keys]),
        },
    ]
}

fn holders() -> Vec<(Holder, String)> {
    vec![
        (Holder::Group(GroupId(1)), "support".into()),
        (Holder::Group(GroupId(2)), "operators".into()),
        (Holder::User(UserId(2)), "ann".into()),
        (Holder::User(UserId(3)), "bo".into()),
    ]
}

#[test]
fn access_is_given_by_usual_choices_and_single_permissions() {
    for width in WIDTHS {
        let fake = web()
            .on::<ClusterConfigGet>(|_| Ok(stored()))
            .on::<AccessList>(|_| Ok(given()))
            .on::<AccessNames>(|_| Ok(holders()))
            .on::<AccessSet>(|_| Ok(()));
        let (_, mut ui) = open(&fake, Route::ClusterSettings(Some(ClusterId(1))), width);
        ui.by_text("Look, Write keys, Run consumers")
            .expect_count(1);
        ui.by_text("Custom").expect_count(1);
        ui.button("Change access of support").scroll_into_view();
        ui.button("Change access of support").click();
        ui.run_tasks();
        ui.expect_no_overflow();
        ui.assert_accessible();
        ui.checkbox("Look").expect_disabled();
        ui.checkbox("Run consumers").scroll_into_view();
        ui.checkbox("Run consumers").click();
        ui.button("Save").scroll_into_view();
        ui.button("Save").click();
        ui.run_tasks();
        let set = &fake.asked::<AccessSet>()[0];
        assert_eq!(set.holder, Holder::Group(GroupId(1)));
        let wanted = Rights::of(&[Right::View, Right::Read, Right::Consumers]);
        assert_eq!(set.rights, Some(wanted));
        ui.button("Remove access of ann").scroll_into_view();
        ui.button("Remove access of ann").click();
        ui.run_tasks();
        let set = &fake.asked::<AccessSet>()[1];
        assert_eq!((set.holder, set.rights), (Holder::User(UserId(2)), None));
    }
}

#[test]
fn owning_brings_every_permission_along() {
    let fake = web()
        .on::<ClusterConfigGet>(|_| Ok(stored()))
        .on::<AccessList>(|_| Ok(given()))
        .on::<AccessNames>(|_| Ok(holders()))
        .on::<AccessSet>(|_| Ok(()));
    let (_, mut ui) = open(&fake, Route::ClusterSettings(Some(ClusterId(1))), 1280);
    ui.button("Change access of ann").scroll_into_view();
    ui.button("Change access of ann").click();
    ui.run_tasks();
    ui.checkbox("Own the cluster").scroll_into_view();
    ui.checkbox("Own the cluster").click();
    ui.checkbox("Delete data").expect_disabled();
    // Without it again, any other can be taken away.
    ui.checkbox("Own the cluster").click();
    ui.checkbox("Delete data").scroll_into_view();
    ui.checkbox("Delete data").click();
    ui.button("Save").scroll_into_view();
    ui.button("Save").click();
    ui.run_tasks();
    let set = &fake.asked::<AccessSet>()[0];
    assert_eq!(set.rights, Some(Rights::MANAGE.without(Right::Delete)));
}

#[test]
fn groups_are_listed_and_edited() {
    for width in WIDTHS {
        let group = |id: i64, name: &str, members: &[i64]| Group {
            id: GroupId(id),
            name: name.into(),
            members: members.iter().copied().map(UserId).collect(),
        };
        let one = group(1, "support", &[2, 3]);
        let fake = web()
            .on::<GroupList>(move |_| Ok(vec![one.clone()]))
            .on::<UserList>(|_| {
                Ok(vec![
                    user(1, "admin", true),
                    user(2, "ann", false),
                    user(3, "bo", false),
                ])
            })
            .on::<GroupSave>(move |_| Ok(group(1, "support", &[])));
        let (_, mut ui) = open(&fake, Route::Groups, width);
        ui.by_text("support").expect_visible();
        if width > 600 {
            ui.by_text("ann, bo").expect_visible();
        }
        ui.expect_no_overflow();
        ui.assert_accessible();
        ui.button("Edit").click();
        ui.run_tasks();
        ui.input("Name").fill("helpers");
        ui.expect_no_overflow();
        ui.assert_accessible();
        ui.button("Save").click();
        ui.run_tasks();
        let saved = &fake.asked::<GroupSave>()[0];
        assert_eq!(saved.id, Some(GroupId(1)));
        assert_eq!(saved.name, "helpers");
        assert_eq!(saved.members, [UserId(2), UserId(3)]);
    }
}

#[test]
fn a_user_of_ldap_has_no_password_in_relay() {
    fn ann() -> User {
        User {
            ldap: true,
            ..user(2, "ann", false)
        }
    }
    for width in WIDTHS {
        let fake = web()
            .on::<WhoAmI>(|_| {
                Ok(Me {
                    user: Some(User {
                        ldap: true,
                        ..user(1, "root", true)
                    }),
                    can_add_clusters: true,
                    ldap: true,
                    version: "test".into(),
                })
            })
            .on::<UserList>(|_| Ok(vec![ann()]))
            .on::<UserSave>(|_| Ok(ann()));
        let (relay, mut ui) = open(&fake, Route::Settings, width);
        ui.by_text("Change password").expect_count(0);
        ui.expect_no_overflow();
        relay.router.go(Route::Users);
        ui.run_tasks();
        ui.button("Edit").click();
        ui.run_tasks();
        ui.by_text("At least 8 characters.").expect_count(0);
        ui.expect_no_overflow();
        ui.assert_accessible();
        ui.button("Save").click();
        ui.run_tasks();
        let saved = fake.asked::<UserSave>();
        assert_eq!((saved[0].ldap, &saved[0].password), (true, &None));
        // Without LDAP they need a password here.
        ui.advance_time(std::time::Duration::from_secs(20));
        ui.button("Edit").click();
        ui.run_tasks();
        ui.checkbox("Sign in with LDAP").click();
        ui.button("Save").click();
        ui.run_tasks();
        assert_eq!(fake.asked::<UserSave>().len(), 1);
        ui.input("Password").fill("long enough");
        ui.button("Save").click();
        ui.run_tasks();
        let saved = fake.asked::<UserSave>();
        assert!(!saved[1].ldap && saved[1].password.is_some());
    }
}

#[test]
fn without_an_ldap_directory_nothing_speaks_of_it() {
    let fake = signed_in()
        .signing_in()
        .on::<WhoAmI>(|_| {
            Ok(Me {
                user: Some(user(1, "admin", true)),
                can_add_clusters: true,
                ldap: false,
                version: "test".into(),
            })
        })
        .on::<UserList>(|_| Ok(vec![user(1, "admin", true)]));
    let (_, mut ui) = open(&fake, Route::Users, 1280);
    ui.button("Add user").click();
    ui.run_tasks();
    ui.input("Password").expect_visible();
    ui.by_text("Sign in with LDAP").expect_count(0);
}

#[test]
fn who_may_only_look_gets_no_pages_of_contents() {
    for (rights, count) in [(Rights::LOOK, 0), (Rights::READ, 1)] {
        let fake = web().on::<ClusterList>(move |_| {
            let mut limited = cluster(1, "prod");
            limited.rights = rights;
            Ok(vec![limited])
        });
        let route = Route::Cluster(ClusterId(1), relay_ui::Page::Schemas(None));
        let (_, mut ui) = open(&fake, route, 1280);
        ui.by_text("Streams").expect_count(1);
        for name in ["Live messages", "RPC inspector"] {
            ui.by_text(name).expect_count(count);
        }
    }
}
