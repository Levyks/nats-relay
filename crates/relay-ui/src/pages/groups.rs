//! Groups of users, which get access to clusters together.

use crate::{Relay, parts};
use relay_api::access::{
    Group, GroupDelete, GroupId, GroupList, GroupSave, User, UserId, UserList,
};
use sagui::prelude::*;

sagui_i18n::load! {
    en: "locales/groups/en.toml",
    pt_br: "locales/groups/pt-BR.toml",
}

/// What the dialog edits.
#[derive(Clone, Copy)]
struct Draft {
    /// `Some(None)` is a new group; `None` closes the dialog.
    open: RwSignal<Option<Option<GroupId>>>,
    name: RwSignal<String>,
    members: RwSignal<Vec<UserId>>,
    deleting: RwSignal<bool>,
}

impl Draft {
    fn show(self, group: Option<&Group>) {
        self.name
            .set(group.map_or_else(String::new, |g| g.name.clone()));
        self.members
            .set(group.map_or_else(Vec::new, |g| g.members.clone()));
        self.deleting.set(false);
        self.open.set(Some(group.map(|g| g.id)));
    }
}

/// The names of the members, as far as they are known.
fn names(group: &Group, users: &[User]) -> String {
    let inside: Vec<_> = users
        .iter()
        .filter(|user| group.members.contains(&user.id))
        .map(|user| user.name.as_str())
        .collect();
    if inside.is_empty() {
        translations().nobody.get()
    } else {
        inside.join(", ")
    }
}

pub(crate) fn list(relay: Relay) -> impl View {
    let t = translations();
    if !relay.transport_signs_in() {
        return parts::page(empty_state(t.title).description(t.none)).boxed();
    }
    let groups = load(move || relay.call(GroupList {}));
    let users = load(move || relay.call(UserList {}));
    let draft = Draft {
        open: signal(None),
        name: signal(String::new()),
        members: signal(Vec::new()),
        deleting: signal(false),
    };
    let rows = signal(Vec::<Group>::new());
    let people = signal(Vec::<User>::new());
    Effect::new(move || {
        if let Some(all) = groups.value() {
            rows.set_if_changed(all);
        }
    });
    Effect::new(move || {
        if let Some(all) = users.value() {
            people.set_if_changed(all);
        }
    });
    let edit = move |id: i64| {
        let group = rows.with_untracked(|all| all.iter().find(|g| g.id.0 == id).cloned());
        if let Some(group) = group {
            draft.show(Some(&group));
        }
    };
    let table = table(rows, |g: &Group| g.id)
        .columns([
            Column::text(t.name, |g: &Group| &g.name).id("name").flex(2),
            Column::computed(t.members, move |g: &Group| {
                people.with(|people| names(g, people))
            })
            .id("members")
            .flex(3)
            .hide_below(480.0),
            Column::view("", move |row: Row<Group>| {
                button(translations().edit).on_click(move || edit(row.with(|g| g.id.0)))
            })
            .id("edit")
            .width(110),
        ])
        .max_rows(20)
        .on_activate(move |id: GroupId| edit(id.0))
        .empty(move || {
            text(move || {
                if groups.value().is_some() {
                    translations().empty.get()
                } else {
                    String::new()
                }
            })
            .muted()
        })
        .accessible_label(move || translations().title.get());
    let title = move || {
        let t = translations();
        col![text(t.title).title(), text(t.subtitle).muted().wrap()].gap(4)
    };
    let add = move || {
        button(translations().add)
            .primary()
            .on_click(move || draft.show(None))
    };
    let failed = move || groups.error().or_else(|| users.error());
    let content = col![
        parts::title_row(420.0, title, add),
        show(
            move || failed().is_some(),
            info_bar(move || failed().unwrap_or_default()).danger(),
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
        move || editor(relay, draft, groups, people),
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

fn editor(
    relay: Relay,
    draft: Draft,
    groups: Load<Vec<Group>>,
    people: RwSignal<Vec<User>>,
) -> impl View {
    let t = translations();
    let id = draft.open.get_untracked().flatten();
    let done = move |said: String| {
        draft.open.set(None);
        groups.refresh();
        relay.toasts.success(said);
    };
    let save = task(move |op: GroupSave| relay.call(op))
        .on_success(move |_| done(translations().saved.get()));
    let delete = task(move |id: GroupId| relay.call(GroupDelete { id }))
        .on_success(move |()| done(translations().deleted.get()));
    let why = move || save.error().or_else(|| delete.error());
    let form = form![
        text_input(draft.name).label(t.name).validate(|v| {
            (!v.trim().is_empty())
                .then_some(())
                .ok_or(translations().missing_name.get())
        }),
        select(people, |user: &User| user.id)
            .label(|user| &user.name)
            .field_label(t.members)
            .placeholder(t.choose)
            .search()
            .max_chip_rows(4)
            .selected_many(draft.members),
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
        save.run(GroupSave {
            id,
            name: draft.name.get_untracked(),
            members: draft.members.get_untracked(),
        });
    });
    let mut all = vec![form.boxed()];
    all.extend(id.map(|id| {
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
        .boxed()
    }));
    vstack(all).gap(16).stretch()
}
