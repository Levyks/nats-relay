//! What was done through Relay, to search.

use crate::parts::{CARD_END, inset, page, steady, title_row};
use crate::{Relay, monitor_parts, parts};
use relay_api::Time;
use relay_api::access::{AuditEntry, AuditNamesGet, AuditPage};
use relay_api::audit::{ACTIONS, AuditFilter, AuditKind, AuditWord};
use sagui::prelude::*;
use std::time::Duration;

sagui_i18n::load! {
    en: "locales/audit/en.toml",
    pt_br: "locales/audit/pt-BR.toml",
}

/// Entries of one page.
const ROWS: usize = 50;
/// Words that are looked for; the backend takes no more.
const WORDS: usize = 10;

/// What an action is called. One of a newer or older version has only its own name.
fn action(name: &str) -> Option<sagui_i18n::Text> {
    let t = translations().actions;
    Some(match name {
        "SignIn" => t.sign_in,
        "SignOut" => t.sign_out,
        "FirstAdmin" => t.first_admin,
        "ChangePassword" => t.change_password,
        "UserSave" => t.user_save,
        "UserDelete" => t.user_delete,
        "GroupSave" => t.group_save,
        "GroupDelete" => t.group_delete,
        "AccessSet" => t.access_set,
        "TokenCreate" => t.token_create,
        "TokenDelete" => t.token_delete,
        "ClusterAdd" => t.cluster_add,
        "ClusterChange" => t.cluster_change,
        "ClusterForget" => t.cluster_forget,
        "SchemaAdd" => t.schema_add,
        "SchemaDelete" => t.schema_delete,
        "ProfileSave" => t.profile_save,
        "ProfileDelete" => t.profile_delete,
        "ProfileSetOrder" => t.profile_set_order,
        "StreamCreate" => t.stream_create,
        "StreamUpdate" => t.stream_update,
        "StreamDelete" => t.stream_delete,
        "StreamPurge" => t.stream_purge,
        "ConsumerCreate" => t.consumer_create,
        "ConsumerUpdate" => t.consumer_update,
        "ConsumerDelete" => t.consumer_delete,
        "ConsumerPause" => t.consumer_pause,
        "BucketCreate" => t.bucket_create,
        "BucketUpdate" => t.bucket_update,
        "BucketDelete" => t.bucket_delete,
        "Publish" => t.publish,
        "Request" => t.request,
        "MessageDelete" => t.message_delete,
        "KeyPut" => t.key_put,
        "KeyDelete" => t.key_delete,
        "KeyPurge" => t.key_purge,
        "KeyRestore" => t.key_restore,
        "MessageList" => t.message_list,
        "MessageGet" => t.message_get,
        "KeyHistory" => t.key_history,
        _ => return None,
    })
}

fn action_name(name: &str) -> String {
    action(name).map_or_else(|| name.to_owned(), |text| text.get().to_string())
}

fn kind_name(kind: Option<AuditKind>) -> String {
    let t = translations().kinds;
    match kind {
        None => t.all,
        Some(AuditKind::SignIn) => t.sign_in,
        Some(AuditKind::Access) => t.access,
        Some(AuditKind::Settings) => t.settings,
        Some(AuditKind::Streams) => t.streams,
        Some(AuditKind::Contents) => t.contents,
        Some(AuditKind::Read) => t.read,
    }
    .get()
    .to_string()
}

/// The words of a search, each with the actions that the screen calls so. Tracked for the
/// language.
fn words(search: &str) -> Vec<AuditWord> {
    let words = search.split_whitespace().take(WORDS);
    words
        .map(|word| {
            let lower = word.to_lowercase();
            let called = |name: &&str| action_name(name).to_lowercase().contains(&lower);
            AuditWord {
                text: word.to_owned(),
                also: ACTIONS
                    .iter()
                    .map(|(name, _)| *name)
                    .filter(called)
                    .map(str::to_owned)
                    .collect(),
            }
        })
        .collect()
}

/// The first moment of a day where the user is.
fn start_of(day: SimpleDate) -> Option<Time> {
    parts::parse_time(&day.format_iso())
}

/// The user, with the name of the token where a program did it.
fn who(entry: &AuditEntry) -> String {
    match &entry.token {
        Some(token) => format!("{} · {token}", entry.user),
        None => entry.user.clone(),
    }
}

fn result(entry: &AuditEntry) -> String {
    let t = translations();
    match &entry.error {
        None => t.ok.get().to_string(),
        Some(error) => t.failed(crate::words::shown(error)).get(),
    }
}

/// What the filters above the table hold. `None` inside is a choice too: all of them.
#[derive(Clone, Copy)]
struct Chosen {
    typed: RwSignal<String>,
    search: RwSignal<String>,
    user: RwSignal<Option<String>>,
    cluster: RwSignal<Option<String>>,
    kind: RwSignal<Option<Option<AuditKind>>>,
    program: RwSignal<Option<bool>>,
    days: RwSignal<Option<(SimpleDate, SimpleDate)>>,
    failed: RwSignal<bool>,
}

impl Chosen {
    fn new() -> Self {
        Self {
            typed: signal(String::new()),
            search: signal(String::new()),
            user: signal(Some(String::new())),
            cluster: signal(Some(String::new())),
            kind: signal(Some(None)),
            program: signal(None),
            days: signal(None),
            failed: signal(false),
        }
    }

    fn clear(self) {
        self.typed.set(String::new());
        self.search.set(String::new());
        self.user.set(Some(String::new()));
        self.cluster.set(Some(String::new()));
        self.kind.set(Some(None));
        self.program.set(None);
        self.days.set(None);
        self.failed.set(false);
    }

    /// Tracked.
    fn filter(self) -> AuditFilter {
        let name = |name: Option<String>| name.filter(|name| !name.is_empty());
        let days = self.days.get();
        AuditFilter {
            search: words(&self.search.get()),
            user: name(self.user.get()),
            program: self.program.get(),
            cluster: name(self.cluster.get()),
            kind: self.kind.get().flatten(),
            failed: self.failed.get(),
            from: days.and_then(|(from, _)| start_of(from)),
            // Up to the end of the last day.
            until: days.and_then(|(_, last)| start_of(last.add_days(1))),
        }
    }
}

pub(crate) fn screen(relay: Relay) -> impl View {
    let t = translations();
    // The desktop has one person and no tokens.
    let signs_in = relay.transport_signs_in();
    let chosen = Chosen::new();
    let filter = memo(move || chosen.filter());
    // Where each page before this one began, so that one can go back.
    let begins = signal(Vec::<i64>::new());
    Effect::new(move || {
        filter.with(|_| ());
        begins.set_if_changed(Vec::new());
    });
    let data = load(move || {
        relay.call(AuditPage {
            before: begins.with(|b| b.last().copied()),
            // One more tells whether there is another page.
            limit: ROWS as u32 + 1,
            filter: filter.get(),
        })
    });
    let rows = signal(Vec::<AuditEntry>::new());
    let more = signal(false);
    let answered = signal(false);
    Effect::new(move || {
        if let Some(mut page) = data.value() {
            more.set_if_changed(page.len() > ROWS);
            page.truncate(ROWS);
            rows.set_if_changed(page);
            answered.set_if_changed(true);
        }
    });
    let filtered = memo(move || filter.with(|f| *f != AuditFilter::default()));
    let open = signal(None::<AuditEntry>);

    let refresh = move || {
        // The newest are what is looked for.
        begins.set_if_changed(Vec::new());
        data.refresh();
    };
    let pager = wrap_panel((
        button(t.newer)
            .enabled(move || begins.with(|b| !b.is_empty()))
            .on_click(move || {
                begins.update(|b| {
                    b.pop();
                });
            }),
        button(t.older)
            .enabled(move || more.get() && !data.is_loading())
            .on_click(move || {
                if let Some(last) = rows.with_untracked(|r| r.last().map(|e| e.id)) {
                    begins.update(|b| b.push(last));
                }
            }),
    ))
    .gap(12);
    let kept = move || {
        let count = |kind: AuditKind| monitor_parts::count(relay, u64::from(kind.kept()));
        let t = translations();
        let changes = count(AuditKind::Streams);
        if signs_in {
            t.limits(changes, count(AuditKind::Read), count(AuditKind::SignIn))
                .get()
        } else {
            t.limits_desktop(changes).get()
        }
    };
    page(
        col![
            title_row(
                400.0,
                move || text(t.title).title(),
                move || button(t.refresh).on_click(refresh),
            ),
            text(if signs_in {
                t.subtitle
            } else {
                t.subtitle_desktop
            })
            .muted()
            .wrap(),
            filters(relay, chosen, signs_in, filtered),
            steady(
                data,
                card(inset(entries(rows, open, signs_in, move || {
                    let t = translations();
                    if !answered.get() {
                        t.loading
                    } else if filtered.get() {
                        t.no_match
                    } else {
                        t.empty
                    }
                    .get()
                    .to_string()
                })))
                .padding(Insets::uniform(0.0)),
            ),
            pager,
            show(
                move || data.error().is_some(),
                info_bar(move || data.error().unwrap_or_default())
                    .title(t.error)
                    .danger(),
            ),
            text(kept).caption().muted().wrap(),
            details(open),
        ]
        .gap(16)
        .stretch(),
    )
}

fn filters(
    relay: Relay,
    chosen: Chosen,
    signs_in: bool,
    filtered: sagui::prelude::Memo<bool>,
) -> impl View {
    let t = translations();
    let apply = debounce(Duration::from_millis(300), move || {
        chosen.search.set_if_changed(chosen.typed.get_untracked());
    });
    let names = load(move || relay.call(AuditNamesGet {}));
    let with_all = |mut names: Vec<String>| {
        names.insert(0, String::new());
        names
    };
    let users = memo(move || with_all(names.value().unwrap_or_default().users));
    let clusters = memo(move || with_all(names.value().unwrap_or_default().clusters));
    let or = |all: sagui_i18n::Text| {
        move |name: &String| {
            if name.is_empty() {
                all.get().to_string()
            } else {
                name.clone()
            }
        }
    };
    let kinds: Vec<Option<AuditKind>> = std::iter::once(None)
        .chain(AuditKind::ALL.into_iter().map(Some))
        .filter(|kind| {
            use AuditKind::*;
            signs_in || !matches!(kind, Some(SignIn | Access | Read))
        })
        .collect();
    let today = SimpleDate::today();
    let mut all: Vec<AnyView> = vec![
        text_box(chosen.typed)
            .label(t.search)
            .placeholder(t.search_hint)
            .clearable(true)
            .on_change(move |_| apply.call())
            .width(260.0)
            .boxed(),
        select(kinds, |kind| *kind)
            .format_label(|kind| kind_name(*kind))
            .field_label(t.kind)
            .selected(chosen.kind)
            .width(230.0)
            .boxed(),
        select(clusters, |name: &String| name.clone())
            .format_label(or(t.all_clusters))
            .field_label(t.cluster)
            .selected(chosen.cluster)
            .width(180.0)
            .boxed(),
    ];
    if signs_in {
        all.push(
            select(users, |name: &String| name.clone())
                .format_label(or(t.everybody))
                .field_label(t.user)
                .selected(chosen.user)
                .width(180.0)
                .boxed(),
        );
        all.push(
            segmented([None, Some(false), Some(true)], chosen.program)
                .format_label(move |program| {
                    match program {
                        None => t.anyone,
                        Some(false) => t.person,
                        Some(true) => t.program,
                    }
                    .get()
                    .to_string()
                })
                .accessible_label(t.who)
                .boxed(),
        );
    }
    all.push(
        date_range_picker(chosen.days)
            .label(t.period)
            .placeholder(t.any_day)
            .clearable()
            .max(today)
            .presets([
                (t.today, (today, today)),
                (t.week, (today.add_days(-6), today)),
                (t.month, (today.add_days(-29), today)),
            ])
            .width(260.0)
            .boxed(),
    );
    all.push(checkbox(t.failed_only, chosen.failed).boxed());
    all.push(
        show(
            move || filtered.get(),
            button(t.clear).on_click(move || chosen.clear()),
        )
        .boxed(),
    );
    wrap_panel(all).gap(12).align_controls()
}

fn entries(
    rows: RwSignal<Vec<AuditEntry>>,
    open: RwSignal<Option<AuditEntry>>,
    signs_in: bool,
    empty: impl Fn() -> String + Clone + 'static,
) -> impl View {
    let t = translations();
    let mut columns = vec![
        Column::computed(t.time, |e: &AuditEntry| parts::date_time(e.at))
            .id("time")
            .width(190.0),
        Column::computed(t.action, |e: &AuditEntry| action_name(&e.action))
            .id("action")
            .min_width(120.0)
            .flex(1.2),
        Column::text(t.target, |e: &AuditEntry| &e.target)
            .id("target")
            .flex(1.6)
            .hide_below(620),
        Column::text(t.cluster, |e: &AuditEntry| &e.cluster)
            .id("cluster")
            .width(120.0)
            .hide_below(820),
        Column::computed(t.result, result)
            .id("result")
            .flex(1.0)
            .hide_below(720),
    ];
    if signs_in {
        let user = Column::computed(t.user, who)
            .id("user")
            .flex(1.0)
            .hide_below(520);
        columns.insert(1, user);
    }
    table(rows, |e: &AuditEntry| e.id)
        .columns(columns)
        .format_label(|e: &AuditEntry| format!("{} {}", action_name(&e.action), e.target))
        .row_lines()
        .max_rows(ROWS)
        .frameless()
        .edge_padding(7.0)
        .corner_radii(CARD_END)
        .cell_padding(10.0)
        .empty(move || text(empty.clone()).muted())
        .on_activate(move |id| {
            let entry = rows.with_untracked(|r| r.iter().find(|e| e.id == id).cloned());
            open.set(entry);
        })
        .activate_on_click()
        .accessible_label(t.title)
}

/// All of one entry: a narrow table has no room for it, and a long error in none.
fn details(open: RwSignal<Option<AuditEntry>>) -> impl View {
    let t = translations();
    let shown = Binding::new(
        move || open.with(Option::is_some),
        move |shown: bool| {
            if !shown {
                open.set(None);
            }
        },
    );
    dialog(shown, move || {
        let t = translations();
        let line = |name: sagui_i18n::Text, value: Box<dyn Fn(&AuditEntry) -> String>| {
            let value = move || open.with(|e| e.as_ref().map(&value).unwrap_or_default());
            col![
                text(name).caption().muted(),
                text(value).wrap().selectable(true),
            ]
            .gap(2)
            .boxed()
        };
        let or_none = |value: &str| {
            if value.is_empty() {
                translations().none.get().to_string()
            } else {
                value.to_owned()
            }
        };
        let entry = open.get_untracked();
        let token = entry.as_ref().is_some_and(|e| e.token.is_some());
        let mut lines = vec![
            line(t.action, Box::new(|e| action_name(&e.action))),
            line(t.time, Box::new(|e| parts::date_time(e.at))),
            line(t.user, Box::new(|e| e.user.clone())),
        ];
        if token {
            lines.push(line(
                t.token,
                Box::new(|e| e.token.clone().unwrap_or_default()),
            ));
        }
        lines.extend([
            line(t.cluster, Box::new(move |e| or_none(&e.cluster))),
            line(t.target, Box::new(move |e| or_none(&e.target))),
            line(t.result, Box::new(result)),
            line(t.name_of_action, Box::new(|e| e.action.clone())),
            dialog_buttons((button(t.close).primary().on_click(move || open.set(None)),)).boxed(),
        ]);
        vstack(lines).gap(12).stretch()
    })
    .title(t.details)
    .width(480.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_has_words() {
        for (name, _) in ACTIONS {
            assert!(action(name).is_some(), "{name}");
        }
        assert_eq!(action_name("Fly"), "Fly");
    }

    #[test]
    fn a_word_finds_what_the_screen_calls_so() {
        let found = words("purge  ORDERS");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].also, ["StreamPurge"]);
        assert_eq!((&*found[1].text, found[1].also.len()), ("ORDERS", 0));
    }
}
