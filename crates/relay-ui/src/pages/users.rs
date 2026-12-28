//! Who may sign in, and what was done through Relay.

use crate::{Relay, parts};
use relay_api::access::{AuditEntry, AuditPage, User, UserDelete, UserId, UserList, UserSave};
use sagui::prelude::*;

sagui_i18n::load! {
    en: "locales/users/en.toml",
    pt_br: "locales/users/pt-BR.toml",
}

/// Entries of the audit log asked for at once.
const PAGE: u32 = 100;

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
    ldap: RwSignal<bool>,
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
        self.ldap.set(user.is_some_and(|u| u.ldap));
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
        ldap: signal(false),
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
            Column::computed(t.account, |u: &User| {
                let t = translations();
                if u.ldap {
                    t.by_ldap.get()
                } else {
                    t.by_password.get()
                }
            })
            .id("account")
            .hide_below(720.0),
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
    // Without a directory, only who has it already can keep or lose it.
    let known = relay
        .me
        .with_untracked(|me| me.as_ref().is_some_and(|me| me.ldap));
    let was = draft.ldap.get_untracked();
    let mut who = vec![
        text_input(draft.name)
            .label(t.name)
            .validate(|v| {
                (!v.trim().is_empty())
                    .then_some(())
                    .ok_or(translations().missing_name.get())
            })
            .boxed(),
    ];
    if known || was {
        who.push(parts::ticked(checkbox(t.ldap_box, draft.ldap), t.ldap_hint).boxed());
    }
    // Whoever leaves LDAP needs a password here.
    let keeps = id.is_some() && !was;
    let hint = if keeps {
        t.password_keep
    } else {
        t.password_new
    };
    who.push(
        show(
            move || !draft.ldap.get(),
            password_input(draft.password)
                .label(t.password)
                .hint(hint)
                .validate(move |v| {
                    let fine = draft.ldap.get_untracked()
                        || (keeps && v.is_empty())
                        || v.chars().count() >= 8;
                    fine.then_some(()).ok_or(translations().short.get())
                }),
        )
        .boxed(),
    );
    let form = form![
        vstack(who).gap(12).stretch(),
        parts::ticked(checkbox(t.admin_box, draft.admin), t.admin_hint),
        parts::ticked(checkbox(t.adds_box, draft.adds), t.adds_hint),
        parts::ticked(checkbox(t.disabled_box, draft.disabled), t.disabled_hint),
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
        let ldap = draft.ldap.get_untracked();
        save.run(UserSave {
            id,
            name: draft.name.get_untracked(),
            password: (!ldap && !password.is_empty()).then_some(password),
            admin: draft.admin.get_untracked(),
            can_add_clusters: draft.adds.get_untracked(),
            disabled: draft.disabled.get_untracked(),
            ldap,
        });
    });
    // Nobody deletes themselves.
    let removal = id.filter(|id| Some(*id) != me).map(|id| {
        parts::removal(
            draft.deleting,
            parts::Removal {
                button: t.delete,
                title: t.delete_title(draft.name.get_untracked()).get(),
                text: t.delete_text,
                confirm: t.delete_confirm,
                cancel: t.cancel,
            },
            move || delete.busy(),
            move || delete.run(id),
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
        Column::computed(t.audit.time, |e: &AuditEntry| parts::date_time(e.at))
            .id("time")
            .width(200),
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
            // With the name of the token where a program did it.
            Column::computed(t.audit.user, |e: &AuditEntry| match &e.token {
                Some(token) => format!("{} · {token}", e.user),
                None => e.user.clone(),
            })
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
            ]
            .gap(8)
            .stretch()
            .dock_top(),
            col![
                show(move || fetch.error().is_some(), failed),
                row![show(move || more.get(), older)],
            ]
            .gap(8)
            .stretch()
            .dock_bottom(),
            log,
        ]
        .spacing(12),
    )
    .padding(Insets::uniform_xy(28.0, 24.0))
}
