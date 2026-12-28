//! Who may use a cluster, and how. Only where people sign in.

use crate::{Relay, parts};
use relay_api::access::{Access, AccessList, AccessNames, AccessSet, Holder};
use relay_api::{ClusterId, Right, Rights};
use sagui::prelude::*;
use sagui_icons as icons;

sagui_i18n::load! {
    en: "locales/access/en.toml",
    pt_br: "locales/access/pt-BR.toml",
}

/// The usual choices, each with more than the one before.
const USUAL: [Rights; 6] = [
    Rights::LOOK,
    Rights::READ,
    Rights::WRITE,
    Rights::OPERATE,
    Rights::MANAGE,
    Rights::ALL,
];

/// What one has with these rights, in a word.
pub(super) fn role(rights: Rights) -> sagui_i18n::Text {
    let t = translations();
    match USUAL.iter().position(|usual| *usual == rights) {
        Some(0) => t.look,
        Some(1) => t.reader,
        Some(2) => t.writer,
        Some(3) => t.operator,
        Some(4) => t.manager,
        Some(_) => t.owner,
        None => t.custom,
    }
}

pub(in crate::pages) fn words(right: Right) -> (sagui_i18n::Text, sagui_i18n::Text) {
    let t = translations();
    match right {
        Right::View => (t.view.name, t.view.hint),
        Right::Read => (t.read.name, t.read.hint),
        Right::Publish => (t.publish.name, t.publish.hint),
        Right::Keys => (t.keys.name, t.keys.hint),
        Right::Consumers => (t.consumers.name, t.consumers.hint),
        Right::Streams => (t.streams.name, t.streams.hint),
        Right::Delete => (t.delete.name, t.delete.hint),
        Right::Configure => (t.configure.name, t.configure.hint),
    }
}

/// What the dialog edits.
#[derive(Clone, Copy)]
struct Draft {
    /// `Some(None)` gives access to somebody new; `None` closes the dialog.
    open: RwSignal<Option<Option<Access>>>,
    holder: RwSignal<Option<Holder>>,
    rights: RwSignal<Rights>,
}

impl Draft {
    fn show(self, access: Option<Access>) {
        self.holder.set(access.as_ref().map(|a| a.holder));
        self.rights
            .set(access.as_ref().map_or(Rights::READ, |a| a.rights));
        self.open.set(Some(access));
    }
}

/// A choice of the list of roles. Every mix that is not a usual one is the same.
fn choice(rights: Rights) -> usize {
    let place = USUAL.iter().position(|usual| *usual == rights);
    place.unwrap_or(USUAL.len())
}

pub(super) fn access(relay: Relay, cluster: ClusterId) -> impl View {
    let t = translations();
    let given = load(move || relay.call(AccessList { cluster }));
    let names = load(move || relay.call(AccessNames { cluster }));
    let draft = Draft {
        open: signal(None),
        holder: signal(None),
        rights: signal(Rights::READ),
    };
    let set = task(move |(holder, rights): (Holder, Option<Rights>)| {
        relay.call(AccessSet {
            cluster,
            holder,
            rights,
        })
    })
    .on_success(move |()| {
        draft.open.set(None);
        given.refresh();
    })
    .on_error(move |error| {
        relay.toasts.danger(error);
        // Shows what still holds.
        given.refresh();
    });
    let rows = given.view(move |given: Vec<Access>| {
        if given.is_empty() {
            return text(translations().nobody).muted().wrap().boxed();
        }
        let rows: Vec<AnyView> = given
            .into_iter()
            .map(|access| {
                let t = translations();
                let (holder, name) = (access.holder, access.name.clone());
                let picture = match holder {
                    Holder::Group(_) => icon(icons::USERS),
                    Holder::User(_) => icon(icons::USER),
                };
                let said = access.rights.iter().map(|right| words(right).0.get());
                let said = match access.rights {
                    // The word says it already.
                    rights if choice(rights) < USUAL.len() => String::new(),
                    _ => said.collect::<Vec<_>>().join(", "),
                };
                let custom = !said.is_empty();
                row![
                    picture.size(18.0),
                    col![
                        text(name.clone()).wrap(),
                        show(move || custom, text(said).caption().muted().wrap()),
                    ]
                    .stretch()
                    .flex(1),
                    badge(role(access.rights)),
                    icon_button(icons::PENCIL, t.edit(name.clone()))
                        .quiet()
                        .on_click(move || draft.show(Some(access.clone()))),
                    icon_button(icons::X, t.remove(name))
                        .quiet()
                        .on_click(move || set.run((holder, None))),
                ]
                .gap(8)
                .align(Alignment::Center)
                .boxed()
            })
            .collect();
        vstack(rows).gap(8).stretch().boxed()
    });
    let others = memo(move || {
        let have: Vec<Holder> = given
            .value()
            .unwrap_or_default()
            .iter()
            .map(|access| access.holder)
            .collect();
        let mut names = names.value().unwrap_or_default();
        names.retain(|(holder, _)| !have.contains(holder));
        names
    });
    let editor = dialog(
        Binding::new(
            move || draft.open.with(Option::is_some),
            move |open| {
                if !open {
                    draft.open.set(None);
                }
            },
        ),
        move || editor(draft, others, set),
    )
    .title(move || {
        let t = translations();
        match draft.open.get().flatten() {
            Some(access) => t.edit_title(access.name).get(),
            None => t.give_title.get(),
        }
    })
    .width(480.0);
    card(
        col![
            text(t.title).heading(),
            text(t.text).muted().wrap(),
            rows,
            row![
                button(t.give)
                    .icon(icons::PLUS)
                    .on_click(move || draft.show(None))
            ],
            editor,
        ]
        .gap(12)
        .stretch(),
    )
}

fn editor(
    draft: Draft,
    others: Memo<Vec<(Holder, String)>>,
    set: Action<(Holder, Option<Rights>), ()>,
) -> impl View {
    let t = translations();
    let new = draft.open.get_untracked().flatten().is_none();
    let who = new.then(|| {
        select(others, |(holder, _)| *holder)
            .label(|(_, name)| name)
            .group_by(|(holder, _)| {
                let t = translations();
                match holder {
                    Holder::Group(_) => t.groups.get(),
                    Holder::User(_) => t.users.get(),
                }
            })
            .field_label(t.who)
            .placeholder(t.choose)
            .search()
            .selected(draft.holder)
            .boxed()
    });
    let role_of = select((0..=USUAL.len()).collect::<Vec<_>>(), |place| *place)
        .format_label(|place| {
            let rights = USUAL.get(*place).copied();
            rights.map_or(translations().custom, role).get()
        })
        // It is what the boxes make, and nothing to choose.
        .disabled_if(|place| *place == USUAL.len())
        .field_label(t.role)
        .selected(Binding::new(
            move || Some(choice(draft.rights.get())),
            move |place: Option<usize>| {
                if let Some(rights) = place.and_then(|place| USUAL.get(place)) {
                    draft.rights.set(*rights);
                }
            },
        ));
    let boxes: Vec<AnyView> = Right::ALL
        .into_iter()
        .map(|right| {
            let (name, hint) = words(right);
            let ticked = Binding::new(
                move || draft.rights.with(|rights| rights.has(right)),
                move |ticked: bool| {
                    let rights = draft.rights.get_untracked();
                    draft.rights.set(match (ticked, right) {
                        (true, _) => rights.and(Rights::of(&[right])).complete(),
                        // Without it, what it brought along can be taken away too.
                        (false, _) => rights.without(right).complete(),
                    });
                },
            );
            // Looking goes with everything, and owning includes everything.
            let free = move || match right {
                Right::View => false,
                Right::Configure => true,
                _ => draft.rights.with(|rights| !rights.has(Right::Configure)),
            };
            parts::ticked(checkbox(name, ticked).enabled(free), hint).boxed()
        })
        .collect();
    let mut all: Vec<AnyView> = who.into_iter().collect();
    all.push(role_of.boxed());
    all.push(vstack(boxes).gap(10).stretch().boxed());
    all.push(
        dialog_buttons((
            button(t.cancel).on_click(move || draft.open.set(None)),
            button(t.save)
                .primary()
                .enabled(move || draft.holder.with(Option::is_some))
                .busy(move || set.busy())
                .on_click(move || {
                    if let Some(holder) = draft.holder.get_untracked() {
                        set.run((holder, Some(draft.rights.get_untracked())));
                    }
                }),
        ))
        .boxed(),
    );
    vstack(all).gap(16).stretch()
}
