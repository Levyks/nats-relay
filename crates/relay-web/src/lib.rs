//! Relay in a browser: the screens of `relay-ui`, asking the server over HTTP and
//! one WebSocket. Built by `cargo xtask web`; on other targets it is empty.

#![cfg(target_arch = "wasm32")]

mod socket;
mod transport;

use relay_ui::{Client, Relay, Route, root, theme};
use sagui::prelude::*;
use transport::Web;
use wasm_bindgen::prelude::*;

/// Makes the program smaller; memory comes from the system as before.
#[global_allocator]
static ALLOCATOR: sagui::Allocator = sagui::Allocator::system();

#[wasm_bindgen(start)]
pub fn start() {
    let web = Web::default();
    let signed_out = web.signed_out.clone();
    let relay = Relay::new(Client::new(web));
    // A session that ends while the console is open brings the sign-in page.
    signed_out.set(move || relay.me_changed.update(|n| *n += 1));
    App::new()
        .title("Relay")
        .app_id("dev.levyks.relay")
        .mount_id("sagui-root")
        .theme((theme(false), theme(true)))
        .localization_signal(relay.locale)
        .theme_mode(relay.theme)
        .routes(relay.router, |path| Route::NotFound(path.into()))
        .run(move || root(relay));
}
