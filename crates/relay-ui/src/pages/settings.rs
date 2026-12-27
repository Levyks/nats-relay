//! What a person chooses for themselves: language, theme and password.

use crate::{Relay, languages, parts};
use relay_api::access::ChangePassword;
use sagui::prelude::*;

sagui_i18n::load! {
    en: "locales/settings/en.toml",
    pt_br: "locales/settings/pt-BR.toml",
}

pub(crate) fn screen(relay: Relay) -> impl View {
    let t = translations();
    let version = move || {
        let version = relay.me.with(|me| me.as_ref().map(|me| me.version.clone()));
        translations().version(version.unwrap_or_default()).get()
    };
    let mut cards = vec![appearance(relay).boxed()];
    if relay.transport_signs_in() {
        cards.push(password(relay).boxed());
    }
    cards.push(section(move || t.about, text(version).muted()).boxed());
    let title = text(t.title).title();
    parts::page(
        col![title, vstack(cards).gap(16).stretch()]
            .gap(20)
            .stretch()
            .centered(640.0),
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
    let portuguese = Binding::new(
        move || {
            relay
                .locale
                .with(|l| l.formats().language_tag.starts_with("pt"))
        },
        move |portuguese: bool| {
            let [english, brazilian] = languages();
            relay
                .locale
                .set(if portuguese { brazilian } else { english });
        },
    );
    let themes = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark];
    section(
        move || t.appearance,
        col![
            field(
                t.language,
                segmented([false, true], portuguese).label(|portuguese| if *portuguese {
                    "Português"
                } else {
                    "English"
                }),
            ),
            field(
                t.theme,
                segmented(themes, relay.theme).format_label(|mode| {
                    let t = translations();
                    match mode {
                        ThemeMode::Light => t.light,
                        ThemeMode::Dark => t.dark,
                        _ => t.system,
                    }
                    .get()
                }),
            ),
            text(t.forgotten).caption().muted().wrap(),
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
