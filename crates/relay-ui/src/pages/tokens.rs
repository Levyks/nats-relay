//! Access tokens: what a script or an AI shows to Relay's web server instead of
//! signing in. A section of the settings, only where people sign in.

use crate::monitor_parts::now;
use crate::pages::clusters::words;
use crate::words::{self as said, Failed};
use crate::{Relay, parts};
use relay_api::access::{
    TOKEN_DAYS, TOKEN_RIGHTS, Token, TokenCreate, TokenDelete, TokenId, TokenList,
};
use relay_api::{ClusterId, Right, Rights};
use sagui::prelude::*;
use sagui_icons as icons;
use std::collections::BTreeMap;

sagui_i18n::load! {
    en: "locales/tokens/en.toml",
    pt_br: "locales/tokens/pt-BR.toml",
}

/// The lives offered, the longest being the longest there is.
const LIVES: [u32; 4] = [7, 30, 90, TOKEN_DAYS];
const LIFE: u32 = 90;
/// The longest name the backend takes.
const NAME: usize = 64;

/// What a token may get on one cluster, which is what its maker has there.
#[derive(Debug, Clone, PartialEq)]
struct Offered {
    id: ClusterId,
    name: String,
    read_only: bool,
    rights: Rights,
}

/// What the form of a new token holds.
#[derive(Clone, Copy)]
struct Draft {
    open: RwSignal<bool>,
    name: RwSignal<String>,
    days: RwSignal<u32>,
    chosen: RwSignal<BTreeMap<ClusterId, Rights>>,
    failed: RwSignal<Option<Failed>>,
}

impl Draft {
    fn show(self) {
        batch(|| {
            self.name.set(String::new());
            self.days.set(LIFE);
            self.chosen.set(BTreeMap::new());
            self.failed.set(None);
            self.open.set(true);
        });
    }
}

pub(super) fn section(relay: Relay) -> impl View {
    let t = translations();
    let everybody = signal(false);
    let tokens = load(move || {
        relay.call(TokenList {
            everybody: everybody.get(),
        })
    });
    let draft = Draft {
        open: signal(false),
        name: signal(String::new()),
        days: signal(LIFE),
        chosen: signal(BTreeMap::new()),
        failed: signal(None),
    };
    // The token itself, only while its dialog is open. It is shown once.
    let made = signal(None::<String>);
    // Out here, so that the token of a slow answer is still shown.
    let create = said::tell(task(move |op: TokenCreate| relay.call(op)), draft.failed).on_success(
        move |token: String| {
            batch(|| {
                draft.open.set(false);
                made.set(Some(token));
            });
            tokens.refresh();
        },
    );
    let asking = signal(false);
    let doomed = signal(None::<Token>);
    let ask = move |token: Token| {
        doomed.set(Some(token));
        asking.set(true);
    };
    let list = dyn_view(
        move || tokens.value(),
        move |value: &Option<Vec<Token>>| match value {
            None => spacer().boxed(),
            Some(all) => rows(all, everybody.get_untracked(), ask),
        },
    );
    let scope = show(
        move || relay.is_admin(),
        row![
            segmented([false, true], everybody)
                .format_label(|everybody| {
                    let t = translations();
                    match everybody {
                        true => t.everybody,
                        false => t.mine,
                    }
                    .get()
                })
                .accessible_label(t.whose)
        ],
    );
    let form = dialog(draft.open, move || form(relay, draft, create))
        .title(t.new_title)
        .width(480.0)
        // What is on its way would be lost.
        .on_close_request(move || !create.busy());
    let shown = dialog(
        Binding::new(
            move || made.with(Option::is_some),
            move |open| {
                if !open {
                    made.set(None);
                }
            },
        ),
        move || once(relay, made),
    )
    .title(t.made_title)
    .width(560.0);
    let delete = parts::confirm(
        asking,
        move || {
            doomed.with(|token| match token {
                Some(token) => translations().delete_title(token.name.clone()).get(),
                None => String::new(),
            })
        },
        t.delete_confirm,
        move || {
            let owner = doomed.with_untracked(|token| {
                let token = token.as_ref()?;
                everybody.get_untracked().then(|| token.user.clone())
            });
            let mut said = vec![text(translations().delete_text).wrap().boxed()];
            if let Some(owner) = owner {
                said.push(
                    text(translations().owner(owner).get())
                        .muted()
                        .wrap()
                        .boxed(),
                );
            }
            vstack(said).gap(8).stretch()
        },
        || true,
        move || {
            task(move |()| {
                let id = doomed.with_untracked(|token| token.as_ref().map(|token| token.id));
                // Without one there is nothing to ask about, and no token has this id.
                relay.call(TokenDelete {
                    id: id.unwrap_or(TokenId(0)),
                })
            })
            .on_success(move |()| {
                asking.set(false);
                tokens.refresh();
                relay.toasts.success(translations().deleted.get());
            })
            // Shows what still holds.
            .on_error(move |_| tokens.refresh())
        },
    );
    card(
        col![
            text(t.title).heading(),
            text(t.text).muted().wrap(),
            scope,
            parts::kept(tokens, list),
            row![
                button(t.new)
                    .icon(icons::PLUS)
                    .on_click(move || draft.show())
            ],
            form,
            shown,
            delete,
        ]
        .gap(12)
        .stretch(),
    )
}

fn rows(all: &[Token], everybody: bool, ask: impl Fn(Token) + Copy + 'static) -> AnyView {
    let t = translations();
    if all.is_empty() {
        let none = if everybody { t.nobody } else { t.none };
        return text(none).muted().wrap().boxed();
    }
    let at = now();
    let mut list: Vec<AnyView> = Vec::new();
    for token in all.iter().cloned() {
        if !list.is_empty() {
            list.push(hseparator().line_margin(0.0).boxed());
        }
        list.push(one(token, everybody, at.0, ask).boxed());
    }
    vstack(list).gap(12).stretch().boxed()
}

fn one(token: Token, everybody: bool, at: i64, ask: impl Fn(Token) + 'static) -> impl View {
    let t = translations();
    let expired = token.expires.0 <= at;
    let delete = if everybody {
        t.delete_of(token.name.clone(), token.user.clone())
    } else {
        t.delete(token.name.clone())
    };
    let mut lines: Vec<AnyView> = Vec::new();
    let mut head = vec![text(token.name.clone()).bold().wrap().boxed()];
    if expired {
        head.push(badge(t.expired).danger().boxed());
    }
    lines.push(wrap_panel(head).gap(8).boxed());
    if everybody {
        let user = token.user.clone();
        lines.push(
            text(move || translations().owner(user.clone()).get())
                .wrap()
                .boxed(),
        );
    }
    if token.access.is_empty() {
        lines.push(text(t.no_cluster).muted().wrap().boxed());
    }
    for (cluster, rights) in token.access.clone() {
        let said = move || {
            let names: Vec<String> = rights.iter().map(|right| words(right).0.get()).collect();
            format!("{cluster}: {}", names.join(", "))
        };
        lines.push(text(said).wrap().boxed());
    }
    let used = token.used;
    let used = move || match used {
        Some(used) => translations().used(parts::date_time(used)).get(),
        None => translations().never_used.get(),
    };
    let expires = token.expires;
    let expires = move || {
        let t = translations();
        let date = parts::date_time(expires);
        match expired {
            true => t.expired_at(date).get(),
            false => t.expires_at(date).get(),
        }
    };
    lines.push(text(used).caption().muted().wrap().boxed());
    lines.push(text(expires).caption().muted().wrap().boxed());
    row![
        vstack(lines).gap(4).stretch().flex(1),
        icon_button(icons::TRASH_2, delete)
            .quiet()
            .on_click(move || ask(token.clone())),
    ]
    .gap(8)
    .align(Alignment::Start)
}

/// The clusters a token can be given, and what on each.
fn offered(relay: Relay) -> Vec<Offered> {
    relay.clusters.with(|clusters| {
        clusters
            .iter()
            .map(|cluster| Offered {
                id: cluster.id,
                name: cluster.name.clone(),
                read_only: cluster.read_only,
                rights: TOKEN_RIGHTS
                    .iter()
                    .filter(|right| relay.may(cluster.id, *right))
                    .collect(),
            })
            .filter(|offered| !offered.rights.is_empty())
            .collect()
    })
}

/// What is sent: only what was chosen and can still be given.
fn access(chosen: &BTreeMap<ClusterId, Rights>, offered: &[Offered]) -> Vec<(ClusterId, Rights)> {
    offered
        .iter()
        .filter_map(|one| {
            let rights = chosen.get(&one.id)?.both(one.rights).complete();
            (!rights.is_empty()).then_some((one.id, rights))
        })
        .collect()
}

fn form(relay: Relay, draft: Draft, create: Action<TokenCreate, String>) -> impl View {
    let t = translations();
    // The clusters are asked for every few seconds; the boxes are only made again when
    // something about them changes.
    let clusters = memo(move || offered(relay));
    let boxes = dyn_view(
        move || clusters.get(),
        move |clusters: &Vec<Offered>| {
            if clusters.is_empty() {
                return text(translations().no_clusters).wrap().boxed();
            }
            let all: Vec<AnyView> = clusters
                .iter()
                .map(|cluster| chooser(draft.chosen, cluster.clone()).boxed())
                .collect();
            vstack(all).gap(12).stretch().boxed()
        },
    );
    let none = move || {
        draft
            .chosen
            .with(|chosen| clusters.with(|clusters| access(chosen, clusters).is_empty()))
    };
    form![
        text_input(draft.name).label(t.name).validate(|name| {
            let name = name.trim();
            if name.is_empty() {
                Err(translations().missing_name.get())
            } else if name.chars().count() > NAME {
                Err(translations().long_name.get())
            } else {
                Ok(())
            }
        }),
        field(
            t.life,
            segmented(LIVES, draft.days).format_label(|days| translations().days(*days).get())
        ),
        col![
            text(t.clusters).bold(),
            text(t.clusters_hint).caption().muted().wrap(),
            boxes,
        ]
        .gap(8)
        .stretch(),
        text(t.lasts).muted().wrap(),
        show(
            move || draft.failed.with(Option::is_some),
            info_bar(move || {
                draft
                    .failed
                    .with(|failed| failed.as_ref().map(ToString::to_string))
                    .unwrap_or_default()
            })
            .danger(),
        ),
        show(none, text(t.choose_one).caption().muted().wrap()),
        dialog_buttons((
            button(t.cancel)
                .enabled(move || !create.busy())
                .on_click(move || draft.open.set(false)),
            submit_button(t.create).busy(move || create.busy()),
        )),
    ]
    .on_submit(move || {
        let access = draft
            .chosen
            .with_untracked(|chosen| access(chosen, &clusters.get_untracked()));
        if access.is_empty() {
            return;
        }
        draft.failed.set(None);
        create.run(TokenCreate {
            name: draft.name.get_untracked().trim().to_owned(),
            days: draft.days.get_untracked(),
            access,
        });
    })
}

/// A cluster to tick, and what the token may do there once it is.
fn chooser(chosen: RwSignal<BTreeMap<ClusterId, Rights>>, cluster: Offered) -> impl View {
    let t = translations();
    let id = cluster.id;
    let ticked = move || chosen.with(|chosen| chosen.contains_key(&id));
    let name = cluster.name.clone();
    let head = checkbox(
        name,
        Binding::new(ticked, move |ticked: bool| {
            chosen.update(|chosen| {
                if ticked {
                    chosen.insert(id, Rights::LOOK);
                } else {
                    chosen.remove(&id);
                }
            });
        }),
    );
    let rights: Vec<AnyView> = cluster
        .rights
        .iter()
        .map(|right| {
            let (name, hint) = words(right);
            let has = Binding::new(
                move || {
                    chosen.with(|chosen| chosen.get(&id).is_some_and(|rights| rights.has(right)))
                },
                move |ticked: bool| {
                    chosen.update(|chosen| {
                        if let Some(rights) = chosen.get_mut(&id) {
                            *rights = match ticked {
                                true => rights.and(Rights::of(&[right])),
                                false => rights.without(right),
                            };
                        }
                    });
                },
            );
            // Looking goes with everything.
            let free = right != Right::View;
            let mut said = vec![
                checkbox(name, has).enabled(free).boxed(),
                text(hint).caption().muted().wrap().boxed(),
            ];
            if right == Right::Read {
                said.push(text(t.read_goes).caption().wrap().boxed());
            }
            vstack(said).gap(2).stretch().boxed()
        })
        .collect();
    let read_only = cluster.read_only;
    let inner = border(
        col![
            show(
                move || read_only,
                text(t.read_only).caption().muted().wrap()
            ),
            vstack(rights).gap(10).stretch(),
        ]
        .gap(8)
        .stretch(),
    )
    .padding(Insets::new(28.0, 0.0, 0.0, 0.0));
    col![head, show(ticked, inner)].gap(8).stretch()
}

/// The token, this once, and the command that gives it to Claude Code.
fn once(relay: Relay, made: RwSignal<Option<String>>) -> impl View {
    let t = translations();
    let token = made.get_untracked().unwrap_or_default();
    let address = relay.client().transport().address();
    let address = address.trim_end_matches('/');
    let command = format!(
        "claude mcp add --scope user --transport http relay {address}/mcp \
         --header \"Authorization: Bearer {token}\""
    );
    let plain = address.starts_with("http://");
    let copy = move |label: sagui_i18n::Text, copied: String| {
        row![button(label).icon(icons::COPY).on_click_with(move |cx| {
            cx.clipboard_set(&copied);
            relay.toasts.success(translations().copied.get());
        })]
    };
    // Wrapped, so that all of it is read before it is run. It can be copied by
    // itself too, should the button fail.
    let shown = |all: String| {
        card(text(all).monospace().wrap().selectable(true)).padding(Insets::uniform_xy(12.0, 10.0))
    };
    col![
        text(t.once).bold().wrap(),
        shown(token.clone()),
        copy(t.copy_token, token),
        text(t.claude).wrap(),
        shown(command.clone()),
        copy(t.copy_command, command),
        show(move || plain, info_bar(t.plain_http).warning()),
        dialog_buttons((button(t.done).primary().on_click(move || made.set(None)),)),
    ]
    .gap(10)
    .stretch()
}
