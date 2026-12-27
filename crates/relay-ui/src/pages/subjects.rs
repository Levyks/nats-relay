//! Who gets a message on a subject, and the subjects that are known.

use crate::parts::{page, title_row};
use crate::{Page, Relay, Route};
use relay_api::ClusterId;
use relay_api::monitor::{Reach, ReachOf, SubjectNode, SubjectTree};
use sagui::prelude::*;
use sagui_icons as icons;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

sagui_i18n::load! {
    en: "locales/subjects/en.toml",
    pt_br: "locales/subjects/pt-BR.toml",
}

/// The most nodes a level of the tree has.
const LEVEL: usize = 500;
/// The most subscriptions, streams or consumers listed.
const LISTED: usize = 100;

/// Whether a subject can be asked about: it has no wildcard.
fn literal(subject: &str) -> bool {
    subject
        .split('.')
        .all(|t| t != "*" && t != ">" && !t.is_empty())
}

pub(crate) fn screen(relay: Relay, cluster: ClusterId, subject: Option<String>) -> impl View {
    let t = translations();
    let typed = signal(subject.clone().unwrap_or_default());
    // Asking stays on this page, so that the tree stays open as it was.
    let asked = signal(subject);
    let ask = move || {
        let subject = typed.get_untracked().trim().to_owned();
        if !subject.is_empty() {
            asked.set(Some(subject));
        }
    };
    let choose = move |subject: String| {
        typed.set(subject.clone());
        asked.set(Some(subject));
    };
    let question = col![
        wrap_panel((
            text_box(typed)
                .label(t.question)
                .placeholder(t.placeholder)
                .on_submit(ask)
                .width(300.0),
            button(t.ask).primary().on_click(ask),
        ))
        .gap(10)
        .align_controls(),
        answer(relay, cluster, asked),
    ]
    .gap(16)
    .stretch();
    // Side by side where both have room.
    let body = uniform_grid((question, tree_panel(relay, cluster, choose)))
        .min_column_width(340.0)
        .gap(20);
    page(col![text(t.title).title(), body].gap(16).stretch())
}

fn answer(relay: Relay, cluster: ClusterId, asked: RwSignal<Option<String>>) -> impl View {
    let t = translations();
    let data = load(move || {
        let question = asked
            .get()
            .map(|subject| relay.call(ReachOf { cluster, subject }));
        async move {
            match question {
                Some(question) => question.await.map(Some),
                None => Ok(None),
            }
        }
    });
    let shown = dyn_view(
        move || {
            (
                asked.with(Option::is_some),
                data.value().flatten(),
                data.error(),
                data.is_loading() || data.is_refreshing(),
                relay.locale.with(|l| l.formats().language_tag.clone()),
            )
        },
        move |(asked, reach, error, busy, _)| match (reach, error) {
            _ if !*asked => col![].boxed(),
            _ if *busy => skeleton_text(4).boxed(),
            (_, Some(error)) => info_bar(error.clone())
                .title(translations().failed)
                .warning()
                .boxed(),
            (Some(reach), None) => groups(relay, cluster, reach).boxed(),
            (None, None) => skeleton_text(4).boxed(),
        },
    );
    col![
        shown,
        show(
            move || asked.with(Option::is_some),
            text(t.caution).caption().muted().wrap(),
        ),
    ]
    .gap(10)
    .stretch()
}

fn group(title: sagui_i18n::Text, none: sagui_i18n::Text, mut rows: Vec<AnyView>) -> AnyView {
    let found = rows.len();
    if rows.is_empty() {
        rows.push(text(none).muted().wrap().boxed());
    }
    card(
        col![
            wrap_panel((text(title).heading(), count_pill(found))).gap(8),
            vstack(rows).gap(10).stretch(),
        ]
        .gap(10)
        .stretch(),
    )
    .boxed()
}

fn groups(relay: Relay, cluster: ClusterId, reach: &Reach) -> impl View + use<> {
    let t = translations();
    let page_link = move |label: String, page: Page| {
        link(label, relay.router, Route::Cluster(cluster, page)).boxed()
    };
    let subscriptions = reach.subscriptions.iter().take(LISTED).map(|s| {
        let name = if s.name.is_empty() {
            s.cid.to_string()
        } else {
            s.name.clone()
        };
        let mut line = format!("{} {}", s.pattern, t.on(s.server.clone()).get());
        if let Some(queue) = &s.queue {
            line = format!("{line}, {}", t.queue(queue.clone()).get());
        }
        // The answer says the server by name, and the page of a connection wants
        // its id: the link goes to the server's connections.
        col![
            page_link(name, Page::ServerConnections(s.server.clone())),
            text(line).caption().muted().wrap(),
        ]
        .gap(2)
        .boxed()
    });
    let streams = reach.streams.iter().take(LISTED).map(|(name, pattern)| {
        col![
            page_link(name.clone(), Page::Stream(name.clone())),
            text(pattern.clone()).caption().muted().wrap(),
        ]
        .gap(2)
        .boxed()
    });
    let consumers = reach.consumers.iter().take(LISTED).map(|(stream, name)| {
        page_link(
            format!("{stream} / {name}"),
            Page::Consumer(stream.clone(), name.clone()),
        )
    });
    col![
        show(!reach.complete, info_bar(t.incomplete).warning()),
        group(t.subscriptions, t.no_subscriptions, subscriptions.collect()),
        group(t.streams, t.no_streams, streams.collect()),
        group(t.consumers, t.no_consumers, consumers.collect()),
    ]
    .gap(12)
    .stretch()
}

#[derive(Clone, PartialEq)]
struct Node {
    path: String,
    label: String,
    children: bool,
}

/// The token, with the streams that take it and how many subscribe.
fn node(node: SubjectNode) -> Node {
    let mut about = Vec::new();
    if !node.streams.is_empty() {
        about.push(node.streams.join(", "));
    }
    if node.subscriptions > 0 {
        about.push(format!("\u{00d7}{}", node.subscriptions));
    }
    let label = if about.is_empty() {
        node.token
    } else {
        format!("{}  ({})", node.token, about.join(" "))
    };
    Node {
        path: node.path,
        label,
        children: node.children,
    }
}

type Waiting = Rc<RefCell<HashMap<String, TreeLoad<Node, String>>>>;

fn tree_panel(
    relay: Relay,
    cluster: ClusterId,
    choose: impl Fn(String) + Copy + 'static,
) -> impl View {
    let t = translations();
    let roots = load(move || {
        relay.call(SubjectTree {
            cluster,
            under: None,
        })
    });
    let top = signal(Vec::<Node>::new());
    let cut = signal(false);
    Effect::new(move || {
        if let Some(found) = roots.value() {
            cut.set_if_changed(found.len() >= LEVEL);
            top.set(found.into_iter().map(node).collect());
        }
    });
    // The branches that are being asked for, each by a load of its own below.
    let waiting: Waiting = Rc::default();
    let wanted = signal(Vec::<String>::new());
    let asking = waiting.clone();
    let selected = signal(None::<String>);
    let branches = tree(top, |n: &Node| n.path.clone())
        .label(|n: &Node| &n.label)
        .lazy(
            |n| n.children,
            move |path: &String, request| {
                asking.borrow_mut().insert(path.clone(), request);
                wanted.update(|all| {
                    all.retain(|p| p != path);
                    all.push(path.clone());
                });
            },
        )
        .selected(selected)
        .empty(move || text(t.tree_empty).muted())
        .accessible_label(t.tree)
        .height(420.0);
    Effect::new(move || {
        if let Some(path) = selected.get()
            && literal(&path)
        {
            choose(path);
        }
    });
    let loaders = for_each_keyed(
        wanted,
        |path: &String| path.clone(),
        move |_, path| {
            let path = path.get_untracked();
            let under = path.clone();
            let children = load(move || {
                relay.call(SubjectTree {
                    cluster,
                    under: Some(under.clone()),
                })
            });
            let waiting = waiting.clone();
            Effect::new(move || {
                let (value, failed) = (children.value(), children.error().is_some());
                if value.is_none() && !failed {
                    return;
                }
                if let Some(request) = waiting.borrow_mut().remove(&path) {
                    match value {
                        Some(found) => request.complete(found.into_iter().map(node).collect()),
                        None => request.fail(),
                    };
                }
                // Done: a later opening asks anew.
                wanted.update(|all| all.retain(|p| *p != path));
            });
            col![]
        },
    );
    card(
        col![
            title_row(
                300.0,
                move || text(t.tree).heading(),
                move || {
                    icon_button(icons::REFRESH_CW, t.refresh).on_click(move || roots.refresh())
                },
            ),
            text(t.tree_hint).caption().muted().wrap(),
            show(
                move || roots.error().is_some(),
                info_bar(move || roots.error().unwrap_or_default())
                    .title(t.tree_failed)
                    .warning(),
            ),
            show(move || cut.get(), text(t.tree_cut).caption().muted().wrap()),
            branches,
            loaders,
        ]
        .gap(8)
        .stretch(),
    )
}
