//! All servers of the cluster, and one of them.

use crate::monitor_parts as parts;
use crate::parts::{CARD_END, inset, page, title_row, trail};
use crate::{Page, Relay, Route};
use relay_api::ClusterId;
use relay_api::monitor::{Server, ServerList, ServerRaw};
use sagui::prelude::*;
use std::time::Duration;

sagui_i18n::load! {
    en: "locales/servers/en.toml",
    pt_br: "locales/servers/pt-BR.toml",
}

pub(crate) fn list(relay: Relay, cluster: ClusterId) -> impl View {
    let t = translations();
    let data = load(move || relay.call(ServerList { cluster })).every(Duration::from_secs(5));
    let servers = signal(Vec::<Server>::new());
    let missing = signal(Vec::new());
    Effect::new(move || {
        if let Some(answer) = data.value() {
            servers.set_if_changed(answer.value);
            missing.set_if_changed(answer.missing);
        }
    });
    let table = crate::pages::overview::servers_table(relay, cluster, servers, true);
    page(
        col![
            title_row(
                400.0,
                move || text(t.title).title(),
                move || button(t.refresh).on_click(move || data.refresh()),
            ),
            show(
                move || data.error().is_some(),
                info_bar(move || data.error().unwrap_or_default())
                    .title(t.failed)
                    .warning(),
            ),
            parts::partial(move || servers.with(Vec::len), move || missing.get()),
            show(move || data.is_loading(), skeleton_text(4),),
            show(
                move || !servers.with(Vec::is_empty),
                card(inset(table))
                    .padding(Insets::uniform(0.0))
                    .corner_radius(CARD_END.2),
            ),
        ]
        .gap(16)
        .stretch(),
    )
}

pub(crate) fn detail(relay: Relay, cluster: ClusterId, name: String) -> impl View {
    let t = translations();
    let data = load(move || relay.call(ServerList { cluster })).every(Duration::from_secs(5));
    let server = {
        let name = name.clone();
        memo(move || {
            data.value()
                .and_then(|a| a.value.into_iter().find(|s| s.name == name))
        })
    };
    let waiting = memo(move || data.value().is_none());
    let title = name.clone();
    let shown = dyn_view(
        move || {
            (
                server.get(),
                waiting.get(),
                data.error(),
                relay.locale.with(|l| l.formats().language_tag.clone()),
            )
        },
        move |(server, waiting, error, _)| match server {
            Some(server) => figures(relay, cluster, server).boxed(),
            None if error.is_some() => info_bar(error.clone().unwrap_or_default())
                .title(t.failed)
                .warning()
                .boxed(),
            None if *waiting => skeleton_text(6).boxed(),
            None => empty_state(t.not_found)
                .description(t.not_found_hint)
                .boxed(),
        },
    );
    let id = memo(move || server.get().map(|s| s.id));
    page(
        col![
            trail(
                relay,
                t.all,
                Route::Cluster(cluster, Page::Servers),
                name.clone(),
            ),
            text(title).title(),
            shown,
            // It names accounts and settings: for who manages the cluster.
            dyn_view(
                move || (id.get(), relay.may_configure(cluster)),
                move |(id, may)| match id {
                    Some(id) if *may => raw(relay, cluster, id.clone()).boxed(),
                    _ => col![].boxed(),
                },
            ),
        ]
        .gap(16)
        .stretch(),
    )
}

/// One figure of a server: its name and the value as text.
fn one(name: sagui_i18n::Text, value: impl Into<String>) -> AnyView {
    parts::fact(name, text(value.into()).bold().selectable(true)).boxed()
}

fn figures(relay: Relay, cluster: ClusterId, s: &Server) -> impl View + use<> {
    let t = translations();
    let count = |v: u64| parts::count(relay, v);
    let bytes = |v: u64| parts::bytes(relay, v as f64);
    let server = s.name.clone();
    let connections = link(
        t.connections(sagui_i18n::grouped(s.connections)),
        relay.router,
        Route::Cluster(cluster, Page::ServerConnections(server)),
    );
    let all = vec![
        one(t.address, s.address.clone()),
        one(t.version, s.version.clone()),
        one(t.cores, count(u64::from(s.cores))),
        one(
            t.cpu,
            match s.memory {
                0 => "—".into(),
                _ => format!("{}%", parts::number(relay, s.cpu, 1)),
            },
        ),
        one(
            t.memory,
            match s.memory {
                0 => "—".into(),
                used => bytes(used),
            },
        ),
        one(t.subscriptions, count(u64::from(s.subscriptions))),
        one(t.slow, count(s.slow_consumers)),
        one(t.uptime, parts::lasted(s.started)),
        one(t.in_msgs, count(s.in_msgs)),
        one(t.out_msgs, count(s.out_msgs)),
        one(t.in_bytes, bytes(s.in_bytes)),
        one(t.out_bytes, bytes(s.out_bytes)),
    ];
    let storage = match &s.jetstream {
        None => text(t.no_jetstream).muted().wrap().boxed(),
        Some(js) => col![
            gauge(relay, t.disk, js.store, js.max_store),
            gauge(relay, t.ram, js.memory, js.max_memory),
            parts::facts(vec![
                one(t.streams, count(u64::from(js.streams))),
                one(t.consumers, count(u64::from(js.consumers))),
            ]),
        ]
        .gap(12)
        .stretch()
        .boxed(),
    };
    col![
        card(
            col![
                wrap_panel((
                    text(t.overview).heading(),
                    show(s.meta_leader, badge(t.leader)),
                ))
                .gap(10),
                connections,
                parts::facts(all),
                text(t.counters).caption().muted().wrap(),
            ]
            .gap(14)
            .stretch(),
        ),
        card(col![text(t.storage).heading(), storage].gap(14).stretch()),
    ]
    .gap(16)
    .stretch()
}

fn gauge(relay: Relay, name: sagui_i18n::Text, used: u64, limit: u64) -> impl View + use<> {
    let t = translations();
    let of = if limit > 0 {
        t.of(
            parts::bytes(relay, used as f64),
            parts::bytes(relay, limit as f64),
        )
        .get()
    } else {
        t.unlimited(parts::bytes(relay, used as f64)).get()
    };
    let share = used as f64 / limit.max(1) as f64 * 100.0;
    col![
        wrap_panel((text(name).bold(), text(of).muted())).gap(8),
        show(
            limit > 0,
            progress_bar(share.min(100.0)).accessible_label(name)
        ),
    ]
    .gap(4)
    .stretch()
}

/// Asked for only when somebody wants to see it.
fn raw(relay: Relay, cluster: ClusterId, id: String) -> impl View {
    let t = translations();
    let wanted = signal(false);
    let answer = load(move || {
        let ask = wanted.get().then(|| {
            relay.call(ServerRaw {
                cluster,
                id: id.clone(),
            })
        });
        async move {
            match ask {
                Some(ask) => ask.await.map(Some),
                None => Ok(None),
            }
        }
    });
    let shown = dyn_view(
        move || (answer.value().flatten(), answer.error()),
        |(value, error)| match (value, error) {
            (Some(json), _) => code_box(json.clone())
                .language(sagui::widgets::syntax::JSON)
                .read_only(true)
                .accessible_label(translations().raw)
                .height(360.0)
                .boxed(),
            (None, Some(error)) => text(error.clone()).danger().wrap().boxed(),
            (None, None) => col![].boxed(),
        },
    );
    card(
        col![
            title_row(
                360.0,
                move || text(t.raw).heading(),
                move || button(t.load_raw).on_click(move || {
                    wanted.set(true);
                    answer.refresh();
                }),
            ),
            text(t.raw_hint).caption().muted().wrap(),
            shown,
        ]
        .gap(10)
        .stretch(),
    )
}
