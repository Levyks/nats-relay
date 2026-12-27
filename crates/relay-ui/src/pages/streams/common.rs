//! What the JetStream pages share: how figures are written, how a load waits and
//! fails, and how something is asked before it is done.

use super::translations;
use crate::{Relay, Reply};
use relay_api::{ApiError, Time};
use sagui::prelude::*;

/// A whole number with its thousands apart. Tracks the language.
pub(crate) fn count(relay: Relay, value: u64) -> String {
    relay
        .locale
        .with(|l| l.formats().integer(value.min(i64::MAX as u64) as i64))
}

pub(crate) fn bytes(relay: Relay, value: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut size = value as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit + 1 < units.len() {
        size /= 1024.0;
        unit += 1;
    }
    let decimals = usize::from(unit > 0 && size < 100.0);
    let size = relay.locale.with(|l| l.formats().number(size, decimals));
    format!("{size} {}", units[unit])
}

pub(crate) fn now() -> Time {
    let since = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .unwrap_or_default();
    Time(since.as_millis() as i64)
}

/// `2026-12-27 10:27:03 UTC`, without a time zone database.
pub(crate) fn utc(time: Time) -> String {
    let seconds = time.0.div_euclid(1000);
    let (days, of_day) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Days to a date, after Howard Hinnant's `civil_from_days`.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let of_era = z.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let day_of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60
    )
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

pub(crate) fn cancel_word() -> String {
    translations().common.cancel.get()
}

/// `None` where there is no such thing, which the page tells apart from a failure.
pub(crate) async fn maybe<T: 'static>(reply: Reply<T>) -> Result<Option<T>, ApiError> {
    match reply.await {
        Ok(value) => Ok(Some(value)),
        Err(ApiError::NotFound(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// `content` once there is a value. Before that it says that it is loading, or why
/// there is nothing; a later failure is told above what is on screen.
pub(crate) fn kept<T: Clone + PartialEq + 'static>(
    data: Load<T>,
    content: impl View + 'static,
) -> impl View {
    let t = translations().common;
    let ready = signal(false);
    Effect::new(move || {
        if data.value().is_some() {
            ready.set_if_changed(true);
        }
    });
    let waiting = dyn_view(
        move || data.error(),
        move |error: &Option<String>| match error {
            None => empty_state(t.loading).boxed(),
            Some(error) => empty_state(t.failed)
                .description(error.clone())
                .action(button(t.retry).on_click(move || data.retry()))
                .boxed(),
        },
    );
    let stale = dyn_view(
        move || data.error(),
        move |error: &Option<String>| match error {
            None => spacer().boxed(),
            Some(error) => border(
                info_bar(error.clone())
                    .title(t.stale)
                    .warning()
                    .action(button(t.retry).on_click(move || data.retry())),
            )
            .padding(Insets::new(0.0, 0.0, 0.0, 12.0))
            .boxed(),
        },
    );
    either(
        ready,
        dock![
            show(move || data.error().is_some(), stale).dock_top(),
            content
        ],
        waiting,
    )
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

/// The failure of an action, where it was asked for.
pub(crate) fn failure<A: 'static, T: 'static>(action: Action<A, T>) -> impl View {
    dyn_view(
        move || action.error(),
        |error: &Option<String>| match error {
            None => spacer().boxed(),
            Some(error) => info_bar(error.clone()).danger().boxed(),
        },
    )
}

/// Asks before doing: `body` says what goes, and `ready` whether it may be done.
pub(crate) fn confirm<B, T>(
    open: RwSignal<bool>,
    title: impl sagui::widgets::label::IntoTextSource,
    yes: impl sagui::widgets::label::IntoTextSource + Copy + 'static,
    body: impl Fn() -> B + 'static,
    ready: impl Fn() -> bool + Copy + 'static,
    action: impl Fn() -> Action<(), T> + 'static,
) -> impl View
where
    B: View + 'static,
    T: 'static,
{
    dialog(open, move || {
        let action = action();
        col![
            body(),
            failure(action),
            dialog_buttons((
                button(translations().common.cancel).on_click(move || open.set(false)),
                button(yes)
                    .danger()
                    .busy(move || action.busy())
                    .enabled(ready)
                    .on_click(move || action.run(())),
            )),
        ]
        .gap(12)
        .stretch()
    })
    .title(title)
}

/// A number that leads to what it counts.
pub(crate) fn counted(
    relay: Relay,
    value: impl Fn() -> u64 + 'static,
    go: impl FnMut() + 'static,
) -> impl View {
    button(move || count(relay, value())).link().on_click(go)
}
