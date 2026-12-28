//! All streams of a cluster, and the page of one.

mod common;
mod forms;

pub(crate) use common::{
    ago, bytes, cancel_word, confirm, count, counted, date_time, failure, gone, kept, maybe,
    no_limit, now, span,
};

use crate::parts::{CARD_END, page, panel, title_row, trail, under_tabs};
use crate::{Page, Relay, Route, StreamTab};
use relay_api::jetstream::*;
use relay_api::{ClusterId, Right};
use sagui::prelude::detail as fact;
use sagui::prelude::*;
use sagui_icons as icons;
use std::time::Duration;

sagui_i18n::load! {
    en: "locales/streams/en.toml",
    pt_br: "locales/streams/pt-BR.toml",
}

pub(crate) fn list(relay: Relay, cluster: ClusterId) -> impl View {
    let t = translations().list;
    let data = load(move || relay.call(StreamList { cluster })).every(Duration::from_secs(5));
    let rows = signal(Vec::<Stream>::new());
    let more = signal(false);
    Effect::new(move || {
        if let Some(all) = data.value() {
            rows.set_if_changed(all.rows);
            more.set_if_changed(all.more);
        }
    });
    let query = signal(String::new());
    let backing = signal(false);
    let creating = signal(false);
    let shown =
        memo(move || rows.with(|all| all.iter().filter(|s| backing.get() || !s.backing).count()));
    let go = move |page: Page| relay.open(cluster, page);

    let number = move |value: fn(&Stream) -> u64, to: fn(String) -> Page| {
        move |row: Row<Stream>| {
            counted(
                relay,
                move || row.try_with(value).unwrap_or(0),
                move || {
                    if let Some(name) = row.try_with(|s| s.config.name.clone()) {
                        go(to(name));
                    }
                },
            )
        }
    };
    let columns = vec![
        Column::text(t.name, |s: &Stream| &s.config.name)
            .id("name")
            .flex(1.2)
            .min_width(130.0),
        Column::computed(t.subjects, |s: &Stream| s.config.subjects.join(", "))
            .id("subjects")
            .flex(1.0)
            .min_width(120.0)
            .hide_below(700),
        Column::view(
            t.messages,
            number(|s| s.messages, |n| Page::Messages(n, None)),
        )
        .id("messages")
        .sort_key(|s: &Stream| s.messages)
        .as_text(move |s: &Stream| count(relay, s.messages))
        .align(Alignment::End)
        .width(120.0),
        Column::computed(t.size, move |s: &Stream| bytes(relay, s.bytes))
            .id("size")
            .sort_by(|a: &Stream, b: &Stream| a.bytes.cmp(&b.bytes))
            .align(Alignment::End)
            .width(100.0)
            .hide_below(520),
        Column::view(
            t.consumers,
            number(
                |s| u64::from(s.consumers),
                |n| Page::Stream(n, StreamTab::Consumers),
            ),
        )
        .id("consumers")
        .sort_key(|s: &Stream| s.consumers)
        .as_text(move |s: &Stream| count(relay, u64::from(s.consumers)))
        .align(Alignment::End)
        .width(110.0)
        .hide_below(620),
        Column::number(t.replicas, |s: &Stream| f64::from(s.config.replicas))
            .id("replicas")
            .width(100.0)
            .hide_below(720),
        Column::computed(t.retention, |s: &Stream| {
            forms::retention_name(s.config.retention)
        })
        .id("retention")
        .width(120.0)
        .hide_below(800),
        Column::computed(t.storage, |s: &Stream| {
            forms::storage_name(s.config.storage)
        })
        .id("storage")
        .width(110.0)
        .hide_below(880),
    ];
    let table = table(rows, |s: &Stream| s.config.name.clone())
        .columns(columns)
        .format_label(|s| s.config.name.clone())
        .filter(move |s: &Stream| backing.get() || !s.backing)
        .filter_text(query)
        .configurable_columns()
        .row_height(44.0)
        .row_lines()
        .max_rows(14)
        .frameless()
        .edge_padding(7.0)
        .corner_radii(CARD_END)
        .cell_padding(12.0)
        .empty(move || {
            either(
                move || shown.get() == 0,
                empty_state(t.empty).description(t.empty_text),
                empty_state(t.no_match),
            )
        })
        .on_activate(move |name| go(Page::Stream(name, StreamTab::Overview)))
        .activate_on_click()
        .accessible_label(t.title);

    let title = move || col![text(t.title).title(), text(t.subtitle).muted().wrap(),].gap(4);
    let create = move || {
        show(
            move || relay.may(cluster, Right::Streams),
            button(t.create)
                .primary()
                .icon(icons::PLUS)
                .on_click(move || creating.set(true)),
        )
    };
    let heading = move || {
        row![text(t.title).heading(), count_pill(shown)]
            .gap(8)
            .align(Alignment::Center)
    };
    let tools = move || {
        wrap_panel((
            text_input(query)
                .icon(icons::SEARCH)
                .placeholder(t.filter)
                .accessible_label(t.filter)
                .width(200.0),
            toggle_switch(t.backing, backing),
        ))
        .gap(10)
    };
    let toasts = relay.toasts;
    let content = col![
        title_row(420.0, title, create),
        panel(
            heading,
            tools,
            col![
                show(
                    more,
                    border(
                        info_bar(move || t.cut(count(relay, rows.with(Vec::len) as u64)).get())
                            .warning()
                    )
                    .padding(Insets::uniform(12.0))
                ),
                table
            ]
            .stretch()
        ),
    ]
    .gap(20)
    .stretch();
    stack![
        page(kept(data, content)),
        forms::editor(
            relay,
            cluster,
            creating,
            t.create,
            || None,
            move |name| {
                toasts.success(translations().list.created.get());
                data.refresh();
                relay.open(cluster, Page::Stream(name, StreamTab::Overview));
            },
        ),
    ]
}

pub(crate) fn detail(
    relay: Relay,
    cluster: ClusterId,
    name: String,
    opened_on: StreamTab,
) -> impl View {
    let t = translations().detail;
    let tab = signal(opened_on as usize);
    let name = signal(name);
    relay.keep_address(cluster, move || {
        Page::Stream(name.get(), StreamTab::at(tab.get()))
    });
    let data = load(move || {
        let stream = name.get();
        maybe(relay.call(StreamGet { cluster, stream }))
    })
    .every(Duration::from_secs(3));
    // The last that was seen, so that the page stays while it asks again.
    let stream = signal(None::<Stream>);
    let missing = signal(false);
    Effect::new(move || {
        if let Some(found) = data.value() {
            missing.set_if_changed(found.is_none());
            if found.is_some() {
                stream.set_if_changed(found);
            }
        }
    });
    let editing = signal(false);
    let purging = signal(false);
    let deleting = signal(false);
    let back = move || relay.open(cluster, Page::Streams);
    let built = signal(false);
    Effect::new(move || {
        if stream.with(Option::is_some) {
            built.set_if_changed(true);
        }
    });
    let body = dyn_view(
        move || built.get(),
        move |&built| {
            if !built {
                return spacer().boxed();
            }
            one(
                relay,
                cluster,
                name.get_untracked(),
                stream,
                tab,
                [editing, purging, deleting],
            )
            .boxed()
        },
    );
    let toasts = relay.toasts;
    let inside = either(missing, gone(t.gone, t.back, back), body);
    stack![
        page(kept(data, inside)),
        forms::editor(
            relay,
            cluster,
            editing,
            t.edit,
            move || stream.with_untracked(|s| s.as_ref().map(|s| s.config.clone())),
            move |_| {
                toasts.success(translations().detail.saved.get());
                data.refresh();
            },
        ),
        purge(relay, cluster, name, purging, move || data.refresh()),
        remove(relay, cluster, name, stream, deleting),
    ]
}

/// The page of a stream that is there. What changes is read from `stream`.
fn one(
    relay: Relay,
    cluster: ClusterId,
    name: String,
    stream: RwSignal<Option<Stream>>,
    tab: RwSignal<usize>,
    // The dialogs: edit, purge and delete.
    [editing, purging, deleting]: [RwSignal<bool>; 3],
) -> impl View {
    let t = translations().detail;
    let subjects = memo(move || {
        stream.with(|s| {
            s.as_ref()
                .map_or(String::new(), |s| s.config.subjects.join(", "))
        })
    });
    let title = {
        let name = name.clone();
        move || {
            col![
                text(name.clone()).title().wrap(),
                text(move || subjects.get()).monospace().muted().wrap(),
            ]
            .gap(4)
        }
    };
    let messages_name = name.clone();
    let controls = move || {
        let name = messages_name.clone();
        wrap_panel((
            show(
                move || relay.may(cluster, Right::Read),
                button(t.messages)
                    .icon(icons::MESSAGES_SQUARE)
                    .on_click(move || relay.open(cluster, Page::Messages(name.clone(), None))),
            ),
            show(
                move || relay.may(cluster, Right::Delete),
                wrap_panel((
                    button(t.purge).on_click(move || purging.set(true)),
                    button(t.delete)
                        .danger()
                        .on_click(move || deleting.set(true)),
                ))
                .gap(8),
            ),
        ))
        .gap(8)
    };
    let consumers = crate::pages::consumers::of_stream(relay, cluster, name.clone());
    let pages = vec![
        tab_item(t.overview, overview(relay, stream)),
        tab_item(t.consumers, consumers),
        tab_item(
            t.configuration,
            configuration(relay, cluster, name.clone(), stream, editing, tab),
        ),
    ];
    col![
        trail(relay, t.all, Route::Cluster(cluster, Page::Streams), name),
        title_row(560.0, title, controls),
        tab_control(tab, pages),
    ]
    .gap(14)
    .stretch()
}

fn overview(relay: Relay, stream: RwSignal<Option<Stream>>) -> impl View {
    let t = translations().detail;
    let l = translations().list;
    let f = translations().form;
    let common = translations().common;
    // A figure of the stream as it is now.
    let read = move |f: fn(Relay, &Stream) -> String| {
        move || stream.with(|s| s.as_ref().map_or(String::new(), |s| f(relay, s)))
    };
    let limit = move |relay: Relay, value: Option<u64>| match value {
        Some(value) => count(relay, value),
        None => translations().common.no_limit.get(),
    };
    let state = details()
        .section(t.state)
        .item(fact(l.messages, read(|r, s| count(r, s.messages))))
        .item(fact(l.size, read(|r, s| bytes(r, s.bytes))))
        .item(fact(
            t.sequences,
            read(|r, s| format!("{} – {}", count(r, s.first_seq), count(r, s.last_seq))),
        ))
        .item(fact(
            t.first,
            read(|_, s| s.first_at.map_or_else(|| ago(None), date_time)),
        ))
        .item(fact(t.last, read(|_, s| ago(s.last_at))))
        .item(fact(t.deleted, read(|r, s| count(r, s.deleted))))
        .item(fact(
            t.subjects_seen,
            read(|r, s| s.subjects_seen.map_or_else(String::new, |n| count(r, n))),
        ))
        .item(fact(t.created, read(|_, s| date_time(s.created))))
        .lines();
    let limits = details()
        .section(t.limits)
        .item(fact(
            l.retention,
            read(|_, s| forms::retention_name(s.config.retention)),
        ))
        .item(fact(
            l.storage,
            read(|_, s| forms::storage_name(s.config.storage)),
        ))
        .item(fact(
            f.discard,
            read(|_, s| forms::discard_name(s.config.discard)),
        ))
        .item(fact(t.max_age, move || {
            stream.with(|s| {
                s.as_ref()
                    .and_then(|s| s.config.max_age_ms)
                    .map_or_else(|| common.no_limit.get(), span)
            })
        }))
        .item(fact(f.max_bytes, move || {
            limit(relay, stream.with(|s| s.as_ref()?.config.max_bytes))
        }))
        .item(fact(f.max_messages, move || {
            limit(relay, stream.with(|s| s.as_ref()?.config.max_messages))
        }))
        .item(fact(f.max_per_subject, move || {
            limit(
                relay,
                stream.with(|s| s.as_ref()?.config.max_messages_per_subject),
            )
        }))
        .lines();
    let origins = details()
        .section(t.subjects)
        .item(fact(t.subjects, read(|_, s| s.config.subjects.join(", "))).monospace())
        .item(fact(
            t.mirror,
            read(|_, s| {
                s.mirror
                    .clone()
                    .unwrap_or_else(|| translations().common.none.get())
            }),
        ))
        .item(fact(
            t.sources,
            read(|_, s| {
                if s.sources.is_empty() {
                    translations().common.none.get()
                } else {
                    s.sources.join(", ")
                }
            }),
        ))
        .lines();
    let replicas = dyn_view(
        move || stream.with(|s| s.as_ref().map(|s| s.replicas.clone()).unwrap_or_default()),
        move |replicas| replica_list(relay, replicas),
    );
    under_tabs(
        col![
            uniform_grid((state, limits))
                .min_column_width(320.0)
                .gap(24),
            origins,
            col![text(t.replicas).heading(), replicas].gap(8).stretch(),
        ]
        .gap(24)
        .stretch(),
    )
}

/// The copies of a stream or a consumer, one a line.
pub(crate) fn replica_list(relay: Relay, replicas: &[Replica]) -> AnyView {
    let t = translations().detail;
    if replicas.is_empty() {
        return text(t.no_replicas).muted().wrap().boxed();
    }
    let lines: Vec<_> = replicas
        .iter()
        .map(|r| {
            let state = if r.offline {
                badge(t.offline).danger()
            } else if r.current {
                badge(t.current).success()
            } else {
                badge(t.behind(count(relay, r.lag)).get()).warning()
            };
            let role = if r.leader { t.leader } else { t.follower };
            wrap_panel((text(r.server.clone()).bold(), text(role).muted(), state)).gap(12)
        })
        .collect();
    vstack(lines).gap(8).stretch().boxed()
}

fn configuration(
    relay: Relay,
    cluster: ClusterId,
    name: String,
    stream: RwSignal<Option<Stream>>,
    editing: RwSignal<bool>,
    tab: RwSignal<usize>,
) -> impl View {
    let t = translations().detail;
    let settings = memo(move || stream.with(|s| s.as_ref().map(|s| s.config.clone())));
    // Asked for only while the tab is on show, and again when the settings change.
    let raw = load(move || {
        let shown = tab.get() == StreamTab::Configuration as usize;
        settings.with(|_| ());
        let answer = shown.then(|| {
            let stream = name.clone();
            relay.call(StreamRaw { cluster, stream })
        });
        async move {
            match answer {
                Some(answer) => answer.await,
                None => Ok(String::new()),
            }
        }
    });
    let summary = dyn_view(
        move || settings.get(),
        move |settings| match settings {
            Some(config) => forms::summary(relay, config).boxed(),
            None => spacer().boxed(),
        },
    );
    under_tabs(
        col![
            show(
                move || relay.may(cluster, Right::Streams),
                row![
                    button(t.edit)
                        .icon(icons::PENCIL)
                        .on_click(move || editing.set(true))
                ],
            ),
            summary,
            text(t.raw).heading().wrap(),
            code_box(move || raw.value().unwrap_or_default())
                .language(syntax::JSON)
                .rows(4, 24)
                .accessible_label(t.raw),
            show(
                move || raw.error().is_some(),
                text(move || raw.error().unwrap_or_default()).wrap(),
            ),
        ]
        .gap(12)
        .stretch(),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purge {
    All,
    Subject,
    Before,
    Keep,
}

fn purge(
    relay: Relay,
    cluster: ClusterId,
    name: RwSignal<String>,
    open: RwSignal<bool>,
    done: impl Fn() + Copy + 'static,
) -> impl View {
    let t = translations().purge;
    let what = signal(Purge::All);
    let subject = signal(String::new());
    let before = signal(None::<u64>);
    let keep = signal(None::<u64>);
    let ready = move || match what.get() {
        Purge::All => true,
        Purge::Subject => !subject.with(|s| s.trim().is_empty()),
        Purge::Before => before.get().is_some_and(|n| n > 0),
        Purge::Keep => keep.get().is_some_and(|n| n > 0),
    };
    let body = move || {
        col![
            text(t.text).wrap(),
            segmented(
                [Purge::All, Purge::Subject, Purge::Before, Purge::Keep],
                what
            )
            .format_label(move |w| match w {
                Purge::All => t.all.get(),
                Purge::Subject => t.subject.get(),
                Purge::Before => t.before.get(),
                Purge::Keep => t.keep.get(),
            })
            .accessible_label(t.what),
            show(
                move || what.get() == Purge::Subject,
                text_input(subject).label(t.subject_label)
            ),
            show(
                move || what.get() == Purge::Before,
                number_input(before).label(t.before_label)
            ),
            show(
                move || what.get() == Purge::Keep,
                number_input(keep).label(t.keep_label)
            ),
        ]
        .gap(12)
        .stretch()
    };
    let toasts = relay.toasts;
    let action = move || {
        task(move |()| {
            let chosen = what.get_untracked();
            relay.call(StreamPurge {
                cluster,
                stream: name.get_untracked(),
                subject: (chosen == Purge::Subject)
                    .then(|| subject.get_untracked().trim().to_owned()),
                before: before.get_untracked().filter(|_| chosen == Purge::Before),
                keep: keep.get_untracked().filter(|_| chosen == Purge::Keep),
            })
        })
        .on_success(move |gone| {
            open.set(false);
            toasts.success(translations().detail.purged(count(relay, gone)).get());
            done();
        })
    };
    confirm(open, t.title, t.go, body, ready, action)
}

fn remove(
    relay: Relay,
    cluster: ClusterId,
    name: RwSignal<String>,
    stream: RwSignal<Option<Stream>>,
    open: RwSignal<bool>,
) -> impl View {
    let t = translations().delete;
    let typed = signal(String::new());
    let body = move || {
        typed.set(String::new());
        let messages = stream.with_untracked(|s| s.as_ref().map_or(0, |s| s.messages));
        col![
            text(t.text(sagui_i18n::grouped(messages)).get()).wrap(),
            text(name.get_untracked()).bold().monospace().wrap(),
            text_input(typed).label(t.type_name),
        ]
        .gap(12)
        .stretch()
    };
    let ready = move || typed.with(|typed| name.with(|name| typed == name));
    let toasts = relay.toasts;
    let action = move || {
        task(move |()| {
            relay.call(StreamDelete {
                cluster,
                stream: name.get_untracked(),
            })
        })
        .on_success(move |()| {
            open.set(false);
            toasts.success(translations().detail.deleted_toast.get());
            relay.open(cluster, Page::Streams);
        })
    };
    confirm(open, t.title, t.go, body, ready, action)
}
