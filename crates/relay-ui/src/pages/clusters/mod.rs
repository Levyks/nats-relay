//! All clusters, and the settings of one.

mod settings;

use crate::{Page, Relay, Route, parts};
use relay_api::clusters::{Cluster, ClusterList, Link};
use relay_api::{ClusterId, Level};
use sagui::prelude::*;
use sagui_icons as icons;
use std::time::Duration;

sagui_i18n::load! {
    en: "locales/clusters/en.toml",
    pt_br: "locales/clusters/pt-BR.toml",
}

pub(crate) use settings::settings;

fn can_add(relay: Relay) -> bool {
    relay
        .me
        .with(|me| me.as_ref().is_some_and(|me| me.can_add_clusters))
}

fn add_button(relay: Relay) -> impl View {
    button(translations().add)
        .icon(icons::PLUS)
        .primary()
        .on_click(move || relay.router.go(Route::ClusterSettings(None)))
}

pub(crate) fn list(relay: Relay) -> impl View {
    // Asked here too, so that a failure is said on this page.
    let load = load(move || {
        relay.clusters_changed.get();
        relay.call(ClusterList {})
    })
    .every(Duration::from_secs(5));
    let all = signal(None::<Vec<Cluster>>);
    Effect::new(move || {
        if let Some(clusters) = load.value() {
            all.set_if_changed(Some(clusters));
        }
    });
    let title = move || text(translations().title).title();
    let add = move || show(move || can_add(relay), add_button(relay));
    // The cards are built anew only when a cluster comes or goes.
    let shown = memo(move || {
        all.with(|all| {
            all.as_ref()
                .map(|all| all.iter().map(|c| c.id).collect::<Vec<_>>())
        })
    });
    let body = dyn_view(
        move || shown.get(),
        move |ids: &Option<Vec<ClusterId>>| match ids {
            None => show(
                move || load.error().is_none(),
                text(translations().loading).muted(),
            )
            .boxed(),
            Some(ids) if ids.is_empty() => empty(relay).boxed(),
            Some(ids) => {
                let cards: Vec<AnyView> = ids
                    .iter()
                    .map(|id| card_of(relay, all, *id).boxed())
                    .collect();
                uniform_grid(cards).min_column_width(320.0).gap(16).boxed()
            }
        },
    );
    let failed = show(
        move || load.error().is_some(),
        info_bar(move || load.error().unwrap_or_default()).danger(),
    );
    parts::page(
        col![parts::title_row(420.0, title, add), failed, body]
            .gap(16)
            .stretch(),
    )
}

fn empty(relay: Relay) -> impl View {
    let t = translations();
    either(
        move || can_add(relay),
        empty_state(t.empty_title)
            .description(t.empty_text)
            .action(add_button(relay)),
        empty_state(t.empty_title).description(t.empty_shared),
    )
}

fn level_name(level: Level) -> sagui_i18n::Text {
    let t = translations();
    match level {
        Level::View => t.level_view,
        Level::Publish => t.level_publish,
        Level::Manage => t.level_manage,
    }
}

fn state_of(link: &Link) -> AnyView {
    let t = translations();
    let (dot, said) = match link {
        Link::Idle => (status_dot(t.idle), t.idle.get()),
        Link::Connecting => (status_dot(t.connecting).pulse(true), t.connecting.get()),
        Link::Connected {
            server, version, ..
        } => {
            let said = t.connected(server.clone(), version.clone()).get();
            (status_dot(said.clone()).success(), said)
        }
        Link::Lost { error, .. } => {
            let said = t.lost(crate::words::shown(error)).get();
            (status_dot(said.clone()).danger(), said)
        }
    };
    row![dot, text(said).muted().wrap().flex(1)]
        .gap(8)
        .align(Alignment::Center)
        .boxed()
}

fn card_of(relay: Relay, all: RwSignal<Option<Vec<Cluster>>>, id: ClusterId) -> impl View {
    let t = translations();
    let cluster = memo(move || {
        all.with(|all| {
            all.as_ref()
                .and_then(|all| all.iter().find(|c| c.id == id).cloned())
        })
    });
    let get =
        move |read: fn(&Cluster) -> bool| move || cluster.with(|c| c.as_ref().is_some_and(read));
    let name = move || cluster.with(|c| c.as_ref().map_or_else(String::new, |c| c.name.clone()));
    // Only the badges there are: a hidden one would still take its gap.
    let badges = dyn_view(
        move || {
            cluster.with(|c| {
                // What a user may do is only of interest where there are users.
                let level = |c: &Cluster| relay.transport_signs_in().then_some(c.level);
                c.as_ref().map(|c| (c.production, c.read_only, level(c)))
            })
        },
        |shown: &Option<(bool, bool, Option<Level>)>| {
            let t = translations();
            let (production, read_only, level) = shown.unwrap_or_default();
            let mut badges = Vec::new();
            if production {
                badges.push(badge(t.production).warning().boxed());
            }
            if read_only {
                badges.push(badge(t.read_only).boxed());
            }
            if let Some(level) = level {
                badges.push(badge(level_name(level)).boxed());
            }
            wrap_panel(badges).gap(8).boxed()
        },
    );
    let state = dyn_view(
        move || cluster.with(|c| c.as_ref().map(|c| c.link.clone())),
        |link| match link {
            Some(link) => state_of(link),
            None => row![].boxed(),
        },
    );
    let actions = row![
        button(t.open).on_click(move || relay.open(id, Page::Overview)),
        show(
            get(|c| c.level == Level::Manage),
            button(t.settings)
                .quiet()
                .on_click(move || relay.router.go(Route::ClusterSettings(Some(id)))),
        ),
    ]
    .gap(8);
    card(
        col![text(name).heading().wrap(), badges, state, actions]
            .gap(10)
            .stretch(),
    )
}
