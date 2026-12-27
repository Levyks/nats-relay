//! Pieces that several screens use, so that they look alike: how a load waits and
//! fails, how something is asked before it is done, and how figures are written.

use crate::Relay;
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
/// there is nothing; a later failure is told above what is on screen.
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
