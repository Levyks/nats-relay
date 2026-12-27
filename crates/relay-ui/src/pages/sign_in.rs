//! The sign-in page of the web console.

use crate::{Relay, parts};
use sagui::prelude::*;

sagui_i18n::load! {
    en: "locales/sign_in/en.toml",
    pt_br: "locales/sign_in/pt-BR.toml",
}

pub(crate) fn screen(relay: Relay) -> impl View {
    let t = translations();
    let name = signal(String::new());
    let password = signal(String::new());
    let enter = task(move |(name, password): (String, String)| {
        relay.client().transport().sign_in(name, password)
    })
    .on_success(move |()| relay.me_changed.update(|n| *n += 1));
    let why = move || enter.error().unwrap_or_default();
    let form = form![
        text_input(name).label(t.name).validate(move |v| {
            (!v.trim().is_empty())
                .then_some(())
                .ok_or(translations().missing_name.get())
        }),
        password_input(password)
            .label(t.password)
            .validate(move |v| {
                (!v.is_empty())
                    .then_some(())
                    .ok_or(translations().missing_password.get())
            }),
        show(move || enter.error().is_some(), info_bar(why).danger(),),
        submit_button(t.enter).busy(move || enter.busy()),
    ]
    .on_submit(move || enter.run((name.get_untracked(), password.get_untracked())));
    let inside = col![text(t.title).title().wrap(), form].gap(20).stretch();
    // In a column of its own, or the card fills the window.
    parts::page(
        col![card(inside).padding(Insets::uniform(24.0))]
            .stretch()
            .centered(400.0),
    )
}
