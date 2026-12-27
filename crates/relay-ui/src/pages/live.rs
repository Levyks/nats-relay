//! Messages as they pass on the subjects one asks for.

use crate::Relay;
use crate::monitor_parts::now;
use crate::parts::{clock_ms, date_time, interrupted, zone_name};
use crate::payload::{payload_view, to_lab};
use crate::words::shown;
use relay_api::decode::DecodeBytes;
use relay_api::live::LiveMessage;
use relay_api::messages::{Payload, Reading};
use relay_api::{ApiError, ClusterId, Listen, LiveEvent};
use sagui::prelude::*;
use sagui_icons as icons;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

sagui_i18n::load! {
    en: "locales/live/en.toml",
    pt_br: "locales/live/pt-BR.toml",
}

/// Events that wait for a frame of the screen.
const ROOM: usize = 5_000;

#[derive(Clone, PartialEq)]
struct Arrived {
    /// Counts on across subscriptions, unlike the number of the backend.
    seq: u64,
    message: LiveMessage,
}

#[derive(Clone, PartialEq)]
enum State {
    Idle,
    Starting,
    Watching,
    Ended(Option<ApiError>),
}

#[derive(Clone, Copy)]
struct Feed {
    /// What is on screen, oldest first. Still while paused.
    shown: RwSignal<Vec<Arrived>>,
    /// Arrived while paused.
    held: RwSignal<Vec<Arrived>>,
    paused: RwSignal<bool>,
    limit: RwSignal<Option<usize>>,
    dropped: RwSignal<u64>,
    next: RwSignal<u64>,
}

/// Adds `more` and lets go of the oldest beyond `limit`. Answers how many went.
fn keep_last(list: &mut Vec<Arrived>, more: Vec<Arrived>, limit: usize) -> usize {
    list.extend(more);
    let over = list.len().saturating_sub(limit);
    list.drain(..over);
    over
}

impl Feed {
    fn new() -> Self {
        Self {
            shown: signal(Vec::new()),
            held: signal(Vec::new()),
            paused: signal(false),
            limit: signal(Some(5_000)),
            dropped: signal(0),
            next: signal(0),
        }
    }

    fn limit(self) -> usize {
        self.limit.get_untracked().unwrap_or(5_000)
    }

    fn push(self, messages: Vec<LiveMessage>) {
        if messages.is_empty() {
            return;
        }
        let mut seq = self.next.get_untracked();
        let arrived = messages
            .into_iter()
            .map(|message| {
                seq += 1;
                Arrived { seq, message }
            })
            .collect();
        self.next.set(seq);
        let limit = self.limit();
        if self.paused.get_untracked() {
            let mut over = 0;
            self.held
                .update(|held| over = keep_last(held, arrived, limit));
            // What a pause could not hold never reaches the list.
            if over > 0 {
                self.dropped.update(|n| *n += over as u64);
            }
        } else {
            self.shown.update(|shown| {
                keep_last(shown, arrived, limit);
            });
        }
    }

    fn set_paused(self, paused: bool) {
        self.paused.set(paused);
        if !paused {
            let mut held = Vec::new();
            self.held.update(|h| held = std::mem::take(h));
            let limit = self.limit();
            self.shown.update(|shown| {
                keep_last(shown, held, limit);
            });
        }
    }

    fn clear(self) {
        self.shown.set(Vec::new());
        self.held.set(Vec::new());
        self.dropped.set(0);
    }
}

/// The subjects in what was typed.
fn subjects_of(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|s| s.trim_matches(',').to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

pub(crate) fn screen(relay: Relay, cluster: ClusterId) -> impl View {
    let t = translations();
    let feed = Feed::new();
    let typed = signal(String::new());
    // The subjects that are watched, and a number that tells one start from the next.
    let running = signal(None::<(u32, Vec<String>)>);
    let starts = signal(0_u32);
    let state = signal(State::Idle);
    let lost = signal(false);
    let words = signal(String::new());
    let rate = signal(0_u64);
    let selected = signal(None::<u64>);
    let opened = signal(None::<Arrived>);
    let log = scroll_handle();

    let counted = Rc::new(Cell::new(0_u64));
    let each_second = counted.clone();
    interval(Duration::from_secs(1), move || {
        rate.set_if_changed(each_second.replace(0));
    });
    let listener = dyn_view(
        move || running.get(),
        move |wanted| {
            if let Some((_, subjects)) = wanted {
                let counted = counted.clone();
                let what = Listen::Messages {
                    cluster,
                    subjects: subjects.clone(),
                };
                relay.listen(what, ROOM, move |batch: Batch<LiveEvent>| {
                    if batch.dropped() > 0 {
                        feed.dropped.update(|n| *n += batch.dropped());
                        counted.set(counted.get() + batch.dropped());
                    }
                    let mut messages = Vec::new();
                    for event in batch {
                        match event {
                            LiveEvent::Started => state.set(State::Watching),
                            LiveEvent::Message(message) => messages.push(message),
                            LiveEvent::Dropped { count } => {
                                feed.dropped.update(|n| *n += count);
                                counted.set(counted.get() + count);
                            }
                            LiveEvent::Interrupted => lost.set(true),
                            LiveEvent::Ended { error } => {
                                state.set(State::Ended(error));
                                running.set(None);
                            }
                            _ => {}
                        }
                    }
                    counted.set(counted.get() + messages.len() as u64);
                    feed.push(messages);
                });
            }
            row![]
        },
    );

    Effect::new(move || {
        let Some(seq) = selected.get() else {
            return;
        };
        let found = feed
            .shown
            .with_untracked(|all| all.iter().find(|m| m.seq == seq).cloned());
        if let Some(found) = found {
            opened.set(Some(found));
        }
    });
    let close = move || {
        opened.set(None);
        selected.set(None);
    };

    let start = move || {
        let subjects = subjects_of(&typed.get_untracked());
        if !subjects.is_empty() {
            starts.update(|n| *n += 1);
            state.set(State::Starting);
            lost.set(false);
            running.set(Some((starts.get_untracked(), subjects)));
        }
    };
    let stop = move || {
        running.set(None);
        state.set(State::Idle);
    };
    let none_typed = memo(move || typed.with(|t| subjects_of(t).is_empty()));
    let status = text(move || {
        let t = translations();
        match state.get() {
            State::Idle => t.idle.get(),
            State::Starting => t.starting.get(),
            State::Watching => {
                let subjects = running.with(|r| r.as_ref().map(|r| r.1.join(" ")));
                t.watching(subjects.unwrap_or_default()).get()
            }
            State::Ended(None) => t.ended.get(),
            State::Ended(Some(error)) => t.stopped(shown(&error.to_string())).get(),
        }
    })
    .wrap();
    let count = memo(move || feed.shown.with(Vec::len));
    let held = memo(move || feed.held.with(Vec::len));
    let controls = col![
        text(t.title).title(),
        wrap_panel((
            text_input(typed)
                .placeholder(t.subjects_hint)
                .accessible_label(t.subjects)
                .on_submit(start)
                .width(300.0),
            either(
                move || running.with(Option::is_some),
                button(t.stop).icon(icons::SQUARE).on_click(stop),
                button(t.start)
                    .icon(icons::PLAY)
                    .primary()
                    .enabled(move || !none_typed.get())
                    .on_click(start),
            ),
            button(move || {
                if feed.paused.get() {
                    translations().resume.get()
                } else {
                    translations().pause.get()
                }
            })
            .on_click(move || feed.set_paused(!feed.paused.get_untracked())),
            button(t.clear).on_click(move || {
                lost.set(false);
                feed.clear();
                close();
            }),
            text_input(words)
                .icon(icons::SEARCH)
                .placeholder(t.filter)
                .accessible_label(t.filter)
                .width(220.0),
            select([1_000_usize, 5_000, 20_000], |n: &usize| *n)
                .format_label(|n| n.to_string())
                .accessible_label(t.limit)
                .selected(feed.limit)
                .width(120.0),
        ))
        .spacing(8.0),
        info_bar(t.counts_as_subscriber),
        interrupted(lost),
        status,
        wrap_panel((
            text(move || translations().rate(rate).get()).muted(),
            text(move || translations().kept(count).get()).muted(),
            show(
                move || feed.dropped.get() > 0,
                badge(translations().dropped(feed.dropped)).warning()
            ),
            show(feed.paused, badge(translations().held(held)).accent()),
        ))
        .spacing(16.0),
        listener,
    ]
    .gap(8)
    .stretch();

    let messages = table(feed.shown, |m: &Arrived| m.seq)
        .columns([
            Column::computed(t.time_in(zone_name(now())), |m: &Arrived| {
                clock_ms(m.message.at)
            })
            .width(120.0),
            Column::text(t.subject, |m: &Arrived| &m.message.subject)
                .trimming(TextTrimming::MiddleEllipsis)
                .flex(2.0),
            Column::number(t.size, |m: &Arrived| m.message.size as f64)
                .width(80.0)
                .hide_below(480),
            Column::text(t.body, |m: &Arrived| &m.message.preview).flex(3.0),
            Column::text(t.format, |m: &Arrived| &m.message.format)
                .width(90.0)
                .hide_below(720),
        ])
        .filter_text(words)
        .immutable_rows()
        .selected(selected)
        .follow_end(true)
        .scroll_handle(log)
        .empty(|| empty_state(translations().no_messages))
        .accessible_label(t.messages)
        .flex(1);
    let newer = show(
        move || log.unseen() > 0,
        button(translations().new(memo(move || log.unseen())))
            .icon(icons::ARROW_DOWN)
            .on_click(move || log.scroll_to_bottom()),
    );
    let split = master_detail(
        Binding::new(
            move || opened.with(Option::is_some),
            move |open: bool| {
                if !open {
                    close();
                }
            },
        ),
        dock![newer.dock_bottom(), messages].spacing(8),
        details_of(relay, cluster, opened, close),
    )
    .empty(empty_state(t.choose))
    .list_width(signal(640.0))
    .min_list(360.0)
    .min_detail(320.0)
    .label(t.resize);
    dock![controls.dock_top(), split]
        .spacing(12)
        .padding(Insets::uniform_xy(16.0, 16.0))
}

/// A body as it came, for when the backend cannot be asked to read it.
fn as_sent(message: &LiveMessage) -> Payload {
    let bytes = &message.body.0;
    let read = match std::str::from_utf8(bytes) {
        _ if bytes.is_empty() => Reading::Empty,
        Ok(text) if !text.contains('\0') => Reading::Text { text: text.into() },
        _ => Reading::Binary,
    };
    Payload {
        size: message.size,
        bytes: message.body.clone(),
        read,
        steps: Vec::new(),
    }
}

/// The body read by the rules of the cluster, as a stored message would be, with
/// the order of the JSON fields as it was sent.
fn body_of(relay: Relay, cluster: ClusterId, message: Rc<LiveMessage>) -> impl View {
    let asked = message.clone();
    let read = load(move || {
        relay.call(DecodeBytes {
            cluster,
            subject: asked.subject.clone(),
            headers: asked.headers.clone(),
            body: asked.body.clone(),
            type_name: None,
        })
    });
    dyn_view(
        move || (read.value(), read.error().is_some()),
        move |(value, failed)| {
            let payload = match value {
                Some(payload) => Payload {
                    size: message.size,
                    ..payload.clone()
                },
                None if *failed => as_sent(&message),
                None => return skeleton_text(3).boxed(),
            };
            let lab = to_lab(relay, cluster, &message.subject, &message.headers, &payload);
            col![row![lab], payload_view(payload)]
                .gap(10)
                .stretch()
                .boxed()
        },
    )
}

fn details_of(
    relay: Relay,
    cluster: ClusterId,
    opened: RwSignal<Option<Arrived>>,
    close: impl Fn() + Copy + 'static,
) -> impl View {
    dyn_view(
        move || opened.get(),
        move |found| {
            let t = translations();
            let Some(Arrived { message, .. }) = found.clone() else {
                return row![].boxed();
            };
            let mut list = details()
                .item(
                    detail(t.subject, message.subject.clone())
                        .monospace()
                        .copyable(),
                )
                .item(detail(t.time, date_time(message.at)))
                .item(detail(t.size, message.size.to_string()));
            if let Some(reply) = &message.reply {
                list = list.item(detail(t.reply, reply.clone()).monospace());
            }
            let headers = if message.headers.is_empty() {
                text(t.no_headers).muted().boxed()
            } else {
                let mut all = details();
                for (name, value) in &message.headers {
                    all = all.item(detail(name.clone(), value.clone()).monospace());
                }
                all.lines().boxed()
            };
            let shown = message.body.0.len();
            let cut = message.size > shown as u64;
            scroll_viewer(
                col![
                    dock![
                        icon_button(icons::X, t.close)
                            .quiet()
                            .on_click(close)
                            .dock_right(),
                        text(t.details).heading(),
                    ],
                    list.lines(),
                    text(t.headers).bold(),
                    headers,
                    text(t.body).bold(),
                    show(
                        cut,
                        info_bar(translations().cut(shown, message.size)).warning()
                    ),
                    body_of(relay, cluster, Rc::new(message.clone())),
                ]
                .gap(10)
                .stretch()
                .padding(Insets::uniform(12.0)),
            )
            .boxed()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arrived(seq: u64) -> Arrived {
        Arrived {
            seq,
            message: LiveMessage {
                nr: seq,
                at: relay_api::Time(0),
                subject: "a".into(),
                reply: None,
                headers: Vec::new(),
                size: 0,
                body: relay_api::Blob::default(),
                preview: String::new(),
                format: String::new(),
            },
        }
    }

    #[test]
    fn a_flood_stays_within_the_limit() {
        let mut list = Vec::new();
        let mut gone = 0;
        for batch in 0..100 {
            let more = (batch * 500..(batch + 1) * 500).map(arrived).collect();
            gone += keep_last(&mut list, more, 1_000);
        }
        assert_eq!((list.len(), gone), (1_000, 49_000));
        assert_eq!(list[0].seq, 49_000);
    }

    #[test]
    fn times_are_told_to_the_millisecond() {
        use relay_api::Time;
        crate::parts::test_zone("America/Sao_Paulo");
        assert_eq!(clock_ms(Time(1_798_373_071_250)), "09:04:31.250");
        assert_eq!(zone_name(Time(1_798_373_071_250)), "-03");
    }

    #[test]
    fn subjects_are_apart_by_spaces() {
        assert_eq!(
            subjects_of(" orders.>,  sensors.*.reading a,b "),
            ["orders.>", "sensors.*.reading", "a,b"]
        );
    }
}
