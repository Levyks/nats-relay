//! All consumers of a cluster, and the page of one.

use crate::pages::streams::{
    ago, cancel_word, confirm, count, date_time, failure, gone, kept, maybe, no_limit, now,
    replica_list, span,
};
use crate::parts::{CARD_END, page, panel, title_row, trail};
use crate::{Page, Relay, Route, StreamTab};
use relay_api::jetstream::*;
use relay_api::{ClusterId, Right, Time};
use sagui::prelude::detail as fact;
use sagui::prelude::*;
use sagui_icons as icons;
use std::time::Duration;

sagui_i18n::load! {
    en: "locales/consumers/en.toml",
    pt_br: "locales/consumers/pt-BR.toml",
}

/// Points of the backlog trend.
const TREND: usize = 120;

/// What is wrong. The order is that of gravity, which the list sorts by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Trouble {
    None,
    Redelivering,
    Paused,
    Unbound,
    AtLimit,
    NoLeader,
}

fn at_limit(c: &Consumer) -> bool {
    c.config.ack != AckPolicy::None
        && c.config
            .max_ack_pending
            .is_some_and(|max| max > 0 && c.ack_pending >= max as u64)
}

/// Every trouble of a consumer, the worst first.
fn troubles(c: &Consumer) -> Vec<Trouble> {
    let leaderless = !c.replicas.is_empty() && !c.replicas.iter().any(|r| r.leader);
    [
        (leaderless, Trouble::NoLeader),
        (at_limit(c), Trouble::AtLimit),
        (
            c.config.push_to.is_some() && !c.push_bound,
            Trouble::Unbound,
        ),
        (c.paused_until.is_some(), Trouble::Paused),
        (c.redelivered > 0, Trouble::Redelivering),
    ]
    .into_iter()
    .filter_map(|(yes, trouble)| yes.then_some(trouble))
    .collect()
}

fn worst(c: &Consumer) -> Trouble {
    troubles(c).first().copied().unwrap_or(Trouble::None)
}

fn status_name(trouble: Trouble) -> String {
    let t = translations().status;
    match trouble {
        Trouble::None => t.ok.get(),
        Trouble::Redelivering => t.redelivering.get(),
        Trouble::Paused => t.paused.get(),
        Trouble::Unbound => t.unbound.get(),
        Trouble::AtLimit => t.at_limit.get(),
        Trouble::NoLeader => t.no_leader.get(),
    }
}

fn status_badge(trouble: Trouble) -> impl View {
    let mark = badge(status_name(trouble));
    match trouble {
        Trouble::None => mark.success(),
        Trouble::NoLeader | Trouble::AtLimit => mark.danger(),
        _ => mark.warning(),
    }
}

fn ack_of_limit(relay: Relay, c: &Consumer) -> String {
    match c.config.max_ack_pending {
        Some(max) => translations()
            .list
            .of_limit(count(relay, c.ack_pending), count(relay, max.max(0) as u64))
            .get(),
        None => count(relay, c.ack_pending),
    }
}

fn key(c: &Consumer) -> (String, String) {
    (c.stream.clone(), c.config.name.clone())
}

/// The table of consumers, of one stream or of all.
fn consumer_table(
    relay: Relay,
    cluster: ClusterId,
    rows: RwSignal<Vec<Consumer>>,
    query: RwSignal<String>,
    of_all: bool,
) -> impl View {
    let t = translations().list;
    let number = move |title: _, id: &'static str, value: fn(&Consumer) -> u64| {
        Column::computed(title, move |c: &Consumer| count(relay, value(c)))
            .id(id)
            .sort_by(move |a: &Consumer, b: &Consumer| value(a).cmp(&value(b)))
            .align(Alignment::End)
            .width(110.0)
    };
    let mut columns = Vec::new();
    if of_all {
        columns.push(
            Column::text(t.stream, |c: &Consumer| &c.stream)
                .id("stream")
                .flex(1.0)
                .min_width(100.0),
        );
    }
    columns.extend([
        Column::text(t.name, |c: &Consumer| &c.config.name)
            .id("name")
            .flex(1.0)
            .min_width(110.0),
        Column::computed(t.r#type, |c: &Consumer| match c.config.push_to {
            Some(_) => translations().list.push.get(),
            None => translations().list.pull.get(),
        })
        .id("type")
        .width(80.0)
        .hide_below(860),
        number(t.pending, "pending", |c| c.pending),
        Column::computed(t.ack_pending, move |c: &Consumer| ack_of_limit(relay, c))
            .id("ack_pending")
            .sort_by(|a: &Consumer, b: &Consumer| a.ack_pending.cmp(&b.ack_pending))
            .align(Alignment::End)
            .width(140.0)
            .hide_below(620),
        number(t.redelivered, "redelivered", |c| c.redelivered).hide_below(760),
        number(t.waiting, "waiting", |c| c.waiting).hide_below(940),
        Column::view(t.status, |row: Row<Consumer>| {
            dyn_view(
                move || row.try_with(worst).unwrap_or(Trouble::None),
                |&trouble| status_badge(trouble).boxed(),
            )
        })
        .id("status")
        .sort_key(worst)
        .as_text(|c: &Consumer| status_name(worst(c)))
        .width(160.0),
    ]);
    let state = table_state();
    state.set_sort(vec![Sort::new("status").descending()]);
    table(rows, key)
        .columns(columns)
        .state(state)
        .format_label(|c| format!("{} {}", c.stream, c.config.name))
        .filter_text(query)
        .row_height(44.0)
        .row_lines()
        .max_rows(14)
        .frameless()
        .edge_padding(7.0)
        .corner_radii(CARD_END)
        .cell_padding(12.0)
        .empty(move || empty_state(t.empty).description(t.empty_text))
        .on_activate(move |(stream, name)| relay.open(cluster, Page::Consumer(stream, name)))
        .activate_on_click()
        .accessible_label(t.title)
}

/// Loads consumers, every few seconds, into rows that the table keeps.
fn listing(
    relay: Relay,
    cluster: ClusterId,
    stream: Option<String>,
) -> (Load<ConsumerPage>, RwSignal<Vec<Consumer>>, RwSignal<bool>) {
    let data = load(move || {
        relay.call(ConsumerList {
            cluster,
            stream: stream.clone(),
        })
    })
    .every(Duration::from_secs(5));
    let rows = signal(Vec::new());
    let more = signal(false);
    Effect::new(move || {
        if let Some(all) = data.value() {
            rows.set_if_changed(all.rows);
            more.set_if_changed(all.more);
        }
    });
    (data, rows, more)
}

/// That the list stops at a limit.
fn cut_list(relay: Relay, rows: RwSignal<Vec<Consumer>>, more: RwSignal<bool>) -> impl View {
    let t = translations().list;
    show(
        more,
        border(info_bar(move || t.cut(count(relay, rows.with(Vec::len) as u64)).get()).warning())
            .padding(Insets::uniform(12.0)),
    )
}

pub(crate) fn list(relay: Relay, cluster: ClusterId) -> impl View {
    let t = translations().list;
    let (data, rows, more) = listing(relay, cluster, None);
    let query = signal(String::new());
    let title = move || col![text(t.title).title(), text(t.subtitle).muted().wrap()].gap(4);
    let heading = move || {
        row![
            text(t.title).heading(),
            count_pill(memo(move || rows.with(Vec::len))),
        ]
        .gap(8)
        .align(Alignment::Center)
    };
    let filter = move || {
        text_input(query)
            .icon(icons::SEARCH)
            .placeholder(t.filter)
            .accessible_label(t.filter)
            .width(220.0)
    };
    let table = col![
        cut_list(relay, rows, more),
        consumer_table(relay, cluster, rows, query, true)
    ]
    .stretch();
    let content = col![title(), panel(heading, filter, table)]
        .gap(20)
        .stretch();
    page(kept(data, content))
}

/// The consumers tab of a stream.
pub(crate) fn of_stream(relay: Relay, cluster: ClusterId, stream: String) -> impl View {
    let t = translations().list;
    let (data, rows, more) = listing(relay, cluster, Some(stream.clone()));
    let creating = signal(false);
    let toasts = relay.toasts;
    let content = col![
        show(
            move || relay.may(cluster, Right::Consumers),
            row![
                button(t.create)
                    .icon(icons::PLUS)
                    .on_click(move || creating.set(true))
            ],
        ),
        cut_list(relay, rows, more),
        consumer_table(relay, cluster, rows, signal(String::new()), false),
    ]
    .gap(12)
    .stretch();
    stack![
        border(kept(data, content)).padding(Insets::new(0.0, 16.0, 0.0, 0.0)),
        editor(
            relay,
            cluster,
            stream,
            creating,
            t.create,
            || None,
            move || {
                toasts.success(translations().detail.saved.get());
                data.refresh();
            },
        ),
    ]
}

/// A thing to know about a consumer: what is so, and what may be behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Note {
    trouble: Trouble,
    fact: String,
    guess: Option<String>,
}

fn notes(relay: Relay, c: &Consumer) -> Vec<Note> {
    let t = translations().note;
    troubles(c)
        .into_iter()
        .map(|trouble| {
            let (fact, guess) = match trouble {
                Trouble::AtLimit => (
                    t.at_limit(count(relay, c.ack_pending)).get(),
                    Some(t.at_limit_guess.get()),
                ),
                Trouble::Unbound => (
                    t.unbound(c.config.push_to.clone().unwrap_or_default())
                        .get(),
                    Some(t.unbound_guess.get()),
                ),
                Trouble::Paused => (
                    t.paused(date_time(c.paused_until.unwrap_or_default()))
                        .get(),
                    None,
                ),
                Trouble::NoLeader => (t.no_leader.get(), None),
                Trouble::Redelivering => (
                    t.redelivering(count(relay, c.redelivered)).get(),
                    Some(t.redelivering_guess.get()),
                ),
                Trouble::None => (String::new(), None),
            };
            Note {
                trouble,
                fact,
                guess,
            }
        })
        .collect()
}

/// What the parts of the page of one consumer share.
#[derive(Clone, Copy)]
struct One {
    relay: Relay,
    cluster: ClusterId,
    /// Its stream and its name.
    ids: RwSignal<(String, String)>,
    consumer: RwSignal<Option<Consumer>>,
    data: Load<Option<Consumer>>,
    editing: RwSignal<bool>,
    pausing: RwSignal<bool>,
    deleting: RwSignal<bool>,
}

pub(crate) fn detail(relay: Relay, cluster: ClusterId, stream: String, name: String) -> impl View {
    let t = translations().detail;
    let ids = signal((stream.clone(), name));
    let data = load(move || {
        let (stream, consumer) = ids.get();
        maybe(relay.call(ConsumerGet {
            cluster,
            stream,
            consumer,
        }))
    })
    .every(Duration::from_secs(3));
    let one = One {
        relay,
        cluster,
        ids,
        consumer: signal(None),
        data,
        editing: signal(false),
        pausing: signal(false),
        deleting: signal(false),
    };
    let missing = signal(false);
    let built = signal(false);
    let trend = signal(Vec::<f64>::new());
    // One point for each answer, also when it says the same as the one before.
    Effect::new(move || {
        if data.is_refreshing() {
            return;
        }
        let Some(found) = data.value() else {
            return;
        };
        missing.set_if_changed(found.is_none());
        if let Some(found) = found {
            trend.update(|trend| {
                trend.push(found.pending as f64);
                let extra = trend.len().saturating_sub(TREND);
                trend.drain(..extra);
            });
            one.consumer.set_if_changed(Some(found));
            built.set_if_changed(true);
        }
    });
    let body = dyn_view(
        move || built.get(),
        move |&built| {
            if built {
                whole(one, trend).boxed()
            } else {
                spacer().boxed()
            }
        },
    );
    let back = move || relay.open(cluster, Page::Consumers);
    let inside = either(missing, gone(t.gone, t.back, back), body);
    let toasts = relay.toasts;
    let edit = editor(
        relay,
        cluster,
        stream,
        one.editing,
        t.edit,
        move || {
            one.consumer
                .with_untracked(|c| c.as_ref().map(|c| c.config.clone()))
        },
        move || {
            toasts.success(translations().detail.saved.get());
            data.refresh();
        },
    );
    stack![page(kept(data, inside)), edit, pause(one), remove(one)]
}

fn whole(one: One, trend: RwSignal<Vec<f64>>) -> impl View {
    let One {
        relay,
        cluster,
        ids,
        consumer,
        data,
        editing,
        pausing,
        deleting,
    } = one;
    let t = translations().detail;
    let l = translations().list;
    let (stream, name) = ids.get_untracked();
    let read = move |f: fn(Relay, &Consumer) -> String| {
        move || consumer.with(|c| c.as_ref().map_or(String::new(), |c| f(relay, c)))
    };
    let paused =
        memo(move || consumer.with(|c| c.as_ref().is_some_and(|c| c.paused_until.is_some())));
    let resume = task(move |()| {
        let (stream, consumer) = ids.get_untracked();
        relay.call(ConsumerPause {
            cluster,
            stream,
            consumer,
            until: None,
        })
    })
    .on_success(move |()| {
        relay.toasts.success(translations().detail.resumed.get());
        data.refresh();
    });
    let title = {
        let name = name.clone();
        move || {
            let stream = stream.clone();
            col![
                text(name.clone()).title().wrap(),
                row![
                    text(t.stream).muted(),
                    button(stream.clone()).link().on_click(move || relay
                        .open(cluster, Page::Stream(stream.clone(), StreamTab::Overview))),
                ]
                .gap(6)
                .align(Alignment::Center),
            ]
            .gap(4)
        }
    };
    let controls = move || {
        show(
            move || relay.may(cluster, Right::Consumers),
            wrap_panel((
                button(t.edit)
                    .icon(icons::PENCIL)
                    .on_click(move || editing.set(true)),
                show(
                    move || !paused.get(),
                    button(t.pause).on_click(move || pausing.set(true)),
                ),
                show(
                    paused,
                    button(t.resume)
                        .busy(move || resume.busy())
                        .on_click(move || resume.run(())),
                ),
                button(t.delete)
                    .danger()
                    .on_click(move || deleting.set(true)),
            ))
            .gap(8),
        )
    };
    let troubles = dyn_view(
        move || consumer.with(|c| c.as_ref().map(|c| notes(relay, c)).unwrap_or_default()),
        |all: &Vec<Note>| {
            let bars: Vec<_> = all
                .iter()
                .map(|note| {
                    let mut said = note.fact.clone();
                    if let Some(guess) = &note.guess {
                        said = format!("{said} {}: {guess}", translations().note.guess.get());
                    }
                    let bar = info_bar(said).title(status_name(note.trouble));
                    match note.trouble {
                        Trouble::AtLimit | Trouble::NoLeader => bar.danger(),
                        _ => bar.warning(),
                    }
                })
                .collect();
            vstack(bars).gap(8).stretch().boxed()
        },
    );
    let figures = uniform_grid((
        metric_card(l.pending, read(|r, c| count(r, c.pending))),
        metric_card(l.ack_pending, read(ack_of_limit)),
        metric_card(l.redelivered, read(|r, c| count(r, c.redelivered))),
        metric_card(l.waiting, read(|r, c| count(r, c.waiting))),
    ))
    .min_column_width(200.0)
    .gap(12);
    let chart = col![
        text(t.backlog).caption().muted().wrap(),
        sagui_charts::sparkline(move || trend.get())
            .area()
            .accessible_label(t.backlog)
            .height(60.0),
    ]
    .gap(4)
    .stretch();
    let state = details()
        .item(fact(t.delivered, read(|r, c| count(r, c.delivered_seq))))
        .item(fact(t.ack_floor, read(|r, c| count(r, c.ack_floor_seq))))
        .item(fact(t.last_delivered, read(|_, c| ago(c.last_delivered))))
        .item(fact(t.last_ack, read(|_, c| ago(c.last_ack))))
        .item(fact(t.created, read(|_, c| date_time(c.created))))
        .lines();
    let settings = memo(move || consumer.with(|c| c.as_ref().map(|c| c.config.clone())));
    let config = dyn_view(
        move || settings.get(),
        move |config| match config {
            Some(config) => summary(relay, config).boxed(),
            None => spacer().boxed(),
        },
    );
    let replicas = dyn_view(
        move || consumer.with(|c| c.as_ref().map(|c| c.replicas.clone()).unwrap_or_default()),
        move |replicas| replica_list(relay, replicas),
    );
    // The raw text follows the configuration, not every refresh of the figures.
    let raw = load(move || {
        settings.with(|_| ());
        let (stream, consumer) = ids.get_untracked();
        relay.call(ConsumerRaw {
            cluster,
            stream,
            consumer,
        })
    });
    col![
        trail(relay, t.all, Route::Cluster(cluster, Page::Consumers), name,),
        title_row(640.0, title, controls),
        failure(resume),
        troubles,
        figures,
        text(t.waiting_hint).caption().muted().wrap(),
        chart,
        uniform_grid((
            state,
            col![text(t.configuration).heading(), config]
                .gap(8)
                .stretch(),
        ))
        .min_column_width(320.0)
        .gap(24),
        col![text(t.replicas).heading(), replicas].gap(8).stretch(),
        text(t.raw).heading().wrap(),
        code_box(move || raw.value().unwrap_or_default())
            .language(syntax::JSON)
            .rows(4, 24)
            .accessible_label(t.raw),
    ]
    .gap(16)
    .stretch()
}

fn summary(relay: Relay, c: &ConsumerConfig) -> impl View + use<> {
    let f = translations().form;
    let limit = |v: Option<i64>| v.map_or_else(no_limit, |v| count(relay, v.max(0) as u64));
    let filters = if c.filters.is_empty() {
        ">".to_owned()
    } else {
        c.filters.join(", ")
    };
    details()
        .item(fact(f.filters, filters))
        .item(fact(f.ack, ack_name(c.ack)))
        .item(fact(f.ack_wait, span(c.ack_wait_ms)))
        .item(fact(f.deliver, deliver_name(c.deliver)))
        .item(fact(f.max_ack, limit(c.max_ack_pending)))
        .item(fact(f.max_deliver, limit(c.max_deliver)))
        .item(fact(
            f.push_to,
            c.push_to.clone().unwrap_or_else(|| "–".to_owned()),
        ))
        .lines()
}

fn ack_name(ack: AckPolicy) -> String {
    let t = translations().form;
    match ack {
        AckPolicy::Explicit => t.ack_explicit.get(),
        AckPolicy::All => t.ack_all.get(),
        AckPolicy::None => t.ack_none.get(),
    }
}

/// Which way of starting, without its sequence or time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Deliver {
    All,
    Last,
    New,
    LastPerSubject,
    Sequence,
    Time,
}

fn deliver_kind(deliver: DeliverPolicy) -> Deliver {
    match deliver {
        DeliverPolicy::All => Deliver::All,
        DeliverPolicy::Last => Deliver::Last,
        DeliverPolicy::New => Deliver::New,
        DeliverPolicy::LastPerSubject => Deliver::LastPerSubject,
        DeliverPolicy::Sequence { .. } => Deliver::Sequence,
        DeliverPolicy::Time { .. } => Deliver::Time,
    }
}

fn deliver_word(deliver: Deliver) -> String {
    let t = translations().form;
    match deliver {
        Deliver::All => t.deliver_all.get(),
        Deliver::Last => t.deliver_last.get(),
        Deliver::New => t.deliver_new.get(),
        Deliver::LastPerSubject => t.deliver_last_per_subject.get(),
        Deliver::Sequence => t.deliver_sequence.get(),
        Deliver::Time => t.deliver_time.get(),
    }
}

fn deliver_name(deliver: DeliverPolicy) -> String {
    let word = deliver_word(deliver_kind(deliver));
    match deliver {
        DeliverPolicy::Sequence { seq } => format!("{word} {seq}"),
        DeliverPolicy::Time { at } => format!("{word} {}", date_time(at)),
        _ => word,
    }
}

/// The values of the form under edit.
#[derive(Clone, Copy)]
struct Fields {
    name: RwSignal<String>,
    description: RwSignal<String>,
    filters: RwSignal<String>,
    ack: RwSignal<AckPolicy>,
    ack_wait_s: RwSignal<u64>,
    deliver: RwSignal<Deliver>,
    sequence: RwSignal<u64>,
    max_ack: RwSignal<Option<i64>>,
    max_deliver: RwSignal<Option<i64>>,
    push_to: RwSignal<String>,
    queue: RwSignal<String>,
    inactive_s: RwSignal<Option<u64>>,
    replicas: RwSignal<u32>,
}

/// Seconds back to milliseconds, keeping what was there when nothing changed.
fn to_ms(seconds: u64, was: u64) -> u64 {
    if seconds == was / 1000 {
        was
    } else {
        seconds.saturating_mul(1000)
    }
}

impl Fields {
    fn new(c: &ConsumerConfig) -> Self {
        Self {
            name: signal(c.name.clone()),
            description: signal(c.description.clone()),
            filters: signal(c.filters.join("\n")),
            ack: signal(c.ack),
            ack_wait_s: signal(c.ack_wait_ms / 1000),
            deliver: signal(deliver_kind(c.deliver)),
            sequence: signal(1),
            max_ack: signal(c.max_ack_pending),
            max_deliver: signal(c.max_deliver),
            push_to: signal(c.push_to.clone().unwrap_or_default()),
            queue: signal(c.queue.clone().unwrap_or_default()),
            inactive_s: signal(c.inactive_after_ms.map(|ms| ms / 1000)),
            replicas: signal(c.replicas),
        }
    }

    /// The configuration of the form. Where to start is chosen only for a new one.
    fn read(self, old: &ConsumerConfig, create: bool) -> ConsumerConfig {
        let some = |text: String| {
            let text = text.trim().to_owned();
            (!text.is_empty()).then_some(text)
        };
        let deliver = match self.deliver.get_untracked() {
            _ if !create => old.deliver,
            Deliver::All => DeliverPolicy::All,
            Deliver::Last => DeliverPolicy::Last,
            Deliver::New => DeliverPolicy::New,
            Deliver::LastPerSubject => DeliverPolicy::LastPerSubject,
            Deliver::Sequence => DeliverPolicy::Sequence {
                seq: self.sequence.get_untracked(),
            },
            Deliver::Time => DeliverPolicy::Time { at: now() },
        };
        ConsumerConfig {
            name: self.name.get_untracked().trim().to_owned(),
            description: self.description.get_untracked().trim().to_owned(),
            filters: self
                .filters
                .get_untracked()
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            ack: self.ack.get_untracked(),
            ack_wait_ms: to_ms(self.ack_wait_s.get_untracked(), old.ack_wait_ms),
            deliver,
            max_ack_pending: self.max_ack.get_untracked().filter(|v| *v > 0),
            max_deliver: self.max_deliver.get_untracked().filter(|v| *v > 0),
            push_to: some(self.push_to.get_untracked()),
            queue: some(self.queue.get_untracked()),
            inactive_after_ms: self
                .inactive_s
                .get_untracked()
                .filter(|v| *v > 0)
                .map(|s| to_ms(s, old.inactive_after_ms.unwrap_or(0))),
            replicas: self.replicas.get_untracked(),
        }
    }

    /// What can only be chosen when a consumer is made.
    fn once(self) -> impl View {
        let t = translations().form;
        col![
            text(t.ack),
            wrap_panel((segmented(
                [AckPolicy::Explicit, AckPolicy::All, AckPolicy::None],
                self.ack
            )
            .format_label(|a| ack_name(*a))
            .accessible_label(t.ack),)),
            text(t.deliver),
            radio_group(
                [
                    Deliver::All,
                    Deliver::Last,
                    Deliver::New,
                    Deliver::LastPerSubject,
                    Deliver::Sequence,
                ],
                self.deliver
            )
            .format_label(|d| deliver_word(*d))
            .accessible_label(t.deliver),
            show(
                move || self.deliver.get() == Deliver::Sequence,
                number_input(self.sequence).label(t.sequence)
            ),
            text_input(self.push_to).label(t.push_to).hint(t.push_hint),
            text_input(self.queue).label(t.queue),
        ]
        .gap(8)
        .stretch()
    }

    fn view(self, create: bool) -> impl View {
        let t = translations().form;
        col![
            show(
                create,
                text_input(self.name)
                    .label(t.name)
                    .hint(t.name_hint)
                    .required()
            ),
            text_input(self.description).label(t.description),
            col![
                text(t.filters),
                multi_line_text_box(self.filters).accessible_label(t.filters),
                text(t.filters_hint).caption().muted().wrap(),
            ]
            .gap(4)
            .stretch(),
            show(create, self.once()),
            number_input(self.ack_wait_s).label(t.ack_wait),
            number_input(self.max_ack)
                .label(t.max_ack)
                .hint(t.limit_hint),
            number_input(self.max_deliver)
                .label(t.max_deliver)
                .hint(t.limit_hint),
            number_input(self.inactive_s)
                .label(t.inactive)
                .hint(t.inactive_hint),
            number_input(self.replicas)
                .label(t.replicas)
                .hint(t.replicas_hint)
                .range(0, 5),
        ]
        .gap(12)
        .stretch()
    }
}

/// The form in a dialog, for a new consumer or one that is there.
fn editor(
    relay: Relay,
    cluster: ClusterId,
    stream: String,
    open: RwSignal<bool>,
    title: impl sagui::widgets::label::IntoTextSource,
    current: impl Fn() -> Option<ConsumerConfig> + 'static,
    done: impl Fn() + Copy + 'static,
) -> impl View {
    let t = translations().form;
    dialog(open, move || {
        let existing = current();
        let create = existing.is_none();
        let old = existing.unwrap_or_default();
        let fields = Fields::new(&old);
        let old = signal(old);
        let stream = stream.clone();
        let save = task(move |config: ConsumerConfig| {
            let stream = stream.clone();
            if create {
                relay.call(ConsumerCreate {
                    cluster,
                    stream,
                    config,
                })
            } else {
                relay.call(ConsumerUpdate {
                    cluster,
                    stream,
                    config,
                })
            }
        })
        .on_success(move |()| {
            open.set(false);
            done();
        });
        col![
            scroll_viewer(fields.view(create)).height(400.0),
            failure(save),
            dialog_buttons((
                button(cancel_word()).on_click(move || open.set(false)),
                button(if create { t.create } else { t.save })
                    .primary()
                    .busy(move || save.busy())
                    .on_click(move || {
                        save.run(old.with_untracked(|old| fields.read(old, create)));
                    }),
            )),
        ]
        .gap(12)
        .stretch()
    })
    .title(title)
}

fn pause(one: One) -> impl View {
    let t = translations().pause;
    let minutes = signal(Some(60_u64));
    confirm(
        one.pausing,
        t.title,
        t.go,
        move || {
            col![
                text(t.text).wrap(),
                number_input(minutes).label(t.minutes).range(1, 525_600),
            ]
            .gap(12)
            .stretch()
        },
        move || minutes.get().is_some_and(|m| m > 0),
        move || {
            task(move |()| {
                let (stream, consumer) = one.ids.get_untracked();
                let ms = minutes.get_untracked().unwrap_or(0).min(525_600) as i64 * 60_000;
                one.relay.call(ConsumerPause {
                    cluster: one.cluster,
                    stream,
                    consumer,
                    until: Some(Time(now().0 + ms)),
                })
            })
            .on_success(move |()| {
                one.pausing.set(false);
                one.relay.toasts.success(translations().detail.paused.get());
                one.data.refresh();
            })
        },
    )
}

fn remove(one: One) -> impl View {
    let t = translations().delete;
    confirm(
        one.deleting,
        t.title,
        t.go,
        move || text(t.text(one.ids.get_untracked().1).get()).wrap(),
        || true,
        move || {
            task(move |()| {
                let (stream, consumer) = one.ids.get_untracked();
                one.relay.call(ConsumerDelete {
                    cluster: one.cluster,
                    stream,
                    consumer,
                })
            })
            .on_success(move |()| {
                one.deleting.set(false);
                one.relay
                    .toasts
                    .success(translations().detail.deleted.get());
                one.relay.open(one.cluster, Page::Consumers);
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn consumer() -> Consumer {
        Consumer {
            stream: "orders".into(),
            config: ConsumerConfig {
                name: "billing".into(),
                max_ack_pending: Some(10),
                ..ConsumerConfig::default()
            },
            created: Time(0),
            pending: 0,
            ack_pending: 0,
            redelivered: 0,
            waiting: 0,
            delivered_seq: 0,
            ack_floor_seq: 0,
            last_delivered: None,
            last_ack: None,
            push_bound: false,
            paused_until: None,
            replicas: Vec::new(),
        }
    }

    #[test]
    fn trouble_is_told_the_worst_first() {
        let mut c = consumer();
        assert_eq!(worst(&c), Trouble::None, "no waiting pulls is no trouble");
        c.redelivered = 2;
        c.ack_pending = 10;
        assert_eq!(troubles(&c), [Trouble::AtLimit, Trouble::Redelivering]);
        c.config.ack = AckPolicy::None;
        assert_eq!(worst(&c), Trouble::Redelivering);
        c.config.push_to = Some("deliver".into());
        assert_eq!(worst(&c), Trouble::Unbound);
    }
}
