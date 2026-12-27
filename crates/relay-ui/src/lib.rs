//! Relay's screens. They know the questions of `relay_api` and nothing of how the
//! answers come: a [`Transport`] brings them, from the same process on the desktop
//! and from the server in a browser.

mod client;
mod monitor_parts;
pub mod pages;
mod parts;
mod payload;
mod relay;
mod route;
mod shell;
#[cfg(feature = "testing")]
pub mod testing;
mod words;

pub use client::{Client, Reply, Sink, Transport};
pub use relay::Relay;
pub use route::{Page, Route, StreamTab};
pub use shell::{root, theme};
pub use words::Failed;

use sagui::localization::{Localization, packs};

/// The languages of the screens.
pub fn languages() -> [Localization; 2] {
    [english(), packs::brazilian_portuguese()]
}

/// English with a clock of 24 hours, which logs and charts are read by.
fn english() -> Localization {
    let english = packs::english();
    let mut formats = english.formats().clone();
    formats.hour12 = false;
    english.with_formats(formats)
}
