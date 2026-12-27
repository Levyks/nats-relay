//! What the JetStream pages share: how figures are written, how a load waits and
//! fails, and how something is asked before it is done.

use super::translations;
pub(crate) use crate::parts::{bytes, cancel_word, confirm, date_time, failure, kept};
use crate::words::Failed;
use crate::{Relay, Reply};
use relay_api::{ApiError, Time};
use sagui::prelude::*;

/// A whole number with its thousands apart. Tracks the language.
pub(crate) fn count(relay: Relay, value: u64) -> String {
    relay
        .locale
        .with(|l| l.formats().integer(value.min(i64::MAX as u64) as i64))
}

pub(crate) fn now() -> Time {
    let since = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .unwrap_or_default();
    Time(since.as_millis() as i64)
}

/// A length of time in its largest whole unit or two.
pub(crate) fn span(ms: u64) -> String {
    let parts = [
        (86_400_000, "d"),
        (3_600_000, "h"),
        (60_000, "min"),
        (1000, "s"),
    ];
    let mut left = ms;
    let mut out = Vec::new();
    for (size, unit) in parts {
        if left >= size && out.len() < 2 {
            out.push(format!("{} {unit}", left / size));
            left %= size;
        }
    }
    if out.is_empty() {
        out.push(format!("{ms} ms"));
    }
    out.join(" ")
}

pub(crate) fn ago(time: Option<Time>) -> String {
    let t = translations().common;
    match time {
        None => t.never.get(),
        Some(time) => {
            let ms = (now().0 - time.0).max(0) as u64;
            t.ago(span(ms / 1000 * 1000)).get()
        }
    }
}

pub(crate) fn no_limit() -> String {
    translations().common.no_limit.get()
}

/// `None` where there is no such thing, which the page tells apart from a failure.
pub(crate) async fn maybe<T: 'static>(reply: Reply<T, Failed>) -> Result<Option<T>, Failed> {
    match reply.await {
        Ok(value) => Ok(Some(value)),
        Err(Failed(ApiError::NotFound(_))) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Something that was looked for and is not there, with the way back.
pub(crate) fn gone(
    title: impl sagui::widgets::label::IntoTextSource,
    back: impl sagui::widgets::label::IntoTextSource,
    then: impl FnMut() + 'static,
) -> impl View {
    empty_state(title)
        .description(translations().common.gone)
        .action(button(back).on_click(then))
}

/// A number that leads to what it counts.
pub(crate) fn counted(
    relay: Relay,
    value: impl Fn() -> u64 + 'static,
    go: impl FnMut() + 'static,
) -> impl View {
    button(move || count(relay, value())).link().on_click(go)
}
