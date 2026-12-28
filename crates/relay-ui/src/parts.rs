//! Pieces that several screens use, so that they look alike: how a load waits and
//! fails, how something is asked before it is done, and how figures are written.

use crate::Relay;
use jiff::civil::DateTime;
use jiff::tz::{Offset, TimeZone};
use jiff::{Timestamp, Zoned};
use relay_api::Time;
use sagui::prelude::*;

sagui_i18n::load! {
    en: "locales/parts/en.toml",
    pt_br: "locales/parts/pt-BR.toml",
}

pub(crate) fn cancel_word() -> String {
    translations().cancel.get()
}

/// A page that scrolls, with room around it.
pub(crate) fn page(content: impl View + 'static) -> impl View {
    scroll_viewer(border(content).padding(Insets::uniform_xy(28.0, 24.0)))
}

/// A card with a head, `tools` at its end and `content` from edge to edge.
pub(crate) fn panel<T: View + 'static, C: View + 'static>(
    title: impl Fn() -> T + Clone + 'static,
    tools: impl Fn() -> C + Clone + 'static,
    content: impl View + 'static,
) -> impl View {
    let head = border(title_row(420.0, title, tools)).padding(Insets::uniform_xy(20.0, 14.0));
    card(col![head, hseparator().line_margin(0.0), inset(content)].stretch())
        .padding(Insets::uniform(0.0))
}

/// The corners of a table that ends a card, inside the line of the card.
pub(crate) const CARD_END: (f64, f64, f64, f64) = (0.0, 0.0, 11.0, 11.0);

/// A frameless table in a card, up to the line around it.
pub(crate) fn inset(table: impl View + 'static) -> impl View {
    border(table).padding(Insets::new(1.0, 0.0, 1.0, 1.0))
}

/// The page of a tab with room under the strip.
pub(crate) fn under_tabs(content: impl View + 'static) -> impl View {
    border(content).padding(Insets::new(0.0, 14.0, 0.0, 0.0))
}

/// `title` with `controls` at the end side of its row, or under it where the
/// place is narrower than `below`.
pub(crate) fn title_row<T: View + 'static, C: View + 'static>(
    below: f64,
    title: impl Fn() -> T + Clone + 'static,
    controls: impl Fn() -> C + Clone + 'static,
) -> impl View {
    responsive(move |size| {
        let narrow = memo(move || size.get().width < below);
        let (title, controls) = (title.clone(), controls.clone());
        dyn_view(
            move || narrow.get(),
            move |&narrow| {
                if narrow {
                    col![title(), controls()]
                        .gap(10)
                        .align(Alignment::Start)
                        .boxed()
                } else {
                    // In a row of their own to be centred beside a taller title.
                    let end = row![controls()].align(Alignment::Center);
                    dock![end.dock_right(), row![title()].align(Alignment::Center)]
                        .spacing(16)
                        .boxed()
                }
            },
        )
    })
}

/// The way back from the page of one thing to the list of all.
pub(crate) fn trail(
    relay: crate::Relay,
    all: impl sagui::widgets::label::IntoTextSource,
    route: crate::Route,
    name: impl Into<String>,
) -> impl View {
    breadcrumbs(vec![
        crumb(all).on_click(move || relay.router.go(route.clone())),
        crumb(name.into()),
    ])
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

/// How far the clock of the user is ahead of UTC at that moment. The system gives no
/// short name that fits, so a zone is called by its offset, `+01`.
fn offset(at: Timestamp) -> Offset {
    Offset::from_seconds(sagui::utc_offset(at.as_second())).unwrap_or(Offset::UTC)
}

/// The moment that a clock of the user shows this.
fn moment(written: DateTime) -> Option<Timestamp> {
    // The offset is that of the moment looked for, which is less than a day away.
    let near = Offset::UTC.to_timestamp(written).ok()?;
    let near = offset(near).to_timestamp(written).ok()?;
    offset(near).to_timestamp(written).ok()
}

/// Tells every time on this thread as this many hours ahead of UTC.
#[cfg(test)]
pub(crate) fn test_offset(hours: i32) {
    let _ = sagui::headless::TestApp::builder().utc_offset(hours * 3600);
}

fn zoned(time: Time) -> Zoned {
    let at = Timestamp::from_millisecond(time.0).unwrap_or_default();
    at.to_zoned(TimeZone::fixed(offset(at)))
}

/// `2026-12-27 10:27:03 -03`.
pub(crate) fn date_time(time: Time) -> String {
    zoned(time).strftime("%Y-%m-%d %H:%M:%S %Z").to_string()
}

/// The time of day to the millisecond, `10:27:03.123`.
pub(crate) fn clock_ms(time: Time) -> String {
    zoned(time).strftime("%H:%M:%S%.3f").to_string()
}

/// The hour, the minute and the second of the day.
pub(crate) fn time_of_day(time: Time) -> (u8, u8, u8) {
    let at = zoned(time);
    (at.hour() as u8, at.minute() as u8, at.second() as u8)
}

/// What the zone is called at `time`: `-03`, `UTC`.
pub(crate) fn zone_name(time: Time) -> String {
    zoned(time).strftime("%Z").to_string()
}

/// `2026-12-27 10:30`, or with seconds, as written in the zone of the user.
pub(crate) fn parse_time(text: &str) -> Option<Time> {
    let mut parts = text
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty());
    let mut next = || parts.next().and_then(|p| p.parse::<i64>().ok());
    let (year, month, day) = (next()?, next()?, next()?);
    let (hour, minute, second) = (
        next().unwrap_or(0),
        next().unwrap_or(0),
        next().unwrap_or(0),
    );
    if !(1970..=9999).contains(&year) {
        return None;
    }
    let written = DateTime::new(
        year.try_into().ok()?,
        month.try_into().ok()?,
        day.try_into().ok()?,
        hour.try_into().ok()?,
        minute.try_into().ok()?,
        second.try_into().ok()?,
        0,
    );
    Some(Time(moment(written.ok()?)?.as_millisecond()))
}

/// `content`, which stays where it is while an answer to another question is on its
/// way. It is dimmed only if that takes longer than one would notice.
pub(crate) fn steady<T: 'static>(data: Load<T>, content: impl View + 'static) -> impl View {
    let slow = signal(false);
    let later = debounce(std::time::Duration::from_millis(250), move || {
        slow.set_if_changed(data.is_loading());
    });
    Effect::new(move || {
        if data.is_loading() {
            later.call();
        } else {
            slow.set_if_changed(false);
        }
    });
    busy_indicator(slow, content)
}

/// `content` once there is a value. Before that it says that it is loading, or why
/// there is nothing; a later failure is told below what is on screen, which stays.
pub(crate) fn kept<T: Clone + PartialEq + 'static>(
    data: Load<T>,
    content: impl View + 'static,
) -> impl View {
    let t = translations();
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
            .padding(Insets::new(0.0, 12.0, 0.0, 0.0))
            .boxed(),
        },
    );
    either(
        ready,
        dock![
            show(move || data.error().is_some(), stale).dock_bottom(),
            content
        ],
        waiting,
    )
}

/// That a live view lost its way to the backend for a while.
pub(crate) fn interrupted(on: RwSignal<bool>) -> impl View {
    show(on, info_bar(translations().interrupted).warning())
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

/// A box to tick, with what it means under it, where it can wrap.
pub(crate) fn ticked(box_: impl View + 'static, hint: sagui_i18n::Text) -> impl View {
    col![box_, text(hint).caption().muted().wrap()]
        .gap(2)
        .stretch()
}

/// The words of a [`removal`].
pub(crate) struct Removal {
    pub button: sagui_i18n::Text,
    pub title: String,
    pub text: sagui_i18n::Text,
    pub confirm: sagui_i18n::Text,
    pub cancel: sagui_i18n::Text,
}

/// A button that deletes what a dialog is about, and asks there first.
pub(crate) fn removal(
    asking: RwSignal<bool>,
    words: Removal,
    busy: impl Fn() -> bool + 'static,
    delete: impl Fn() + 'static,
) -> impl View {
    either(
        move || asking.get(),
        col![
            text(words.title).bold().wrap(),
            text(words.text).wrap(),
            row![
                button(words.confirm).danger().busy(busy).on_click(delete),
                button(words.cancel).on_click(move || asking.set(false)),
            ]
            .gap(8),
        ]
        .gap(8)
        .stretch(),
        row![button(words.button).on_click(move || asking.set(true))],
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
                button(translations().cancel).on_click(move || open.set(false)),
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
