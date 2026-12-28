//! Key-Value: the buckets, and the keys of one beside the value, the history and the
//! changes of the chosen key.

use super::diff::{self, Line};
use crate::parts::{
    CARD_END, bytes, confirm, date_time, failure, inset, kept, page, panel, steady, title_row,
    trail, under_tabs,
};
use crate::payload::{payload_view, to_lab};
use crate::words::Failed;
use crate::{Page, Relay, Route};
use relay_api::jetstream::Storage;
use relay_api::kv::*;
use relay_api::messages::{Payload, Reading};
use relay_api::{ApiError, Blob, ClusterId, Listen, LiveEvent, Right};
use sagui::prelude::*;
use sagui_icons as icons;
use std::cell::Cell;
use std::time::Duration;

sagui_i18n::load! {
    en: "locales/kv/en.toml",
    pt_br: "locales/kv/pt-BR.toml",
}

/// Keys asked for at a time.
const PAGE: u32 = 200;
/// The most keys a list holds.
const MOST: usize = 20_000;

// The buckets.

pub(crate) fn list(relay: Relay, cluster: ClusterId) -> impl View {
    let t = translations();
    let buckets = load(move || relay.call(BucketList { cluster })).every(Duration::from_secs(10));
    let rows = signal(Vec::<Bucket>::new());
    Effect::new(move || {
        if let Some(all) = buckets.value() {
            rows.set_if_changed(all);
        }
    });
    let query = signal(String::new());
    let creating = signal(false);
    let title = move || {
        col![
            text(translations().buckets).title(),
            text(translations().subtitle).muted().wrap(),
        ]
        .gap(4)
    };
    let create = move || {
        show(
            move || relay.may(cluster, Right::Streams),
            button(translations().create)
                .icon(icons::PLUS)
                .primary()
                .on_click(move || creating.set(true)),
        )
    };
    let columns = vec![
        Column::view(t.bucket, |row: Row<Bucket>| {
            row![
                icon(icons::DATABASE).muted(),
                text(move || row.with(|b| b.config.name.clone())).bold(),
            ]
            .gap(10)
            .align(Alignment::Center)
        })
        .id("bucket")
        .as_text(|b: &Bucket| b.config.name.clone())
        .sort_by(|a, b| a.config.name.cmp(&b.config.name))
        .flex(1.0),
        Column::text(t.description, |b: &Bucket| &b.config.description)
            .id("description")
            .flex(1.0)
            .hide_below(760),
        Column::number(t.entries, |b: &Bucket| b.entries as f64)
            .id("entries")
            .width(100.0),
        Column::computed(t.size, move |b: &Bucket| bytes(relay, b.bytes))
            .id("size")
            .width(90.0)
            .hide_below(460),
        Column::number(t.history, |b: &Bucket| f64::from(b.config.history))
            .id("history")
            .width(100.0)
            .hide_below(620),
        Column::computed(t.storage, |b: &Bucket| storage_name(b.config.storage))
            .id("storage")
            .width(100.0)
            .hide_below(620),
        Column::computed(t.replicas, replicas)
            .id("replicas")
            .width(90.0)
            .hide_below(520),
    ];
    let buckets_table = table(rows, |b: &Bucket| b.config.name.clone())
        .columns(columns)
        .format_label(|b| b.config.name.clone())
        .filter_text(query)
        .row_height(48.0)
        .row_lines()
        .max_rows(12)
        .frameless()
        .edge_padding(7.0)
        .corner_radii(CARD_END)
        .cell_padding(12.0)
        .empty(|| {
            empty_state(translations().no_buckets).description(translations().no_buckets_line)
        })
        .on_activate(move |name| relay.open(cluster, Page::Bucket(name, None)))
        .activate_on_click()
        .accessible_label(t.buckets);
    let filter = move || {
        text_input(query)
            .icon(icons::SEARCH)
            .placeholder(translations().filter_buckets)
            .accessible_label(translations().filter_buckets)
            .width(240.0)
    };
    let body = kept(
        buckets,
        panel(
            || text(translations().buckets).heading(),
            filter,
            inset(buckets_table),
        ),
    );
    stack![
        page(
            col![title_row(480.0, title, create), body]
                .gap(20)
                .stretch()
        ),
        dialog(creating, move || bucket_form(
            relay, cluster, None, creating, buckets
        ))
        .title(t.create)
        .width(480.0),
    ]
}

fn storage_name(storage: Storage) -> String {
    match storage {
        Storage::File => translations().file.get(),
        Storage::Memory => translations().memory.get(),
    }
}

/// How many of the replicas are there and up to date.
fn replicas(b: &Bucket) -> String {
    if b.replicas.is_empty() {
        return b.config.replicas.to_string();
    }
    let fine = b
        .replicas
        .iter()
        .filter(|r| r.current && !r.offline)
        .count();
    format!("{fine}/{}", b.replicas.len())
}

/// Creates a bucket, or changes `old`.
fn bucket_form(
    relay: Relay,
    cluster: ClusterId,
    old: Option<BucketConfig>,
    open: RwSignal<bool>,
    buckets: Load<Vec<Bucket>>,
) -> impl View {
    let t = translations();
    let new = old.is_none();
    let was = old.unwrap_or(BucketConfig {
        history: 5,
        replicas: 1,
        ..BucketConfig::default()
    });
    let name = signal(was.name.clone());
    let description = signal(was.description.clone());
    let history = signal(u32::from(was.history));
    let ttl = signal(was.ttl_ms.map(|ms| ms / 1000));
    let max_bytes = signal(was.max_bytes);
    let max_value = signal(was.max_value_size);
    let storage = signal(was.storage);
    let replicas = signal(was.replicas.max(1));
    let save = task(move |config: BucketConfig| {
        if new {
            relay.call(BucketCreate { cluster, config })
        } else {
            relay.call(BucketUpdate { cluster, config })
        }
    })
    .on_success(move |()| {
        open.set(false);
        buckets.refresh();
        relay.toasts.success(translations().done.get());
    });
    let original_ttl = was.ttl_ms;
    let name_field = if new {
        text_input(name)
            .label(t.name)
            .required()
            .validate(move |name: &String| {
                let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
                if name.chars().all(plain) {
                    Ok(())
                } else {
                    Err(translations().name_letters.get())
                }
            })
            .boxed()
    } else {
        text(was.name.clone()).monospace().boxed()
    };
    let storage_field = if new {
        field(
            t.storage,
            segmented([Storage::File, Storage::Memory], storage).format_label(|s| storage_name(*s)),
        )
        .boxed()
    } else {
        row![].boxed()
    };
    scroll_viewer(
        form![
            name_field,
            text_input(description).label(t.description),
            numeric_up_down(history).label(t.history_field).range(1, 64),
            numeric_up_down(ttl).label(t.ttl).placeholder(t.ttl_hint),
            numeric_up_down(max_bytes)
                .label(t.max_bytes)
                .placeholder(t.no_limit),
            numeric_up_down(max_value)
                .label(t.max_value)
                .placeholder(t.no_limit),
            storage_field,
            numeric_up_down(replicas).label(t.replicas).range(1, 5),
            failure(save),
            dialog_buttons((
                button(t.cancel).on_click(move || open.set(false)),
                submit_button(if new { t.create } else { t.save }),
            )),
        ]
        .on_submit(move || {
            // Seconds are shown: what was not touched keeps its milliseconds.
            let ttl_ms = match ttl.get_untracked() {
                seconds if seconds == original_ttl.map(|ms| ms / 1000) => original_ttl,
                seconds => seconds.map(|s| s.saturating_mul(1000)),
            };
            save.run(BucketConfig {
                name: name.get_untracked(),
                description: description.get_untracked(),
                history: history.get_untracked().clamp(1, 64) as u8,
                ttl_ms,
                max_bytes: max_bytes.get_untracked(),
                max_value_size: max_value.get_untracked(),
                storage: storage.get_untracked(),
                replicas: replicas.get_untracked(),
            });
        }),
    )
}

// One bucket.

/// What a dialog over the page asks.
#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Add,
    Edit,
    Settings,
}

/// What the parts of a bucket's page share.
#[derive(Clone, Copy)]
struct Place {
    relay: Relay,
    cluster: ClusterId,
    bucket: RwSignal<String>,
    /// The key that is open.
    chosen: RwSignal<Option<String>>,
    /// The key that is on show, which lags behind the chosen one while its history
    /// is on the way. What is done on the page is done to this one.
    shown: RwSignal<Option<String>>,
    /// The keys that are loaded, in order.
    keys: RwSignal<Vec<KeyRow>>,
    deleted: RwSignal<bool>,
    /// Counts up to have the open key read again.
    version: RwSignal<u32>,
    asking: RwSignal<Option<Ask>>,
    /// Whether a deletion, a purge or the end of the bucket is being asked about.
    deleting: RwSignal<bool>,
    purging: RwSignal<bool>,
    dropping: RwSignal<bool>,
    /// The revisions of the open key, as last read.
    history: RwSignal<Vec<Revision>>,
}

impl Place {
    fn name(self) -> String {
        self.bucket.get_untracked()
    }

    fn may(self, right: Right) -> bool {
        self.relay.may(self.cluster, right)
    }

    /// Takes in what became of a key.
    fn changed(self, row: KeyRow) {
        let deleted = self.deleted.get_untracked();
        self.keys.update(|keys| upsert(keys, row, deleted));
    }

    /// A write of this screen went through.
    fn wrote(self, key: &str, revision: u64, operation: Operation, size: u64) {
        self.changed(KeyRow {
            key: key.to_owned(),
            revision,
            at: relay_api::Time(0),
            operation,
            size,
        });
        self.version.update(|v| *v += 1);
    }

    fn latest(self) -> Option<Revision> {
        self.history.with_untracked(|h| h.first().cloned())
    }
}

/// Puts a row where its key belongs, or takes it out if it is deleted and those
/// are not shown.
fn upsert(keys: &mut Vec<KeyRow>, row: KeyRow, deleted: bool) {
    let at = keys.binary_search_by(|k| k.key.cmp(&row.key));
    let shown = deleted || row.operation == Operation::Put;
    match (at, shown) {
        (Ok(at), true) => keys[at] = row,
        (Ok(at), false) => {
            keys.remove(at);
        }
        (Err(at), true) => keys.insert(at, row),
        (Err(_), false) => {}
    }
}

pub(crate) fn bucket(
    relay: Relay,
    cluster: ClusterId,
    name: String,
    key: Option<String>,
) -> impl View {
    let t = translations();
    let place = Place {
        relay,
        cluster,
        bucket: signal(name.clone()),
        chosen: signal(key),
        shown: signal(None),
        keys: signal(Vec::new()),
        deleted: signal(false),
        version: signal(0),
        asking: signal(None),
        deleting: signal(false),
        purging: signal(false),
        dropping: signal(false),
        history: signal(Vec::new()),
    };
    relay.keep_address(cluster, move || {
        Page::Bucket(place.bucket.get(), place.chosen.get())
    });
    let buckets = load(move || relay.call(BucketList { cluster }));
    let config = memo(move || {
        let name = place.bucket.get();
        let all = buckets.value()?;
        all.into_iter().find(|b| b.config.name == name)
    });
    let tab = signal(0_usize);
    let title = {
        let name = name.clone();
        move || text(name.clone()).title().wrap()
    };
    let actions = move || {
        let may = move |right| move || place.may(right) && config.get().is_some();
        wrap_panel((
            show(
                may(Right::Streams),
                button(translations().edit_bucket)
                    .icon(icons::SETTINGS)
                    .on_click(move || place.asking.set(Some(Ask::Settings))),
            ),
            show(
                may(Right::Delete),
                button(translations().delete_bucket)
                    .icon(icons::TRASH_2)
                    .quiet()
                    .on_click(move || place.dropping.set(true)),
            ),
            show(
                move || place.may(Right::Keys),
                button(translations().add_key)
                    .icon(icons::PLUS)
                    .primary()
                    .on_click(move || place.asking.set(Some(Ask::Add))),
            ),
        ))
        .spacing(8.0)
    };
    let split = master_detail(
        Binding::new(
            move || place.chosen.with(Option::is_some),
            move |open: bool| {
                if !open {
                    place.chosen.set(None);
                }
            },
        ),
        key_list(place),
        dyn_view(
            move || place.chosen.with(Option::is_some),
            move |&open| {
                if open {
                    key_pane(place, tab).boxed()
                } else {
                    empty_state(translations().choose).boxed()
                }
            },
        ),
    )
    .empty(
        empty_state(t.choose)
            .icon(icons::KEY_ROUND)
            .description(t.choose_line),
    )
    .list_width(signal(340.0))
    .min_list(280.0)
    .min_detail(380.0)
    .label(t.keys);
    let dialogs = move |ask: Ask| {
        Binding::new(
            move || place.asking.get() == Some(ask),
            move |open: bool| {
                if !open && place.asking.get_untracked() == Some(ask) {
                    place.asking.set(None);
                }
            },
        )
    };
    stack![
        dock![
            col![
                trail(
                    relay,
                    t.buckets,
                    Route::Cluster(cluster, Page::Buckets),
                    name
                ),
                title_row(620.0, title, actions),
            ]
            .gap(10)
            .stretch()
            .dock_top(),
            show(
                move || buckets.error().is_some(),
                info_bar(move || buckets.error().unwrap_or_default()).danger()
            )
            .dock_bottom(),
            card(split).padding(Insets::uniform(1.0)),
        ]
        .spacing(16)
        .padding(Insets::uniform_xy(16.0, 16.0)),
        dialog(dialogs(Ask::Add), move || editor(place, None))
            .title(t.add_key)
            .width(560.0),
        dialog(dialogs(Ask::Edit), move || editor(place, place.latest()))
            .title(t.edit_key)
            .width(560.0),
        confirm(
            place.deleting,
            t.delete_title,
            t.delete,
            move || confirm_body(place, false),
            || true,
            move || remove(place, false),
        ),
        confirm(
            place.purging,
            t.purge_title,
            t.purge,
            move || confirm_body(place, true),
            || true,
            move || remove(place, true),
        ),
        dialog(dialogs(Ask::Settings), move || {
            let open = signal(true);
            Effect::new(move || {
                if !open.get() {
                    place.asking.set(None);
                }
            });
            let old = config.get_untracked().map(|b| b.config);
            bucket_form(relay, cluster, old, open, buckets)
        })
        .title(t.edit_bucket)
        .width(480.0),
        confirm(
            place.dropping,
            t.delete_bucket,
            t.delete_bucket,
            move || delete_bucket_body(place),
            || true,
            move || drop_bucket(place),
        ),
    ]
}

fn delete_bucket_body(place: Place) -> impl View {
    col![
        text(place.name()).monospace().bold().wrap(),
        text(translations().delete_bucket_line).wrap(),
    ]
    .gap(12)
    .stretch()
}

fn drop_bucket(place: Place) -> Action<(), ()> {
    let Place { relay, cluster, .. } = place;
    task(move |()| {
        relay.call(BucketDelete {
            cluster,
            bucket: place.name(),
        })
    })
    .on_success(move |()| {
        place.dropping.set(false);
        relay.open(cluster, Page::Buckets);
    })
}

/// What is asked for: a change of any of these starts the list anew.
#[derive(Clone, PartialEq)]
struct Query {
    search: String,
    deleted: bool,
}

/// The keys, flat or as a tree, with what changes them.
fn key_list(place: Place) -> impl View {
    let t = translations();
    let Place {
        relay,
        cluster,
        keys,
        deleted,
        chosen,
        ..
    } = place;
    let search = signal(String::new());
    let tree_view = signal(false);
    let watching = signal(false);
    let changes = signal(0_usize);
    // Where the next page starts.
    let next = signal(None::<String>);
    let query = memo(move || Query {
        search: search.get(),
        deleted: deleted.get(),
    });
    let ask = move |query: Query, after: Option<String>| {
        relay.call(KeyList {
            cluster,
            bucket: place.name(),
            search: query.search,
            deleted: query.deleted,
            after,
            limit: PAGE,
        })
    };
    let first = load(move || ask(query.get(), None));
    Effect::new(move || {
        if let Some(page) = first.value() {
            next.set(page.after);
            keys.set(page.rows);
        }
    });
    let more = task(move |after: String| {
        let asked = query.get_untracked();
        let answer = ask(asked.clone(), Some(after));
        async move { answer.await.map(|page| (asked, page)) }
    })
    .on_success(move |(asked, page): (Query, KeyPage)| {
        // An answer to what is no longer asked is left out.
        if asked != query.get_untracked() {
            return;
        }
        next.set(page.after);
        keys.update(|keys| {
            for row in page.rows {
                upsert(keys, row, asked.deleted);
            }
        });
    })
    .on_error(move |error| {
        relay.toasts.danger(error);
    });
    let room = memo(move || keys.with(Vec::len) < MOST);
    let load_more = move || {
        if let Some(after) = next.get_untracked()
            && room.get_untracked()
            && !more.busy()
        {
            more.run(after);
        }
    };
    let scrolled = scroll_handle();
    // Coming to the end of the flat list asks for more. A tree has its button, for
    // closed branches would have it ask for ever.
    let was_at_end = Cell::new(true);
    Effect::new(move || {
        let at_end = scrolled.at_end();
        if at_end && !was_at_end.replace(at_end) && !tree_view.get_untracked() {
            load_more();
        }
        was_at_end.set(at_end);
    });

    let picked = signal(None::<String>);
    Effect::new(move || {
        if let Some(key) = picked.get()
            && keys.with_untracked(|keys| keys.iter().any(|k| k.key == key))
        {
            chosen.set_if_changed(Some(key));
        }
    });
    Effect::new(move || {
        let chosen = chosen.get();
        picked.set_if_changed(chosen);
    });

    // Listens while the switch is on, with the search as it is.
    let listening = memo(move || watching.get().then(|| query.get().search));
    let dropped = signal(0_u64);
    let listener = dyn_view(
        move || listening.get(),
        move |wanted| {
            if let Some(pattern) = wanted {
                changes.set(0);
                let what = Listen::Keys {
                    cluster,
                    bucket: place.name(),
                    pattern: pattern.clone(),
                };
                relay.listen(what, 1000, move |batch: Batch<LiveEvent>| {
                    if batch.dropped() > 0 {
                        dropped.update(|n| *n += batch.dropped());
                    }
                    for event in batch {
                        match event {
                            LiveEvent::Key(row) => {
                                changes.update(|n| *n += 1);
                                if chosen.get_untracked().as_deref() == Some(&row.key) {
                                    place.version.update(|v| *v += 1);
                                }
                                // Beyond what is loaded it comes with its page.
                                let beyond = next
                                    .with_untracked(|n| n.as_ref().is_some_and(|n| row.key > *n));
                                if !beyond && keys.with_untracked(Vec::len) < MOST {
                                    place.changed(row);
                                }
                            }
                            LiveEvent::Dropped { count } => dropped.update(|n| *n += count),
                            // What changed meanwhile is read again.
                            LiveEvent::Interrupted => first.refresh(),
                            LiveEvent::Ended { error } => {
                                watching.set(false);
                                if let Some(error) = error {
                                    let text = translations()
                                        .watch_ended(crate::words::shown(&error.to_string()))
                                        .get();
                                    relay.toasts.danger(text);
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }
            row![]
        },
    );

    let controls = col![
        text_input(search)
            .icon(icons::SEARCH)
            .placeholder(t.search_hint)
            .accessible_label(t.search_keys),
        wrap_panel((
            checkbox(t.as_tree, tree_view),
            checkbox(t.show_deleted, deleted),
            toggle_switch(t.watch, watching),
        ))
        .spacing(12.0),
        show(
            watching,
            text(move || translations().watching(sagui_i18n::grouped(changes)).get())
                .caption()
                .muted()
        ),
        show(
            move || dropped.get() > 0,
            info_bar(move || translations()
                .watch_dropped(sagui_i18n::grouped(dropped))
                .get())
            .warning()
            .action(button(t.reload_list).on_click(move || {
                dropped.set(0);
                first.refresh();
            }))
        ),
        listener,
    ]
    .gap(8)
    .stretch()
    .padding(Insets::uniform(12.0));

    let row_view = move |row: Row<KeyRow>| {
        let state = move || {
            row.with(|k| match k.operation {
                Operation::Put => format!("#{}", k.revision),
                Operation::Delete => translations().deleted.get(),
                Operation::Purge => translations().purged.get(),
            })
        };
        dock![
            text(state).caption().muted().dock_right(),
            text(move || row.with(|k| k.key.clone()))
                .monospace()
                .trimming(TextTrimming::MiddleEllipsis),
        ]
        .spacing(8)
        .padding(Insets::uniform_xy(6.0, 0.0))
    };
    let flat = move || {
        sagui::prelude::list(keys, |k: &KeyRow| k.key.clone())
            .label(|k| &k.key)
            .item(row_view)
            .row_height(|_| 40.0)
            .separators()
            .empty(|| empty_state(translations().no_keys).description(translations().no_match))
            .selected(picked)
            .scroll_handle(scrolled)
            .frameless()
            .accessible_label(translations().keys)
    };
    let nodes = memo(move || keys.with(|keys| tree_of(keys)));
    let branches = move || {
        tree(nodes, |n: &Node| n.path.clone())
            .children(|n| &n.children)
            .label(|n| &n.name)
            .selected(picked)
            .accessible_label(translations().keys)
    };
    let rows = kept(
        first,
        dyn_view(
            move || tree_view.get(),
            move |&tree| {
                if tree {
                    branches().boxed()
                } else {
                    flat().boxed()
                }
            },
        ),
    );
    let foot = col![
        show(
            move || next.with(Option::is_some) && room.get(),
            button(move || {
                if more.busy() {
                    translations().loading_more.get()
                } else {
                    translations().more.get()
                }
            })
            .on_click(load_more)
        ),
        show(
            move || !room.get(),
            text(move || translations().capped(keys.with(Vec::len)).get())
                .caption()
                .wrap()
        ),
    ]
    .stretch()
    .padding(Insets::uniform(8.0));
    dock![controls.dock_top(), foot.dock_bottom(), rows]
}

/// A part of a key, in the tree by dots.
#[derive(Clone, PartialEq)]
struct Node {
    /// The key up to here.
    path: String,
    name: String,
    children: Vec<Node>,
}

/// The tree of `keys`, which are in order.
fn tree_of(keys: &[KeyRow]) -> Vec<Node> {
    let mut roots: Vec<Node> = Vec::new();
    for row in keys {
        let mut level = &mut roots;
        let mut end = 0;
        for part in row.key.split('.') {
            end += part.len();
            let path = &row.key[..end];
            end += 1;
            // Keys are in order, but `a-b` sorts between `a` and `a.b`.
            let at = match level.iter().rposition(|n| n.path == path) {
                Some(at) => at,
                None => {
                    level.push(Node {
                        path: path.to_owned(),
                        name: part.to_owned(),
                        children: Vec::new(),
                    });
                    level.len() - 1
                }
            };
            level = &mut level[at].children;
        }
    }
    roots
}

/// The page of the chosen key, once its history is there.
fn key_pane(place: Place, tab: RwSignal<usize>) -> impl View {
    let Place {
        relay,
        cluster,
        version,
        history,
        ..
    } = place;
    place.shown.set(None);
    history.set(Vec::new());
    let revisions = load(move || {
        version.get();
        let answer = place.chosen.get().map(|key| {
            let question = KeyHistory {
                cluster,
                bucket: place.name(),
                key: key.clone(),
            };
            (key, relay.call(question))
        });
        async move {
            match answer {
                Some((key, answer)) => answer.await.map(|all| Some((key, all))),
                None => Ok(None),
            }
        }
    });
    Effect::new(move || {
        if let Some(Some((key, all))) = revisions.value() {
            batch(|| {
                history.set_if_changed(all);
                place.shown.set_if_changed(Some(key));
            });
        }
    });
    let page = dyn_view(
        move || place.shown.get(),
        move |key| match key {
            Some(key) => key_page(place, key.clone(), tab).boxed(),
            None => spacer().boxed(),
        },
    );
    kept(revisions, steady(revisions, page))
}

fn key_page(place: Place, key: String, tab: RwSignal<usize>) -> impl View {
    let Place { history, .. } = place;
    let shown = key.clone();
    let ask = move |ask: Ask| move || place.asking.set(Some(ask));
    let present =
        memo(move || history.with(|h| h.first().is_some_and(|r| r.operation == Operation::Put)));
    let name = move || text(shown.clone()).heading().wrap();
    // Only the beginning of a long value comes to the screen: saving that would
    // cut it.
    let cut = memo(move || {
        history.with(|h| {
            h.first()
                .and_then(|r| r.value.as_ref())
                .is_some_and(Payload::is_cut)
        })
    });
    let save_as = download(place, key.clone());
    let actions = move || {
        let publish = move || present.get() && place.may(Right::Keys);
        wrap_panel((
            show(
                publish,
                button(translations().edit)
                    .icon(icons::PENCIL)
                    .enabled(move || !cut.get())
                    .on_click(ask(Ask::Edit)),
            ),
            show(
                publish,
                button(translations().delete)
                    .icon(icons::TRASH_2)
                    .on_click(move || place.deleting.set(true)),
            ),
            show(
                move || present.get(),
                button(translations().download)
                    .icon(icons::DOWNLOAD)
                    .busy(move || save_as.busy())
                    .on_click(move || {
                        let latest = place.latest().map(|r| r.revision);
                        if let Some(revision) = latest {
                            save_as.run(revision);
                        }
                    }),
            ),
            show(
                move || history.with(|h| !h.is_empty()) && place.may(Right::Delete),
                button(translations().purge)
                    .quiet()
                    .on_click(move || place.purging.set(true)),
            ),
        ))
        .spacing(8.0)
    };
    let subject = format!("$KV.{}.{key}", place.name());
    let tabs = {
        let t = translations();
        tab_control(
            tab,
            vec![
                tab_item(t.value, under_tabs(value_tab(place))),
                tab_item(t.history, under_tabs(history_tab(place, key))),
                tab_item(t.compare, under_tabs(compare_tab(history))),
                tab_item(t.details, under_tabs(details_tab(place, subject))),
            ],
        )
    };
    scroll_viewer(
        col![
            title_row(460.0, name, actions),
            show(
                move || present.get() && cut.get(),
                info_bar(translations().edit_cut).warning()
            ),
            tabs,
        ]
        .gap(12)
        .stretch()
        .padding(Insets::uniform(20.0)),
    )
}

fn operation_badge(operation: Operation) -> impl View {
    let t = translations();
    match operation {
        Operation::Put => badge(t.put).success(),
        Operation::Delete => badge(t.deleted).danger(),
        Operation::Purge => badge(t.purged).danger(),
    }
}

fn revision_line(r: &Revision) -> String {
    format!(
        "{} · {}",
        translations().revision(r.revision).get(),
        date_time(r.at)
    )
}

fn value_tab(place: Place) -> impl View {
    dyn_view(
        move || place.history.with(|h| h.first().cloned()),
        move |latest| {
            let Some(latest) = latest.clone() else {
                return empty_state(translations().no_history).boxed();
            };
            let meta = text(revision_line(&latest)).caption().muted();
            let body = match latest.value {
                Some(value) => {
                    let key = place.shown.get_untracked().unwrap_or_default();
                    let subject = format!("$KV.{}.{key}", place.name());
                    let lab = to_lab(place.relay, place.cluster, &subject, &[], &value);
                    col![row![lab], payload_view(value)]
                        .gap(10)
                        .stretch()
                        .boxed()
                }
                None if latest.operation == Operation::Delete => {
                    info_bar(translations().deleted_line).warning().boxed()
                }
                None => info_bar(translations().purged_line).warning().boxed(),
            };
            col![meta, body].gap(10).stretch().boxed()
        },
    )
}

fn history_tab(place: Place, key: String) -> impl View {
    let t = translations();
    let history = place.history;
    let picked = signal(None::<u64>);
    let shown = memo(move || {
        let revision = picked.get()?;
        history.with(|h| h.iter().find(|r| r.revision == revision).cloned())
    });
    let restore = task(move |(revision, size, latest): (u64, u64, u64)| {
        let answer = place.relay.call(KeyRestore {
            cluster: place.cluster,
            bucket: place.name(),
            key: key.clone(),
            revision,
            expect: Expect::Revision { revision: latest },
        });
        let key = key.clone();
        async move { answer.await.map(|revision| (key, revision, size)) }
    })
    .on_success(move |(key, revision, size): (String, u64, u64)| {
        place.wrote(&key, revision, Operation::Put, size);
        picked.set(None);
        place
            .relay
            .toasts
            .success(translations().saved(revision).get());
    })
    .on_error(move |error| {
        place.relay.toasts.danger(error);
        place.version.update(|v| *v += 1);
    });
    let columns = vec![
        Column::number(t.revision_column, |r: &Revision| r.revision as f64)
            .format(|n| format!("{n}"))
            .id("revision")
            .width(100.0),
        Column::computed(t.time, |r: &Revision| date_time(r.at))
            .id("time")
            .flex(1.0),
        Column::view(t.operation, |row: Row<Revision>| {
            dyn_view(
                move || row.with(|r| Some(r.operation)),
                |&operation| operation_badge(operation.unwrap_or(Operation::Put)),
            )
        })
        .id("operation")
        .as_text(|r: &Revision| format!("{:?}", r.operation))
        .width(110.0),
    ];
    let revisions = table(history, |r: &Revision| r.revision)
        .columns(columns)
        .format_label(revision_line)
        .selected(picked)
        .max_rows(8)
        .accessible_label(t.history);
    let chosen = dyn_view(
        move || {
            let latest = history.with(|h| h.first().map(|r| r.revision));
            (shown.get(), latest)
        },
        move |(revision, latest)| {
            let (Some(revision), Some(latest)) = (revision.clone(), *latest) else {
                return row![].boxed();
            };
            let Some(value) = revision.value.clone() else {
                return row![].boxed();
            };
            let (old, size) = (revision.revision, value.size);
            let may = revision.revision != latest && place.may(Right::Keys);
            let again = may.then(|| {
                button(translations().restore)
                    .icon(icons::UNDO_2)
                    .busy(move || restore.busy())
                    .on_click(move || restore.run((old, size, latest)))
                    .boxed()
            });
            col![
                text(revision_line(&revision)).bold(),
                again.unwrap_or_else(|| row![].boxed()),
                payload_view(value),
            ]
            .gap(10)
            .stretch()
            .boxed()
        },
    );
    col![revisions, chosen].gap(12).stretch()
}

/// A body as lines of text, to edit or compare.
fn payload_text(value: Option<&Payload>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    match &value.read {
        Reading::Json { text } | Reading::Text { text } => text.clone(),
        Reading::Protobuf { messages, .. } => messages.join("\n"),
        _ => hex_lines(&value.bytes.0),
    }
}

fn hex_lines(bytes: &[u8]) -> String {
    let line = |chunk: &[u8]| {
        let digits: Vec<_> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        digits.join(" ")
    };
    bytes.chunks(16).map(line).collect::<Vec<_>>().join("\n")
}

fn compare_tab(history: RwSignal<Vec<Revision>>) -> impl View {
    let t = translations();
    let older = signal(None::<u64>);
    let newer = signal(None::<u64>);
    let marked = signal(false);
    // Until somebody chooses, the last change.
    Effect::new(move || {
        history.with(|h| {
            let has = |r: Option<u64>| r.is_some_and(|r| h.iter().any(|x| x.revision == r));
            if !has(newer.get_untracked()) {
                newer.set_if_changed(h.first().map(|r| r.revision));
            }
            if !has(older.get_untracked()) {
                older.set_if_changed(h.get(1).map(|r| r.revision));
            }
        });
    });
    let choices = signal(Vec::<u64>::new());
    Effect::new(move || {
        choices.set_if_changed(history.with(|h| h.iter().map(|r| r.revision).collect()));
    });
    let choose = move |label: String, value: RwSignal<Option<u64>>| {
        select(choices, |r: &u64| *r)
            .format_label(|r| r.to_string())
            .field_label(label)
            .selected(value)
            .width(180.0)
    };
    let texts = memo(move || {
        let text_of = |wanted: Option<u64>| {
            history.with(|h| {
                let found = h.iter().find(|r| Some(r.revision) == wanted);
                found.map(|r| payload_text(r.value.as_ref()))
            })
        };
        Some((text_of(older.get())?, text_of(newer.get())?))
    });
    let body = dyn_view(
        move || (texts.get(), marked.get()),
        |(texts, marked)| match texts {
            None => empty_state(translations().one_revision).boxed(),
            Some((old, new)) => difference(old, new, *marked).boxed(),
        },
    );
    col![
        wrap_panel((
            choose(t.older.get(), older),
            choose(t.newer.get(), newer),
            segmented([false, true], marked).format_label(|marked| {
                if *marked {
                    translations().marked.get()
                } else {
                    translations().side_by_side.get()
                }
            }),
        ))
        .spacing(12.0),
        body,
    ]
    .gap(12)
    .stretch()
}

/// Two texts, beside each other or as one with the changed lines marked.
fn difference(old: &str, new: &str, marked: bool) -> impl View + use<> {
    let lines = diff::lines(old, new);
    let changed = lines.iter().any(|l| !matches!(l, Line::Same(_)));
    let note = show(!changed, text(translations().same).muted().wrap());
    // A text and the marks over its lines.
    let side = |keep: fn(&Line) -> bool, signs: bool| {
        let mut body = String::new();
        let mut marks = Vec::new();
        for line in lines.iter().filter(|l| keep(l)) {
            let (sign, content, tone) = match line {
                Line::Same(l) => ("  ", l, None),
                Line::Old(l) => ("- ", l, Some(MarkTone::Warning)),
                Line::New(l) => ("+ ", l, Some(MarkTone::Information)),
            };
            if !body.is_empty() {
                body.push('\n');
            }
            let from = body.len();
            if signs {
                body.push_str(sign);
            }
            body.push_str(content);
            if let Some(tone) = tone {
                marks.push(CodeMark::new(from..body.len(), tone).background());
            }
        }
        (body, marks)
    };
    let view = |(body, marks): (String, Vec<CodeMark>), label: String| {
        code_box(body)
            .marks(marks)
            .quiet()
            .rows(2, 20)
            .accessible_label(label)
    };
    let t = translations();
    let body = if marked {
        view(side(|_| true, true), t.marked.get()).boxed()
    } else {
        let yours = view(side(|l| !matches!(l, Line::New(_)), false), t.older.get());
        let theirs = view(side(|l| !matches!(l, Line::Old(_)), false), t.newer.get());
        wrap_panel((yours.width(290.0), theirs.width(290.0)))
            .spacing(12.0)
            .boxed()
    };
    col![note, body].gap(8).stretch()
}

fn details_tab(place: Place, subject: String) -> impl View {
    dyn_view(
        move || place.history.with(|h| h.first().cloned()),
        move |latest| {
            let t = translations();
            let mut list = details()
                .item(detail(t.bucket, place.name()))
                .item(detail(t.subject, subject.clone()).monospace().copyable());
            if let Some(latest) = latest {
                list = list
                    .item(detail(t.revision_column, latest.revision.to_string()))
                    .item(detail(t.time, date_time(latest.at)));
                if let Some(value) = &latest.value {
                    list = list.item(detail(t.size, bytes(place.relay, value.size)));
                }
            }
            list.lines()
        },
    )
}

/// How the text of the editor becomes bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Written {
    Text,
    Hex,
    Base64,
}

fn parse(body: &str, written: Written) -> Option<Vec<u8>> {
    match written {
        Written::Text => Some(body.as_bytes().to_vec()),
        Written::Hex => {
            let digits: Vec<u8> = body.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
            if !digits.len().is_multiple_of(2) || !digits.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let value = |b: u8| (b as char).to_digit(16).unwrap_or(0) as u8;
            Some(
                digits
                    .chunks(2)
                    .map(|p| value(p[0]) << 4 | value(p[1]))
                    .collect(),
            )
        }
        Written::Base64 => {
            let packed: String = body.split_whitespace().collect();
            serde_json::from_value::<Blob>(packed.into())
                .ok()
                .map(|b| b.0)
        }
    }
}

/// How a stored value is put in the editor.
fn for_editing(value: &Payload) -> (String, Written) {
    match &value.read {
        Reading::Binary => (hex_lines(&value.bytes.0), Written::Hex),
        _ => match String::from_utf8(value.bytes.0.clone()) {
            Ok(text) => (text, Written::Text),
            Err(_) => (hex_lines(&value.bytes.0), Written::Hex),
        },
    }
}

/// What became of a save.
#[derive(Clone)]
enum Saved {
    As {
        key: String,
        revision: u64,
        size: u64,
    },
    /// Somebody else was faster.
    Changed,
}

/// The editor of a new key, or of the revision `read`, at which it is saved.
fn editor(place: Place, read: Option<Revision>) -> impl View {
    let t = translations();
    let Place { relay, cluster, .. } = place;
    let new = read.is_none();
    let name = signal(match &read {
        Some(_) => place.shown.get_untracked().unwrap_or_default(),
        None => String::new(),
    });
    let value = read.as_ref().and_then(|r| r.value.clone());
    let json = value
        .as_ref()
        .is_some_and(|v| matches!(v.read, Reading::Json { .. }));
    let (start, how) = value
        .as_ref()
        .map_or((String::new(), Written::Text), for_editing);
    let body = signal(start);
    let written = signal(how);
    // The revision the text in the editor comes from.
    let had = signal(read.as_ref().map(|r| r.revision));
    let theirs = signal(None::<Revision>);
    let conflict = signal(false);
    let comparing = signal(false);
    let bytes = memo(move || {
        let written = written.get();
        body.with(|body| parse(body, written))
    });

    // What is in NATS now, asked for after a conflict.
    let look = task(move |()| {
        relay.call(KeyHistory {
            cluster,
            bucket: place.name(),
            key: name.get_untracked(),
        })
    })
    .on_success(move |now: Vec<Revision>| {
        theirs.set(now.into_iter().next());
        conflict.set(true);
        comparing.set(false);
        place.version.update(|v| *v += 1);
    })
    .on_error(move |error| {
        relay.toasts.danger(error);
    });
    let save = task(move |(expect, content): (Expect, Vec<u8>)| {
        let key = name.get_untracked();
        let size = content.len() as u64;
        let put = relay.call(KeyPut {
            cluster,
            bucket: place.name(),
            key: key.clone(),
            value: Blob(content),
            expect,
        });
        async move {
            match put.await {
                Ok(revision) => Ok(Saved::As {
                    key,
                    revision,
                    size,
                }),
                // Only a change of a key that was read can be settled here.
                Err(Failed(ApiError::Conflict(_))) if matches!(expect, Expect::Revision { .. }) => {
                    Ok(Saved::Changed)
                }
                Err(error) => Err(error),
            }
        }
    })
    .on_success(move |saved| match saved {
        Saved::As {
            key,
            revision,
            size,
        } => {
            place.asking.set(None);
            place.wrote(&key, revision, Operation::Put, size);
            place.chosen.set(Some(key));
            relay.toasts.success(translations().saved(revision).get());
        }
        Saved::Changed => look.run(()),
    });
    let send = move |expect: Expect| {
        if let Some(content) = bytes.get_untracked() {
            conflict.set(false);
            save.run((expect, content));
        }
    };

    let key_field = if new {
        text_input(name)
            .label(t.key)
            .required()
            .validate(|name: &String| {
                let plain = |c: char| c.is_ascii_alphanumeric() || "-/_=.".contains(c);
                if name.chars().all(plain) && name.split('.').all(|p| !p.is_empty()) {
                    Ok(())
                } else {
                    Err(translations().key_letters.get())
                }
            })
            .boxed()
    } else {
        text(move || name.get()).monospace().wrap().boxed()
    };
    let now = move || theirs.with(|r| r.as_ref().map_or(0, |r| r.revision));
    let panel = show(
        conflict,
        col![
            info_bar(move || { translations().conflict(had.get().unwrap_or(0), now()).get() })
                .danger(),
            wrap_panel((
                button(t.compare_mine).on_click(move || comparing.update(|c| *c = !*c)),
                button(t.reload)
                    .enabled(move || {
                        theirs.with(|r| {
                            !r.as_ref()
                                .and_then(|r| r.value.as_ref())
                                .is_some_and(Payload::is_cut)
                        })
                    })
                    .on_click(move || {
                        let Some(latest) = theirs.get_untracked() else {
                            return;
                        };
                        let (text, how) = latest
                            .value
                            .as_ref()
                            .map_or((String::new(), Written::Text), for_editing);
                        body.set(text);
                        written.set(how);
                        had.set(Some(latest.revision));
                        conflict.set(false);
                    }),
                button(t.overwrite).danger().on_click(move || {
                    let revision = theirs.with_untracked(|r| r.as_ref().map_or(0, |r| r.revision));
                    send(Expect::Revision { revision });
                }),
            ))
            .spacing(8.0),
            when(comparing, move || {
                let latest = theirs.get_untracked();
                let other = payload_text(latest.as_ref().and_then(|r| r.value.as_ref()));
                let t = translations();
                col![
                    text(t.yours).bold(),
                    code_box(body.get_untracked())
                        .quiet()
                        .rows(2, 8)
                        .accessible_label(t.yours),
                    text(t.theirs).bold(),
                    code_box(other)
                        .quiet()
                        .rows(2, 8)
                        .accessible_label(t.theirs),
                ]
                .gap(6)
                .stretch()
            }),
        ]
        .gap(8)
        .stretch(),
    );
    scroll_viewer(
        form![
            key_field,
            field(
                t.encoding,
                segmented([Written::Text, Written::Hex, Written::Base64], written).format_label(
                    |w| {
                        let t = translations();
                        match w {
                            Written::Text => t.as_text.get(),
                            Written::Hex => t.as_hex.get(),
                            Written::Base64 => t.as_base64.get(),
                        }
                    }
                )
            ),
            code_box(body)
                .language(if json { syntax::JSON } else { syntax::PLAIN })
                .accessible_label(t.value)
                .height(220.0),
            show(
                move || bytes.with(Option::is_none),
                info_bar(t.bad_bytes).danger()
            ),
            show(
                move || {
                    json && written.get() == Written::Text
                        && body.with(|b| serde_json::from_str::<serde_json::Value>(b).is_err())
                },
                info_bar(t.not_json).warning()
            ),
            failure(save),
            panel,
            dialog_buttons((
                button(t.cancel).on_click(move || place.asking.set(None)),
                submit_button(t.save).enabled(memo(move || bytes.with(Option::is_some))),
            )),
        ]
        .on_submit(move || {
            send(match had.get_untracked() {
                Some(revision) => Expect::Revision { revision },
                None => Expect::New,
            });
        }),
    )
}

/// Saves the whole value of a revision in a file.
fn download(place: Place, key: String) -> Action<u64, Blob> {
    let Place { relay, cluster, .. } = place;
    let toasts = relay.toasts;
    let file = key.replace('/', "_");
    task(move |revision: u64| {
        relay.call(KeyBody {
            cluster,
            bucket: place.name(),
            key: key.clone(),
            revision,
        })
    })
    .on_success(move |body| {
        let done = move |result: Result<(), sagui::system::SystemError>| {
            if result.is_ok() {
                toasts.success(translations().done.get());
            }
        };
        let name = format!("{file}.bin");
        if let Err(error) =
            sagui::system::save_file(&name, "application/octet-stream", body.0, done)
        {
            toasts.danger(error.to_string());
        }
    })
    .on_error(move |error| {
        toasts.danger(error);
    })
}

fn confirm_body(place: Place, purge: bool) -> impl View {
    let t = translations();
    let line = if purge { t.purge_line } else { t.delete_line };
    col![
        text(place.shown.get_untracked().unwrap_or_default())
            .monospace()
            .bold()
            .wrap(),
        text(line).wrap(),
    ]
    .gap(12)
    .stretch()
}

/// The deletion or purge of the open key, at the revision that is on screen now.
fn remove(place: Place, purge: bool) -> Action<(), String> {
    let Place { relay, cluster, .. } = place;
    let key = place.shown.get_untracked().unwrap_or_default();
    let revision = place.latest().map(|r| r.revision);
    task(move |()| {
        let bucket = place.name();
        let expect = revision.map_or(Expect::Anything, |revision| Expect::Revision { revision });
        let (key, done) = (key.clone(), key.clone());
        let answer = if purge {
            relay.call(KeyPurge {
                cluster,
                bucket,
                key,
                expect,
            })
        } else {
            relay.call(KeyDelete {
                cluster,
                bucket,
                key,
                expect,
            })
        };
        async move { answer.await.map(|()| done) }
    })
    .on_success(move |key: String| {
        if purge {
            place.purging.set(false);
        } else {
            place.deleting.set(false);
        }
        let operation = if purge {
            Operation::Purge
        } else {
            Operation::Delete
        };
        place.wrote(&key, revision.unwrap_or(0), operation, 0);
        relay.toasts.success(translations().done.get());
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(key: &str, operation: Operation) -> KeyRow {
        KeyRow {
            key: key.into(),
            revision: 1,
            at: relay_api::Time(0),
            operation,
            size: 1,
        }
    }

    #[test]
    fn keys_stay_in_order_and_deleted_ones_leave() {
        let mut keys = Vec::new();
        for key in ["b", "a.b", "a", "a-b"] {
            upsert(&mut keys, row(key, Operation::Put), false);
        }
        let names = |keys: &[KeyRow]| keys.iter().map(|k| k.key.clone()).collect::<Vec<_>>();
        assert_eq!(names(&keys), ["a", "a-b", "a.b", "b"]);
        let tree = tree_of(&keys);
        assert_eq!(tree.len(), 3, "a.b hangs under a, though a-b comes between");
        assert_eq!(tree[0].children[0].path, "a.b");
        upsert(&mut keys, row("a", Operation::Delete), false);
        assert_eq!(names(&keys), ["a-b", "a.b", "b"]);
    }

    #[test]
    fn hex_and_base64_are_read_back() {
        assert_eq!(parse("00 ff\n10", Written::Hex), Some(vec![0, 255, 16]));
        assert_eq!(parse("AP8K", Written::Base64), Some(vec![0, 255, 10]));
        assert_eq!(parse("0", Written::Hex), None);
        assert_eq!(parse("é1", Written::Hex), None);
    }
}
