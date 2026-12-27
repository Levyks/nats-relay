//! Renders pages to PNG without a window, when `RELAY_PICTURES` names a folder:
//!
//! `RELAY_PICTURES=target/pictures cargo test -p relay-ui --test pictures -- --ignored`

mod common;

use common::{cluster, signed_in};
use relay_api::ClusterId;
use relay_api::clusters::ClusterList;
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
