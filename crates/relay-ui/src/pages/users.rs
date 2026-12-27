//! Who may sign in, and what was done through Relay.

use crate::{Relay, parts};
use relay_api::Time;
use relay_api::access::{AuditEntry, AuditPage, User, UserDelete, UserId, UserList, UserSave};
use sagui::prelude::*;

sagui_i18n::load! {
    en: "locales/users/en.toml",
    pt_br: "locales/users/pt-BR.toml",
}

/// Entries of the audit log asked for at once.
const PAGE: u32 = 100;

/// The day and the time, in UTC.
fn utc(time: Time) -> String {
    let seconds = time.0.div_euclid(1000);
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Days to a date of the Gregorian calendar, after Howard Hinnant.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

fn role(user: &User) -> String {
    let t = translations();
    if user.admin {
        t.administrator.get()
    } else if user.can_add_clusters {
        t.adds_clusters.get()
    } else {
        t.member.get()
    }
}

/// What the dialog edits.
#[derive(Clone, Copy)]
struct Draft {
    /// `Some(None)` is a new user; `None` closes the dialog.
    open: RwSignal<Option<Option<UserId>>>,
    name: RwSignal<String>,
    password: RwSignal<String>,
    admin: RwSignal<bool>,
    adds: RwSignal<bool>,
    disabled: RwSignal<bool>,
    deleting: RwSignal<bool>,
}

impl Draft {
    fn show(self, user: Option<&User>) {
        self.name
            .set(user.map_or_else(String::new, |u| u.name.clone()));
        self.password.set(String::new());
        self.admin.set(user.is_some_and(|u| u.admin));
        self.adds.set(user.is_some_and(|u| u.can_add_clusters));
        self.disabled.set(user.is_some_and(|u| u.disabled));
        self.deleting.set(false);
        self.open.set(Some(user.map(|u| u.id)));
    }
}

pub(crate) fn list(relay: Relay) -> impl View {
    let t = translations();
    if !relay.transport_signs_in() {
        return parts::page(empty_state(t.title).description(t.none)).boxed();
    }
    let users = load(move || relay.call(UserList {}));
    let draft = Draft {
        open: signal(None),
        name: signal(String::new()),
        password: signal(String::new()),
        admin: signal(false),
        adds: signal(false),
        disabled: signal(false),
        deleting: signal(false),
    };
    let me = move || {
        relay
            .me
            .with(|me| me.as_ref().and_then(|m| m.user.as_ref().map(|u| u.id)))
    };
    let title = move || text(translations().title).title();
    let add = move || {
        button(translations().add)
            .primary()
            .on_click(move || draft.show(None))
    };
    let rows = signal(Vec::<User>::new());
    Effect::new(move || {
        if let Some(all) = users.value() {
            rows.set_if_changed(all);
        }
    });
    let edit = move |id: i64| {
        let user = rows.with_untracked(|all| all.iter().find(|u| u.id.0 == id).cloned());
        if let Some(user) = user {
            draft.show(Some(&user));
        }
    };
    let table = table(rows, |u: &User| u.id)
        .columns([
            Column::text(t.name, |u: &User| &u.name).id("name").flex(2),
            Column::computed(t.role, role)
                .id("role")
                .flex(2)
                .hide_below(560.0),
            Column::computed(t.state, |u: &User| {
                let t = translations();
                if u.disabled {
                    t.disabled.get()
                } else {
                    t.active.get()
                }
            })
            .id("state"),
            Column::view("", move |row: Row<User>| {
                button(translations().edit).on_click(move || edit(row.with(|u| u.id.0)))
            })
            .id("edit")
            .width(110),
        ])
        .max_rows(20)
        .on_activate(move |id: UserId| edit(id.0))
        .accessible_label(move || translations().title.get());
    let content = col![
        parts::title_row(420.0, title, add),
        show(
            move || users.error().is_some(),
            info_bar(move || users.error().unwrap_or_default()).danger(),
        ),
        table,
    ]
    .gap(16)
    .stretch();
    let editor = dialog(
        Binding::new(
            move || draft.open.with(Option::is_some),
            move |open| {
                if !open {
                    draft.open.set(None);
                }
            },
        ),
        move || editor(relay, draft, users, me()),
    )
    .title(move || {
        let t = translations();
        match draft.open.get() {
            Some(Some(_)) => t.edit_title.get(),
            _ => t.new_title.get(),
        }
    })
    .width(440.0);
    stack![parts::page(content), editor].boxed()
}

/// A box to tick, with what it means under it, where it can wrap.
fn ticked(name: sagui_i18n::Text, hint: sagui_i18n::Text, value: RwSignal<bool>) -> impl View {
    col![checkbox(name, value), text(hint).caption().muted().wrap()]
        .gap(2)
        .stretch()
}

fn editor(relay: Relay, draft: Draft, users: Load<Vec<User>>, me: Option<UserId>) -> impl View {
    let t = translations();
    let id = draft.open.get_untracked().flatten();
    let done = move |said: String| {
        draft.open.set(None);
        draft.password.set(String::new());
        users.refresh();
        relay.toasts.success(said);
    };
    let save = task(move |op: UserSave| relay.call(op))
        .on_success(move |_| done(translations().saved.get()));
    let delete = task(move |id: UserId| relay.call(UserDelete { id }))
        .on_success(move |()| done(translations().deleted.get()));
    let why = move || save.error().or_else(|| delete.error());
    let hint = if id.is_some() {
        t.password_keep
    } else {
        t.password_new
    };
    let form = form![
        text_input(draft.name).label(t.name).validate(|v| {
            (!v.trim().is_empty())
                .then_some(())
                .ok_or(translations().missing_name.get())
        }),
        password_input(draft.password)
            .label(t.password)
            .hint(hint)
            .validate(move |v| {
                let empty_keeps = id.is_some() && v.is_empty();
                (empty_keeps || v.chars().count() >= 8)
                    .then_some(())
                    .ok_or(translations().short.get())
            }),
        ticked(t.admin_box, t.admin_hint, draft.admin),
        ticked(t.adds_box, t.adds_hint, draft.adds),
        ticked(t.disabled_box, t.disabled_hint, draft.disabled),
        show(
            move || why().is_some(),
            info_bar(move || why().unwrap_or_default()).danger(),
        ),
        dialog_buttons((
            button(t.cancel).on_click(move || draft.open.set(None)),
            submit_button(t.save).busy(move || save.busy()),
        )),
    ]
    .on_submit(move || {
        let password = draft.password.get_untracked();
        save.run(UserSave {
            id,
            name: draft.name.get_untracked(),
            password: (!password.is_empty()).then_some(password),
            admin: draft.admin.get_untracked(),
            can_add_clusters: draft.adds.get_untracked(),
            disabled: draft.disabled.get_untracked(),
        });
    });
    // Nobody deletes themselves.
    let removal = id.filter(|id| Some(*id) != me).map(|id| {
        either(
            move || draft.deleting.get(),
            col![
                text(move || translations()
                    .delete_title(draft.name.get_untracked())
                    .get())
                .bold()
                .wrap(),
                text(t.delete_text).wrap(),
                row![
                    button(t.delete_confirm)
                        .danger()
                        .busy(move || delete.busy())
                        .on_click(move || delete.run(id)),
                    button(t.cancel).on_click(move || draft.deleting.set(false)),
                ]
                .gap(8),
            ]
            .gap(8)
            .stretch(),
            row![button(t.delete).on_click(move || draft.deleting.set(true))],
        )
    });
    let mut parts = vec![form.boxed()];
    parts.extend(removal.map(|view| view.boxed()));
    vstack(parts).gap(16).stretch()
}

pub(crate) fn audit(relay: Relay) -> impl View {
    let t = translations();
    let rows = signal(Vec::<AuditEntry>::new());
    let more = signal(false);
    let first = signal(true);
    let fetch = task(move |before: Option<i64>| {
        relay.call(AuditPage {
            before,
            limit: PAGE,
        })
    })
    .on_success(move |page: Vec<AuditEntry>| {
        more.set(page.len() == PAGE as usize);
        first.set(false);
        rows.update(|rows| rows.extend(page));
    });
    fetch.run(None);
    // The desktop has one person, so a column of users would say nothing.
    let signs_in = relay.transport_signs_in();
    let mut columns = vec![
        Column::computed(t.audit.time, |e: &AuditEntry| utc(e.at))
            .id("time")
            .width(170),
        Column::text(t.audit.action, |e: &AuditEntry| &e.action).id("action"),
        Column::text(t.audit.cluster, |e: &AuditEntry| &e.cluster)
            .id("cluster")
            .hide_below(520.0),
        Column::text(t.audit.target, |e: &AuditEntry| &e.target)
            .id("target")
            .flex(2)
            .hide_below(680.0),
        Column::computed(t.audit.result, |e: &AuditEntry| match &e.error {
            None => translations().audit.ok.get(),
            Some(error) => translations().audit.failed(error.clone()).get(),
        })
        .id("result")
        .flex(2),
    ];
    if signs_in {
        columns.insert(
            1,
            Column::text(t.audit.user, |e: &AuditEntry| &e.user)
                .id("user")
                .hide_below(420.0),
        );
    }
    let log = table(rows, |e: &AuditEntry| e.id)
        .columns(columns)
        .empty(move || {
            text(move || {
                let t = translations().audit;
                if fetch.busy() {
                    t.loading.get()
                } else if fetch.error().is_some() {
                    String::new()
                } else {
                    t.empty.get()
                }
            })
            .muted()
        })
        .accessible_label(move || translations().audit.title.get())
        .flex(1);
    let failed = row![
        info_bar(move || fetch.error().unwrap_or_default()).danger(),
        button(t.audit.retry).on_click(move || {
            let before = rows.with_untracked(|r| r.last().map(|e| e.id));
            fetch.run(before);
        }),
    ]
    .gap(8);
    let older = button(t.audit.older)
        .busy(move || fetch.busy())
        .on_click(move || fetch.run(rows.with_untracked(|r| r.last().map(|e| e.id))));
    border(
        dock![
            col![
                text(t.audit.title).title(),
                text(t.audit.subtitle).muted().wrap(),
                show(move || fetch.error().is_some(), failed),
            ]
            .gap(8)
            .stretch()
            .dock_top(),
            row![show(move || more.get(), older)].dock_bottom(),
            log,
        ]
        .spacing(12),
    )
    .padding(Insets::uniform_xy(28.0, 24.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_reads_as_its_date() {
        assert_eq!(utc(Time(0)), "1970-01-01 00:00:00");
        assert_eq!(utc(Time(951_827_696_000)), "2000-02-29 12:34:56");
        assert_eq!(utc(Time(1_798_329_599_000)), "2026-12-26 23:59:59");
    }
}
