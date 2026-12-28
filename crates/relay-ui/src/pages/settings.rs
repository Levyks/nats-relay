//! What a person chooses for themselves: language, theme and password.

use crate::pages::tokens;
use crate::{Relay, parts};
use relay_api::access::ChangePassword;
use sagui::prelude::*;

const AUTHOR: &str = "Levy Barbosa";
const REPOSITORY: &str = "https://github.com/Levyks/nats-relay";
const DOCUMENTATION: &str = "https://levyks.github.io/nats-relay/";

sagui_i18n::load! {
    en: "locales/settings/en.toml",
    pt_br: "locales/settings/pt-BR.toml",
}

pub(crate) fn screen(relay: Relay) -> impl View {
    let t = translations();
    let mut cards = vec![appearance(relay).boxed()];
    if relay.transport_signs_in() {
        // The password of a user of LDAP is not Relay's to change.
        let own = move || {
            relay.me.with(|me| {
                let user = me.as_ref().and_then(|me| me.user.as_ref());
                user.is_some_and(|user| !user.ldap)
            })
        };
        cards.push(show(own, password(relay)).boxed());
    }
    // Nobody signs in at the desktop, so there is nobody for a token to act for.
    let signed_in = relay
        .me
        .with_untracked(|me| me.as_ref().is_some_and(|me| me.user.is_some()));
    if signed_in {
        cards.push(tokens::section(relay).boxed());
    }
    cards.push(about(relay).boxed());
    let title = text(t.title).title();
    parts::page(
        col![title, vstack(cards).gap(16).stretch()]
            .gap(20)
            .stretch()
            .centered(640.0),
    )
}

fn about(relay: Relay) -> impl View {
    let t = translations();
    let version = move || {
        let version = relay.me.with(|me| me.as_ref().map(|me| me.version.clone()));
        translations().version(version.unwrap_or_default()).get()
    };
    let site = move |name: sagui_i18n::Text, url: &'static str| {
        button(name).link().on_click(move || {
            if let Err(error) = system::open_url(url) {
                relay.toasts.danger(error.to_string());
            }
        })
    };
    section(
        move || t.about,
        col![
            text(version).bold(),
            text(t.about_text).muted().wrap(),
            text(move || translations().made_by(AUTHOR).get()),
            wrap_panel((
                site(t.documentation, DOCUMENTATION),
                site(t.source, REPOSITORY)
            ))
            .gap(16),
            text(t.license).caption().muted().wrap(),
        ]
        .gap(8)
        .stretch(),
    )
}

fn section<T: View + 'static>(
    title: impl Fn() -> sagui_i18n::Text + 'static,
    content: T,
) -> impl View {
    card(col![text(title()).heading(), content].gap(14).stretch())
}

fn appearance(relay: Relay) -> impl View {
    let t = translations();
    let themes = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark];
    section(
        move || t.appearance,
        col![
            field(
                t.language,
                segmented([false, true], relay.portuguese()).label(|portuguese| if *portuguese {
                    "Português"
                } else {
                    "English"
                }),
            ),
            field(
                t.theme,
                segmented(themes, relay.chosen_theme()).format_label(|mode| {
                    let t = translations();
                    match mode {
                        ThemeMode::Light => t.light,
                        ThemeMode::Dark => t.dark,
                        _ => t.system,
                    }
                    .get()
                }),
            ),
        ]
        .gap(12)
        .stretch(),
    )
}

fn password(relay: Relay) -> impl View {
    let t = translations();
    let current = signal(String::new());
    let new = signal(String::new());
    let repeat = signal(String::new());
    let state = FormState::new();
    let change = task({
        move |(current, new): (String, String)| relay.call(ChangePassword { current, new })
    })
    .on_success({
        move |()| {
            current.set(String::new());
            new.set(String::new());
            repeat.set(String::new());
            relay.toasts.success(translations().changed.get());
        }
    });
    let form = form![
        password_input(current).label(t.current).validate(|v| {
            (!v.is_empty())
                .then_some(())
                .ok_or(translations().missing.get())
        }),
        password_input(new).label(t.new).validate(|v| {
            (v.chars().count() >= 8)
                .then_some(())
                .ok_or(translations().short.get())
        }),
        password_input(repeat).label(t.repeat).validate(move |v| {
            (*v == new.get_untracked())
                .then_some(())
                .ok_or(translations().differ.get())
        }),
        show(
            move || change.error().is_some(),
            info_bar(move || change.error().unwrap_or_default()).danger(),
        ),
        row![submit_button(t.save).busy(move || change.busy())],
    ]
    .state(state)
    .on_submit(move || change.run((current.get_untracked(), new.get_untracked())));
    section(move || t.password, form)
}
