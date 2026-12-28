//! Who is connected, page by page, and one connection.

use crate::monitor_parts as parts;
use crate::parts::{CARD_END, inset, page, steady, title_row, trail};
use crate::{Page, Relay, Route};
use relay_api::ClusterId;
use relay_api::monitor::{
    Connection, ConnectionGet, ConnectionList, ConnectionOrder, ServerList, Subscription,
};
use sagui::prelude::*;
use std::time::Duration;

sagui_i18n::load! {
    en: "locales/connections/en.toml",
    pt_br: "locales/connections/pt-BR.toml",
}

/// Rows of one page.
const ROWS: u32 = 100;

const ORDERS: [ConnectionOrder; 7] = [
    ConnectionOrder::Name,
    ConnectionOrder::Newest,
    ConnectionOrder::Subscriptions,
    ConnectionOrder::Pending,
    ConnectionOrder::InMsgs,
    ConnectionOrder::OutMsgs,
    ConnectionOrder::Rtt,
];

/// Whether a subject can be asked about: it has no wildcard.
fn literal(subject: &str) -> bool {
    subject
        .split('.')
        .all(|t| t != "*" && t != ">" && !t.is_empty())
}

fn round_trip(relay: Relay, rtt_us: Option<u64>) -> String {
    rtt_us.map_or_else(
        || "—".into(),
        |us| format!("{} ms", parts::number(relay, us as f64 / 1000.0, 2)),
    )
}

/// `server` narrows the list to the server of this name from the start.
pub(crate) fn list(relay: Relay, cluster: ClusterId, server: Option<String>) -> impl View {
    let t = translations();
    let typed = signal(String::new());
    let search = signal(String::new());
    let apply = debounce(Duration::from_millis(300), move || {
        search.set_if_changed(typed.get_untracked());
    });
    // Names, so that a link can choose one before the ids are known.
    let chosen = signal(Some(server.unwrap_or_default()));
    let closed = signal(false);
    let order = signal(Some(0usize));
    let offset = signal(0u64);
    let servers = load(move || relay.call(ServerList { cluster }));
    let names = memo(move || {
        let found = servers.value().map(|p| p.value);
        let mut names: Vec<String> = found.into_iter().flatten().map(|s| s.name).collect();
        names.insert(0, String::new());
        names
    });
    // Anything that changes the list starts it at its beginning.
    Effect::new(move || {
        search.with(|_| ());
        chosen.with(|_| ());
        closed.with(|_| ());
        order.with(|_| ());
        offset.set_if_changed(0);
    });
    let data = load(move || {
        let name = chosen.get().unwrap_or_default();
        let id = servers.value().and_then(|all| {
            let found = all.value.into_iter().find(|s| s.name == name);
            found.map(|s| s.id)
        });
        // Asking for one server waits until its id is known.
        let ready = name.is_empty() || id.is_some() || servers.error().is_some();
        let question = ConnectionList {
            cluster,
            search: search.get(),
            server: id,
            closed: closed.get(),
            order: ORDERS[order.get().unwrap_or_default()],
            offset: offset.get(),
            limit: ROWS,
        };
        let of_closed = question.closed;
        let answer = ready.then(|| relay.call(question));
        async move {
            match answer {
                Some(answer) => answer.await.map(|a| Some((of_closed, a))),
                None => Ok(None),
            }
        }
    })
    .every(Duration::from_secs(5));
    let rows = signal(Vec::<Connection>::new());
    let total = signal(0u64);
    let unseen = signal(0u64);
    let missing = signal(Vec::new());
    let answered = signal(false);
    // The columns change with the rows, not with the switch.
    let rows_closed = signal(false);
    Effect::new(move || {
        if let Some((of_closed, answer)) = data.value().flatten() {
            rows_closed.set_if_changed(of_closed);
            rows.set_if_changed(answer.value.rows);
            total.set_if_changed(answer.value.total);
            unseen.set_if_changed(answer.value.unseen);
            missing.set_if_changed(answer.missing);
            answered.set_if_changed(true);
        }
    });
    let order_name = move |i: &usize| {
        use ConnectionOrder::*;
        match ORDERS[*i] {
            Name => t.name,
            Newest => t.newest,
            Subscriptions => t.subscriptions,
            Pending => t.pending,
            InMsgs => t.in_msgs,
            OutMsgs => t.out_msgs,
            Rtt => t.rtt,
        }
        .get()
        .to_string()
    };
    let filters = wrap_panel((
        text_box(typed)
            .label(t.search)
            .placeholder(t.search_hint)
            .clearable(true)
            .on_change(move |_| apply.call())
            .width(280.0),
        select(names, |name: &String| name.clone())
            .format_label(move |name| {
                if name.is_empty() {
                    t.all_servers.get().to_string()
                } else {
                    name.clone()
                }
            })
            .field_label(t.server)
            .selected(chosen)
            .width(200.0),
        segmented([false, true], closed)
            .format_label(move |closed| if *closed { t.closed } else { t.open }.get().to_string())
            .accessible_label(t.state),
        select([0usize, 1, 2, 3, 4, 5, 6], |i| *i)
            .format_label(order_name)
            .field_label(t.order)
            .selected(order)
            .width(200.0),
    ))
    .gap(12)
    .align_controls();

    let range = move || {
        let from = offset.get();
        let shown = rows.with(Vec::len) as u64;
        t.range(
            parts::count(relay, if shown == 0 { 0 } else { from + 1 }),
            parts::count(relay, from + shown),
            parts::count(relay, total.get()),
        )
        .get()
    };
    let pager = wrap_panel((
        button(t.previous)
            .enabled(move || offset.get() > 0)
            .on_click(move || offset.update(|o| *o = o.saturating_sub(u64::from(ROWS)))),
        button(t.next)
            .enabled(move || {
                let shown = rows.with(Vec::len) as u64;
                shown > 0 && offset.get() + shown < total.get()
            })
            .on_click(move || offset.update(|o| *o += u64::from(ROWS))),
        text(range).muted(),
    ))
    .gap(12)
    .align_controls();
    page(
        col![
            title_row(
                400.0,
                move || text(t.title).title(),
                move || button(t.refresh).on_click(move || data.refresh()),
            ),
            parts::scope_note(relay, cluster),
            filters,
            parts::partial(move || names.with(|n| n.len() - 1), move || missing.get(),),
            show(
                move || unseen.get() > 0,
                info_bar(move || t.unseen(sagui_i18n::grouped(unseen.get())).get()).warning(),
            ),
            steady(
                data,
                card(inset(connection_table(
                    relay,
                    cluster,
                    rows,
                    rows_closed,
                    answered,
                )))
                .padding(Insets::uniform(0.0)),
            ),
            show(move || answered.get(), pager),
            show(
                move || data.error().is_some(),
                info_bar(move || data.error().unwrap_or_default())
                    .title(t.failed)
                    .warning(),
            ),
        ]
        .gap(16)
        .stretch(),
    )
}

fn connection_table(
    relay: Relay,
    cluster: ClusterId,
    rows: RwSignal<Vec<Connection>>,
    closed: RwSignal<bool>,
    answered: RwSignal<bool>,
) -> impl View {
    dyn_view(
        move || closed.get(),
        move |&closed| {
            let t = translations();
            let named = move |c: &Connection| {
                if c.name.is_empty() {
                    t.unnamed.get().to_string()
                } else {
                    c.name.clone()
                }
            };
            let mut columns = vec![
                Column::computed(t.name, named)
                    .id("name")
                    .min_width(130.0)
                    .flex(1.5),
                Column::text(t.server, |c: &Connection| &c.server_name)
                    .id("server")
                    .width(90.0)
                    .hide_below(520),
                Column::computed(t.address, |c: &Connection| format!("{}:{}", c.ip, c.port))
                    .id("address")
                    .width(150.0)
                    .hide_below(900),
                Column::text(t.user, |c: &Connection| &c.user)
                    .id("user")
                    .width(100.0)
                    .hide_below(1100),
            ];
            if closed {
                columns.push(
                    Column::computed(t.reason, |c: &Connection| {
                        c.closed.as_ref().map(|c| c.1.clone()).unwrap_or_default()
                    })
                    .id("reason")
                    .flex(1.0),
                );
            } else {
                columns.extend([
                    Column::number(t.subscriptions, |c: &Connection| c.subscription_count)
                        .id("subscriptions")
                        .width(120.0),
                    Column::computed(t.pending, move |c: &Connection| {
                        parts::bytes(relay, c.pending_bytes as f64)
                    })
                    .id("pending")
                    .width(130.0)
                    .hide_below(760),
                    Column::number(t.in_msgs, |c: &Connection| c.in_msgs as f64)
                        .id("in")
                        .width(150.0)
                        .hide_below(1000),
                    Column::number(t.out_msgs, |c: &Connection| c.out_msgs as f64)
                        .id("out")
                        .width(150.0)
                        .hide_below(1000),
                    Column::computed(t.rtt, move |c: &Connection| round_trip(relay, c.rtt_us))
                        .id("rtt")
                        .width(100.0)
                        .hide_below(760),
                ]);
            }
            table(rows, |c: &Connection| (c.server.clone(), c.cid))
                .columns(columns)
                .format_label(named)
                .row_lines()
                .max_rows(ROWS as usize)
                .frameless()
                .edge_padding(7.0)
                .corner_radii(CARD_END)
                .cell_padding(10.0)
                .empty(move || {
                    text(move || {
                        if answered.get() { t.none } else { t.loading }
                            .get()
                            .to_string()
                    })
                    .muted()
                })
                .on_activate(move |(server, cid)| {
                    relay.open(cluster, Page::Connection(server, cid));
                })
                .activate_on_click()
                .accessible_label(t.title)
        },
    )
}

pub(crate) fn detail(relay: Relay, cluster: ClusterId, server: String, cid: u64) -> impl View {
    let t = translations().one;
    let data = load(move || {
        relay.call(ConnectionGet {
            cluster,
            server: server.clone(),
            cid,
        })
    })
    .every(Duration::from_secs(5));
    let found = signal(None::<Connection>);
    let subscriptions = signal(Vec::<(usize, Subscription)>::new());
    Effect::new(move || {
        if let Some(c) = data.value() {
            let rows = c.subscriptions.iter().cloned().enumerate().collect();
            subscriptions.set_if_changed(rows);
            found.set_if_changed(Some(c));
        }
    });
    let facts = dyn_view(
        move || {
            (
                found.get(),
                relay.locale.with(|l| l.formats().language_tag.clone()),
            )
        },
        move |(found, _)| match found {
            Some(c) => figures(relay, cluster, c).boxed(),
            None => col![].boxed(),
        },
    );
    let title = move || {
        found.with(|c| match c {
            Some(c) if !c.name.is_empty() => c.name.clone(),
            _ => format!("{} {cid}", t.cid.get()),
        })
    };
    page(
        col![
            trail(
                relay,
                t.all,
                Route::Cluster(cluster, Page::Connections),
                cid.to_string(),
            ),
            text(title).title().wrap(),
            show(move || data.is_loading(), skeleton_text(5)),
            facts,
            show(
                move || found.with(Option::is_some),
                subscription_card(relay, cluster, found, subscriptions),
            ),
            show(
                move || data.error().is_some(),
                info_bar(move || data.error().unwrap_or_default())
                    .title(t.failed)
                    .warning(),
            ),
        ]
        .gap(16)
        .stretch(),
    )
}

fn figures(relay: Relay, cluster: ClusterId, c: &Connection) -> impl View + use<> {
    let t = translations().one;
    let all = translations();
    let one = |name: sagui_i18n::Text, value: String| {
        parts::fact(name, text(value).bold().selectable(true).wrap()).boxed()
    };
    let count = |v: u64| parts::count(relay, v);
    let bytes = |v: u64| parts::bytes(relay, v as f64);
    let server = parts::fact(
        all.server,
        link(
            c.server_name.clone(),
            relay.router,
            Route::Cluster(cluster, Page::Server(c.server_name.clone())),
        ),
    )
    .boxed();
    let tls = c.tls.clone();
    let identity = vec![
        server,
        one(t.cid, c.cid.to_string()),
        one(all.address, format!("{}:{}", c.ip, c.port)),
        one(t.account, c.account.clone()),
        one(t.user, c.user.clone()),
        one(t.library, format!("{} {}", c.lang, c.version)),
        one(t.tls, tls.unwrap_or_else(|| t.none_tls.get().to_string())),
        one(t.connected, parts::lasted(c.started)),
        one(t.idle, parts::lasted(c.last_activity)),
    ];
    let traffic = vec![
        one(all.in_msgs, count(c.in_msgs)),
        one(all.out_msgs, count(c.out_msgs)),
        one(t.in_bytes, bytes(c.in_bytes)),
        one(t.out_bytes, bytes(c.out_bytes)),
        one(all.pending, bytes(c.pending_bytes)),
        one(all.rtt, round_trip(relay, c.rtt_us)),
    ];
    let closed = match c.closed.clone() {
        Some((at, reason)) => info_bar(t.closed(parts::lasted(at), reason).get())
            .title(t.closed_title)
            .warning()
            .boxed(),
        None => col![].boxed(),
    };
    col![
        closed,
        card(
            col![text(t.identity).heading(), parts::facts(identity)]
                .gap(14)
                .stretch()
        ),
        card(
            col![text(t.traffic).heading(), parts::facts(traffic)]
                .gap(14)
                .stretch()
        ),
    ]
    .gap(16)
    .stretch()
}

fn subscription_card(
    relay: Relay,
    cluster: ClusterId,
    found: RwSignal<Option<Connection>>,
    rows: RwSignal<Vec<(usize, Subscription)>>,
) -> impl View {
    let t = translations().one;
    let columns = vec![
        Column::view(t.subject, move |row: Row<(usize, Subscription)>| {
            let subject = row.try_with(|s| s.1.subject.clone()).unwrap_or_default();
            if literal(&subject) {
                let route = Route::Cluster(cluster, Page::Subjects(Some(subject.clone())));
                link(subject, relay.router, route).boxed()
            } else {
                text(subject).boxed()
            }
        })
        .id("subject")
        .as_text(|s| s.1.subject.clone())
        .flex(1.0),
        Column::computed(t.queue, |s: &(usize, Subscription)| {
            s.1.queue.clone().unwrap_or_default()
        })
        .id("queue")
        .width(130.0)
        .hide_below(520),
        Column::number(t.delivered, |s: &(usize, Subscription)| {
            s.1.delivered as f64
        })
        .id("delivered")
        .width(110.0),
    ];
    let table = table(rows, |s: &(usize, Subscription)| s.0)
        .columns(columns)
        .format_label(|s| s.1.subject.clone())
        .row_lines()
        .max_rows(12)
        .frameless()
        .edge_padding(7.0)
        .corner_radii(CARD_END)
        .cell_padding(10.0)
        .empty(move || text(t.no_subscriptions).muted())
        .accessible_label(t.subscriptions);
    let cut = memo(move || {
        let count = found.with(|c| c.as_ref().map_or(0, |c| u64::from(c.subscription_count)));
        let shown = rows.with(Vec::len) as u64;
        (count > shown).then_some((shown, count))
    });
    let cut_line = move || {
        let (shown, count) = cut.get().unwrap_or_default();
        t.cut(parts::count(relay, shown), parts::count(relay, count))
            .get()
    };
    card(
        col![
            border(text(t.subscriptions).heading()).padding(Insets::uniform_xy(20.0, 14.0)),
            show(
                move || cut.get().is_some(),
                border(text(cut_line).muted().wrap()).padding(Insets::uniform_xy(20.0, 0.0)),
            ),
            hseparator().line_margin(0.0),
            inset(table),
        ]
        .stretch(),
    )
    .padding(Insets::uniform(0.0))
}
