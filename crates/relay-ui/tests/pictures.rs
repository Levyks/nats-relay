//! Renders pages to PNG without a window, when `RELAY_PICTURES` names a folder:
//!
//! `RELAY_PICTURES=target/pictures cargo test -p relay-ui --test pictures -- --ignored`

mod common;

use common::{cluster, signed_in};
use relay_api::access::WhoAmI;
use relay_api::clusters::ClusterList;
use relay_api::{ApiError, ClusterId};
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
    let nobody = || {
        Fake::new()
            .signing_in()
            .on::<WhoAmI>(|_| Err(ApiError::SignedOut))
    };
    let somebody = || signed_in().on::<ClusterList>(|_| Ok(vec![cluster(1, "shop-eu")]));
    let inside = Route::Cluster(ClusterId(1), Page::Overview);
    let pages: [(&str, Fake, Route); 2] = [
        ("sign-in", nobody(), Route::Clusters),
        ("shell", somebody(), inside),
    ];
    for (name, fake, route) in pages {
        for dark in [false, true] {
            for (width, height) in [(1280, 800), (420, 800)] {
                let relay = fake.relay();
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
