//! What the tests of all screens start from.
#![allow(dead_code)]

use relay_api::access::{Me, WhoAmI};
use relay_api::clusters::{Cluster, ClusterList, Link};
use relay_api::{ClusterId, Rights};
use relay_ui::testing::Fake;
use relay_ui::{Relay, Route, root, theme};
use sagui::headless::TestApp;
use sagui::localization::packs;

pub fn cluster(id: i64, name: &str) -> Cluster {
    Cluster {
        id: ClusterId(id),
        name: name.into(),
        production: false,
        read_only: false,
        rights: Rights::ALL,
        link: Link::Connected {
            server: "n1".into(),
            version: "2.12.0".into(),
            rtt_us: Some(400),
        },
    }
}

/// The desktop, where the user may do everything, with one cluster of id 1.
pub fn signed_in() -> Fake {
    Fake::new()
        .on::<WhoAmI>(|_| {
            Ok(Me {
                user: None,
                can_add_clusters: true,
                ldap: false,
                version: "test".into(),
            })
        })
        .on::<ClusterList>(|_| Ok(vec![cluster(1, "prod")]))
}

/// The application on `route`, with everything answered.
pub fn open(fake: &Fake, route: Route, width: u32) -> (Relay, TestApp) {
    let relay = fake.relay();
    relay.router.replace(route);
    // Not that of the computer: the screens write numbers as this one says.
    let [english, _] = relay_ui::languages();
    relay.locale.set(english);
    let mut ui = TestApp::builder()
        .size(width, 800)
        .reduced_motion(true)
        .locale(packs::english())
        .theme(theme(false))
        .mount(move || root(relay));
    // One answer leads to the next question.
    for _ in 0..4 {
        ui.run_tasks();
    }
    (relay, ui)
}
