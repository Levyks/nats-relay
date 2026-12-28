//! What is healthy, how much goes through and what needs a look.

use crate::monitor_parts as parts;
use crate::parts::{CARD_END, inset, page, title_row};
use crate::{Page, Relay, Route};
use relay_api::monitor::{Overview, OverviewGet, Problem, RateHistory, Sample, Server};
use relay_api::{ClusterId, Listen, LiveEvent};
use sagui::prelude::*;
use sagui_charts::{line_chart, sparkline};
use sagui_icons as icons;
use std::collections::HashSet;
use std::time::Duration;

sagui_i18n::load! {
    en: "locales/overview/en.toml",
    pt_br: "locales/overview/pt-BR.toml",
}

/// Minutes of each choice of the interval.
const INTERVALS: [u32; 5] = [5, 15, 60, 360, 1440];
/// How many points a chart draws at most.
const POINTS: u32 = 240;
/// How many points a card remembers.
const SPARKS: usize = 40;
/// How many problems are listed here.
const PROBLEMS: usize = 10;

/// Servers, connections, streams and consumers, as seen since the page opened.
type Trend = [RwSignal<Vec<f64>>; 4];

/// One of the rates of a sample.
type Rate = fn(&Sample) -> f64;

pub(crate) fn screen(relay: Relay, cluster: ClusterId) -> impl View {
    let t = translations();
    let live = signal(true);
    let minutes = signal(Some(15_u32));
    let data = load(move || relay.call(OverviewGet { cluster })).every(Duration::from_secs(5));
    let overview = signal(None::<Overview>);
    let missing = signal(Vec::new());
    let servers = signal(Vec::<Server>::new());
    let trend: Trend = std::array::from_fn(|_| signal(Vec::new()));
    Effect::new(move || {
        let Some(answer) = data.value() else {
            return;
        };
        let value = &answer.value;
        let now = [
            value.servers.len() as f64,
            f64::from(value.connections),
            f64::from(value.streams.unwrap_or(0)),
            f64::from(value.consumers.unwrap_or(0)),
        ];
        for (signal, value) in trend.into_iter().zip(now) {
            signal.update(|all| {
                all.push(value);
                let extra = all.len().saturating_sub(SPARKS);
                all.drain(..extra);
            });
        }
        missing.set_if_changed(answer.missing.clone());
        servers.set_if_changed(value.servers.clone());
        overview.set_if_changed(Some(answer.value));
    });

    let controls = move || {
        row![
            either(
                move || live.get(),
                status_dot(t.live).success().pulse(true),
                status_dot(t.paused),
            ),
            checkbox(t.live, live),
            select(INTERVALS, |m| *m)
                .format_label(|m| match *m {
                    m if m < 60 => format!("{m} min"),
                    m => format!("{} h", m / 60),
                })
                .selected(minutes)
                .accessible_label(t.interval)
                .width(110.0),
        ]
        .gap(10)
        .align(Alignment::Center)
    };
    let body = col![
        title_row(520.0, move || text(t.title).title(), controls),
        show(
            move || data.error().is_some(),
            info_bar(move || data.error().unwrap_or_default())
                .title(t.failed)
                .danger()
                .action(button(t.retry).on_click(move || data.refresh())),
        ),
        parts::partial(move || servers.with(Vec::len), move || missing.get(),),
        cards(relay, cluster, overview, missing, trend),
        charts(relay, cluster, live, minutes),
        attention(relay, cluster, overview),
        server_table(relay, cluster, servers),
    ]
    .gap(20)
    .stretch();
    page(body)
}

fn cards(
    relay: Relay,
    cluster: ClusterId,
    overview: RwSignal<Option<Overview>>,
    missing: RwSignal<Vec<(String, String)>>,
    trend: Trend,
) -> impl View {
    let t = translations();
    let c = t.card;
    let read = move |get: fn(&Overview) -> Option<u64>| {
        move || {
            let value = overview.with(|o| o.as_ref().and_then(get));
            value.map_or_else(|| t.unknown.get().to_string(), |v| parts::count(relay, v))
        }
    };
    let spark = move |i: usize, name: sagui_i18n::Text| {
        sparkline(move || trend[i].get())
            .area()
            .accessible_label(name)
            .width(72.0)
            .height(32.0)
    };
    let go = move |page: Page| move || relay.open(cluster, page.clone());
    let servers = move || {
        overview.with(|o| {
            let answering = o.as_ref().map_or(0, |o| o.servers.len());
            let gone = missing.with(|m| m.iter().filter(|m| !m.0.is_empty()).count());
            match answering {
                0 => t.unknown.get().to_string(),
                _ => format!("{answering} / {}", answering + gone),
            }
        })
    };
    let server_line = move || {
        let gone = missing.with(|m| m.iter().filter(|m| !m.0.is_empty()).count());
        let none = overview.with(|o| o.as_ref().is_some_and(|o| o.servers.is_empty()));
        if none {
            c.no_source.get().to_string()
        } else if gone > 0 {
            c.missing(gone).get()
        } else {
            c.answering.get().to_string()
        }
    };
    // Without any server there is nothing to add up, which is not zero.
    let of_servers =
        |get: fn(&Overview) -> u64| move |o: &Overview| (!o.servers.is_empty()).then(|| get(o));
    let connections = move || {
        let get = of_servers(|o| u64::from(o.connections));
        let value = overview.with(|o| o.as_ref().and_then(get));
        value.map_or_else(|| t.unknown.get().to_string(), |v| parts::count(relay, v))
    };
    let subscriptions = move || {
        let get = of_servers(|o| u64::from(o.subscriptions));
        let value = overview.with(|o| o.as_ref().and_then(get));
        value.map_or_else(
            || c.no_source.get().to_string(),
            |v| c.subscriptions(sagui_i18n::grouped(v)).get(),
        )
    };
    let messages = move || {
        overview.with(|o| match o {
            Some(o) if o.streams.is_none() => c.no_jetstream.get().to_string(),
            Some(Overview {
                messages: Some(m), ..
            }) => c.messages(sagui_i18n::grouped(*m)).get(),
            _ => t.unknown.get().to_string(),
        })
    };
    let consumer_line = move || {
        let n = overview.with(|o| {
            o.as_ref().map_or(0, |o| {
                use relay_api::monitor::Subject::Consumer;
                // One consumer can have several problems.
                let about = o.problems.iter().filter_map(|p| match &p.about {
                    Consumer { stream, name } => Some((stream, name)),
                    _ => None,
                });
                about.collect::<HashSet<_>>().len()
            })
        });
        if n > 0 {
            c.need(n).get()
        } else {
            c.fine.get().to_string()
        }
    };
    // Two pairs, which stand side by side where both have room.
    uniform_grid((
        uniform_grid((
            metric_card(c.servers, servers)
                .icon(icons::SERVER)
                .line(server_line)
                .chart_beside(spark(0, c.since_open))
                .on_click(go(Page::Servers)),
            metric_card(c.connections, connections)
                .icon(icons::CABLE)
                .line(subscriptions)
                .chart_beside(spark(1, c.since_open))
                .on_click(go(Page::Connections)),
        ))
        .min_column_width(162.0)
        .gap(16),
        uniform_grid((
            metric_card(c.streams, read(|o| o.streams.map(u64::from)))
                .icon(icons::LAYERS)
                .line(messages)
                .chart_beside(spark(2, c.since_open))
                .on_click(go(Page::Streams)),
            metric_card(c.consumers, read(|o| o.consumers.map(u64::from)))
                .icon(icons::USERS)
                .line(consumer_line)
                .chart_beside(spark(3, c.since_open))
                .on_click(go(Page::Consumers)),
        ))
        .min_column_width(162.0)
        .gap(16),
    ))
    .min_column_width(440.0)
    .gap(16)
}

fn charts(
    relay: Relay,
    cluster: ClusterId,
    live: RwSignal<bool>,
    minutes: RwSignal<Option<u32>>,
) -> impl View {
    let t = translations();
    let span = memo(move || minutes.get().unwrap_or(15));
    let samples = signal(Vec::<Sample>::new());
    let history = load(move || {
        let minutes = span.get();
        relay.call(RateHistory {
            cluster,
            minutes,
            points: POINTS,
        })
    });
    Effect::new(move || {
        if let Some(history) = history.value() {
            samples.set(history);
        }
    });
    relay.listen(Listen::Rates { cluster }, 64, move |batch| {
        if !live.get_untracked() {
            return;
        }
        let new: Vec<Sample> = batch
            .into_iter()
            .filter_map(|event| match event {
                LiveEvent::Rates(sample) => Some(sample),
                _ => None,
            })
            .collect();
        if new.is_empty() {
            return;
        }
        let from = parts::now().0 - i64::from(span.get_untracked()) * 60_000;
        samples.update(|all| {
            all.extend(new);
            all.retain(|s| s.at.0 >= from);
            // Long intervals are thinned by the history; live samples are not many.
            let extra = all.len().saturating_sub(2_000);
            all.drain(..extra);
        });
    });
    let chart = move |title: sagui_i18n::Text, bytes: bool| {
        let times = move || samples.with(|s| s.iter().map(|s| s.at.0 as f64 / 1000.0).collect());
        let values =
            move |get: Rate| move || samples.with(|s| s.iter().map(get).collect::<Vec<f64>>());
        let written = move |v: f64| {
            let value = if bytes {
                parts::bytes(relay, v)
            } else {
                parts::number(relay, v.round(), 0)
            };
            parts::per_second(value)
        };
        let (inbound, outbound): (Rate, Rate) = if bytes {
            (|s| s.in_bytes, |s| s.out_bytes)
        } else {
            (|s| s.in_msgs, |s| s.out_msgs)
        };
        let c = t.chart;
        let now = move |get: Rate, label: sagui_i18n::Text| {
            move || {
                let value = samples.with(|s| s.last().map(get));
                let value = value.map_or_else(|| "—".to_owned(), written);
                format!("{}: {value}", label.get())
            }
        };
        card(
            col![
                text(title).heading(),
                wrap_panel((
                    text(now(inbound, c.inbound)).bold(),
                    text(now(outbound, c.outbound)).muted(),
                ))
                .gap(16),
                either(
                    move || samples.with(Vec::is_empty),
                    border(
                        text(move || history.error().unwrap_or_else(|| c.empty.get().to_string()))
                            .muted()
                            .wrap()
                    )
                    .min_height(180.0),
                    line_chart(times)
                        .series(c.inbound, values(inbound))
                        .series(c.outbound, values(outbound))
                        .area()
                        .legend()
                        .format_value(written)
                        .local_time()
                        .accessible_label(title)
                        .height(180.0),
                ),
            ]
            .gap(10)
            .stretch(),
        )
    };
    let charts = uniform_grid((chart(t.chart.messages, false), chart(t.chart.bytes, true)))
        .min_column_width(360.0)
        .gap(16);
    col![charts, text(t.chart.zone).caption().muted()]
        .gap(6)
        .stretch()
}

fn attention(relay: Relay, cluster: ClusterId, overview: RwSignal<Option<Overview>>) -> impl View {
    let t = translations().attention;
    let problems = memo(move || overview.with(|o| o.as_ref().map(|o| o.problems.clone())));
    let list = dyn_view(
        move || {
            (
                problems.get(),
                relay.locale.with(|l| l.formats().language_tag.clone()),
            )
        },
        move |(problems, _)| {
            let Some(problems) = problems else {
                return skeleton_text(2).boxed();
            };
            if problems.is_empty() {
                return text(t.none).muted().wrap().boxed();
            }
            let mut rows: Vec<AnyView> = problems
                .iter()
                .take(PROBLEMS)
                .map(|problem| problem_row(relay, cluster, problem).boxed())
                .collect();
            if problems.len() > PROBLEMS {
                let more = t.more(problems.len() - PROBLEMS);
                rows.push(text(more).muted().boxed());
            }
            vstack(rows).gap(14).stretch().boxed()
        },
    );
    card(
        col![
            title_row(
                320.0,
                move || text(t.title).heading(),
                move || link(
                    t.events,
                    relay.router,
                    Route::Cluster(cluster, Page::Events)
                ),
            ),
            list,
        ]
        .gap(14)
        .stretch(),
    )
}

fn problem_row(relay: Relay, cluster: ClusterId, problem: &Problem) -> impl View + use<> {
    let t = translations().attention;
    col![
        wrap_panel((
            parts::severity(problem.severity),
            parts::about_link(relay, cluster, &problem.about),
            text(t.since(parts::lasted(problem.since)))
                .caption()
                .muted(),
        ))
        .gap(10),
        text(parts::trouble(relay, problem)).wrap(),
    ]
    .gap(4)
    .stretch()
}

fn server_table(relay: Relay, cluster: ClusterId, servers: RwSignal<Vec<Server>>) -> impl View {
    let t = translations().servers;
    let table = servers_table(relay, cluster, servers, false);
    show(
        move || !servers.with(Vec::is_empty),
        card(
            col![
                border(title_row(
                    320.0,
                    move || text(t.title).heading(),
                    move || link(t.all, relay.router, Route::Cluster(cluster, Page::Servers)),
                ))
                .padding(Insets::uniform_xy(20.0, 14.0)),
                hseparator().line_margin(0.0),
                inset(table),
            ]
            .stretch(),
        )
        .padding(Insets::uniform(0.0)),
    )
}

/// The servers, here and on their own page, which has `all` the columns.
pub(crate) fn servers_table(
    relay: Relay,
    cluster: ClusterId,
    servers: RwSignal<Vec<Server>>,
    all: bool,
) -> impl View + use<> {
    let t = translations().servers;
    let mut columns = vec![
        Column::view(t.server, move |row: Row<Server>| {
            let leader = move || row.try_with(|s| s.meta_leader).unwrap_or(false);
            row![
                text(move || row.try_with(|s| s.name.clone()).unwrap_or_default()).bold(),
                show(leader, badge(t.leader)),
            ]
            .gap(8)
            .align(Alignment::Center)
        })
        .id("server")
        .as_text(|s| s.name.clone())
        .min_width(140.0)
        .flex(1.0),
        // A server that says nothing of its memory, as on Windows, says nothing
        // of its processor either: zero would be a lie.
        Column::computed(t.cpu, move |s: &Server| match s.memory {
            0 => "—".into(),
            _ => format!("{}%", parts::number(relay, s.cpu, 0)),
        })
        .id("cpu")
        .width(80.0),
        Column::computed(t.memory, move |s: &Server| match s.memory {
            0 => "—".into(),
            used => parts::bytes(relay, used as f64),
        })
        .id("memory")
        .width(100.0)
        .hide_below(560),
        Column::number(t.connections, |s: &Server| s.connections)
            .id("connections")
            .width(120.0),
        Column::computed(t.storage, move |s: &Server| {
            s.jetstream
                .as_ref()
                .map_or_else(|| "—".into(), |js| parts::bytes(relay, js.store as f64))
        })
        .id("storage")
        .width(170.0)
        .hide_below(760),
        Column::computed(t.uptime, |s: &Server| parts::lasted(s.started))
            .id("uptime")
            .width(110.0)
            .hide_below(760),
    ];
    if all {
        columns.push(
            Column::number(t.slow, |s: &Server| s.slow_consumers as f64)
                .id("slow")
                .width(130.0)
                .hide_below(900),
        );
        columns.push(
            Column::text(t.version, |s: &Server| &s.version)
                .id("version")
                .width(90.0)
                .hide_below(900),
        );
    }
    table(servers, |s: &Server| s.name.clone())
        .columns(columns)
        .format_label(|s| s.name.clone())
        .row_lines()
        .max_rows(if all { 20 } else { 5 })
        .frameless()
        .edge_padding(7.0)
        .corner_radii(CARD_END)
        .cell_padding(10.0)
        .on_activate(move |name| relay.open(cluster, Page::Server(name)))
        .activate_on_click()
        .accessible_label(t.title)
}
