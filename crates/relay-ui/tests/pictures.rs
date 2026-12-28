//! Renders pages to PNG without a window, when `RELAY_PICTURES` names a folder:
//!
//! `RELAY_PICTURES=target/pictures cargo test -p relay-ui --test pictures -- --ignored`

mod common;

use common::{cluster, signed_in};
use relay_api::access::*;
use relay_api::clusters::ClusterList;
use relay_api::{ClusterId, Rights, Time};
use relay_ui::testing::Fake;
use relay_ui::{Page, Route, root, theme};
use sagui::headless::TestApp;
use sagui::localization::packs;

#[test]
#[ignore = "writes pictures; see the top of the file"]
fn pictures() {
    let Ok(folder) = std::env::var("RELAY_PICTURES") else {
        return;
    };
    std::fs::create_dir_all(&folder).unwrap();
    let somebody = || signed_in().on::<ClusterList>(|_| Ok(vec![cluster(1, "shop-eu")]));
    let pages = [("shell", Route::Cluster(ClusterId(1), Page::Overview))];
    for (name, route) in pages {
        for dark in [false, true] {
            for (width, height) in [(1280, 800), (420, 800)] {
                let relay = somebody().relay();
                relay.router.replace(route.clone());
                let mut ui = TestApp::builder()
                    .size(width, height)
                    .theme(theme(dark))
                    .locale(packs::english())
                    .reduced_motion(true)
                    .pixels()
                    .mount(move || root(relay));
                for _ in 0..4 {
                    ui.run_tasks();
                }
                let mode = if dark { "dark" } else { "light" };
                ui.save_png(format!("{folder}/{name}-{mode}-{width}.png"))
                    .unwrap();
            }
        }
    }
}

/// The section of access tokens, the form of a new one and the dialog that shows it.
#[test]
#[ignore = "writes pictures; see the top of the file"]
fn token_pictures() {
    let Ok(folder) = std::env::var("RELAY_PICTURES") else {
        return;
    };
    std::fs::create_dir_all(&folder).unwrap();
    for dark in [false, true] {
        for (width, height) in [(1280, 800), (420, 800)] {
            let relay = web().relay();
            relay.router.replace(Route::Settings);
            let mut ui = TestApp::builder()
                .size(width, height)
                .theme(theme(dark))
                .locale(packs::english())
                .reduced_motion(true)
                .utc_offset(0)
                .pixels()
                .mount(move || root(relay));
            for _ in 0..4 {
                ui.run_tasks();
            }
            let mode = if dark { "dark" } else { "light" };
            let save = |ui: &mut TestApp, name: &str| {
                ui.save_png(format!("{folder}/{name}-{mode}-{width}.png"))
                    .unwrap();
            };
            // The button at the end of the card, which brings the list with it.
            ui.button("New token").scroll_into_view();
            ui.run_tasks();
            save(&mut ui, "tokens");
            ui.button("New token").click();
            ui.run_tasks();
            ui.input("Name").fill("script");
            ui.checkbox("shop-eu").click();
            ui.run_tasks();
            save(&mut ui, "tokens-form");
            ui.button("Create token").scroll_into_view();
            ui.run_tasks();
            save(&mut ui, "tokens-form-end");
            ui.button("Create token").click();
            ui.run_tasks();
            save(&mut ui, "tokens-made");
            ui.button("Done").scroll_into_view();
            ui.run_tasks();
            save(&mut ui, "tokens-made-end");
        }
    }
}

fn web() -> Fake {
    signed_in()
        .signing_in()
        .on::<WhoAmI>(|_| {
            Ok(Me {
                user: Some(User {
                    id: UserId(1),
                    name: "ann".into(),
                    admin: true,
                    can_add_clusters: true,
                    disabled: false,
                    ldap: false,
                    created: Time(0),
                }),
                can_add_clusters: true,
                ldap: false,
                version: "test".into(),
            })
        })
        .on::<ClusterList>(|_| Ok(vec![cluster(1, "shop-eu"), cluster(2, "sensors")]))
        .on::<TokenList>(|_| {
            let token = |id, name: &str, expires, used| Token {
                id: TokenId(id),
                user: "ann".into(),
                name: name.into(),
                created: Time(0),
                expires: Time(expires),
                used,
                access: vec![
                    ("sensors".into(), Rights::LOOK),
                    ("shop-eu".into(), Rights::WRITE),
                ],
            };
            Ok(vec![
                token(2, "nightly report", 4_000_000_000_000, None),
                token(
                    1,
                    "claude-laptop",
                    1_790_000_000_000,
                    Some(Time(1_789_000_000_000)),
                ),
            ])
        })
        .on::<TokenCreate>(|_| Ok("relay_Zm9yIHRoZSB0ZXN0cyBvbmx5LCBub3QgYSB0b2tlbg".into()))
}
