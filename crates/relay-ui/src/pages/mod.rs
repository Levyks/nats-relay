//! The pages, one file or folder for each group. Each has its own texts, in
//! `locales/<page>`.

pub(crate) mod calls;
mod cli;
pub(crate) mod clusters;
pub(crate) mod connections;
pub(crate) mod consumers;
mod diff;
pub(crate) mod events;
pub(crate) mod kv;
pub(crate) mod lab;
pub(crate) mod live;
pub(crate) mod messages;
pub(crate) mod overview;
pub(crate) mod profiles;
pub(crate) mod schemas;
pub(crate) mod servers;
pub(crate) mod settings;
pub(crate) mod sign_in;
pub(crate) mod streams;
pub(crate) mod subjects;
pub(crate) mod users;
mod when;

use sagui::prelude::*;

/// Holds the place of a page that is not written yet.
fn not_built(name: &'static str) -> impl View {
    empty_state(format!("The page \u{201c}{name}\u{201d} is not built yet."))
}
