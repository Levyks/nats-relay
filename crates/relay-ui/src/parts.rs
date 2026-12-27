//! Pieces that several screens use, so that they look alike.

use sagui::prelude::*;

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
