//! The window: who is signed in, the sidebar over the pages, the bar above them and
//! the command palette.

use crate::pages;
use crate::relay::Relay;
use crate::route::{Page, Route};
use relay_api::access::{PreferencesGet, WhoAmI};
use relay_api::clusters::{ClusterList, Link};
use relay_api::{ApiError, ClusterId};
use sagui::prelude::*;
use sagui_icons as icons;
use std::time::Duration;

sagui_i18n::load! {
    en: "locales/shell/en.toml",
    pt_br: "locales/shell/pt-BR.toml",
}

/// sagui's theme with more room, softer badges and the accent on the main button.
pub fn theme(dark: bool) -> Theme {
    let base = Theme::sagui();
    let base = if dark { base.dark() } else { base };
    base.configure(|t| {
        t.typography.title.size = 24.0;
        t.typography.title.line_height = 32.0;
        t.button.padding_x = 14.0;
        t.input.height = 34.0;
        t.button.height = 34.0;
        t.container.radius = 12.0;
        t.badge.radius = Some(6.0);
        t.row.radius = 6.0;
        t.table.header_height = 40.0;
        t.tabs.height = 44.0;
        let c = &mut t.colors;
        c.window = Color::from_hex(if dark { 0x15151A } else { 0xF8F8FB });
        c.selection_inactive = Color::from_hex(if dark { 0x302C4A } else { 0xEFECFE });
        c.primary = c.accent;
        c.on_primary = c.on_accent;
        c.primary_hover = Color::from_hex(if dark { 0xC4B5FF } else { 0x5A3EC0 });
        c.primary_pressed = Color::from_hex(if dark { 0xD2C7FF } else { 0x4B2FAE });
    })
}

/// The whole application.
pub fn root(relay: Relay) -> impl View {
    let me = load(move || {
        let answer = relay.call(WhoAmI {});
        async move {
            match answer.await {
                Err(ApiError::SignedOut) => Ok(None),
                other => other.map(Some),
            }
        }
    });
    // What this person chose, asked once it is known who is here, for asking as
    // nobody would say that the session ended.
    let chosen = load(move || {
        let ask = me
            .value()
            .flatten()
            .map(|who| (who, relay.call(PreferencesGet {})));
        async move {
            Ok::<_, ApiError>(match ask {
                Some((who, answer)) => Some((who, answer.await.ok())),
                None => None,
            })
        }
    });
    Effect::new(move || {
        // Nothing of the one who was here is left for the next.
        if let Some(None) = me.value() {
            if relay.me.with_untracked(Option::is_some) {
                relay.forget_preferences();
            }
            relay.clusters.set(Vec::new());
            relay.clusters_known.set(false);
            relay.me.set_if_changed(None);
        }
    });
    // The first page shows with the choices already on.
    Effect::new(move || {
        let Some(Some((who, preferences))) = chosen.value() else {
            return;
        };
        if me.value() != Some(Some(who.clone())) {
            return;
        }
        let arrives = relay.me.with_untracked(Option::is_none);
        if arrives && let Some(preferences) = preferences {
            relay.apply(preferences);
        }
        relay.me.set_if_changed(Some(who));
    });
    let inside = me.view(move |who: Option<relay_api::access::Me>| match who {
        None => {
            relay.client().transport().signed_out();
            spacer().boxed()
        }
        Some(_) => dyn_view(
            move || relay.me.with(Option::is_some),
            move |&ready| match ready {
                true => stack![keep_clusters(relay), sidebar(relay), palette(relay)].boxed(),
                false => spacer().boxed(),
            },
        )
        .boxed(),
    });
    Effect::new(move || {
        if relay.me_changed.get() > 0 {
            me.refresh();
        }
    });
    toast_host(relay.toasts, inside)
}

/// Asks for the clusters now, when one changed and every few seconds. Shows nothing.
fn keep_clusters(relay: Relay) -> impl View {
    let all = load(move || {
        relay.clusters_changed.get();
        relay.call(ClusterList {})
    })
    .every(Duration::from_secs(5));
    Effect::new(move || {
        if let Some(clusters) = all.value() {
            relay.clusters.set_if_changed(clusters);
            relay.clusters_known.set_if_changed(true);
        }
    });
    spacer()
}

fn items(relay: Relay) -> Vec<NavItem> {
    let n = translations().nav;
    let Some(id) = relay.router.current().cluster() else {
        let mut items = vec![
            nav_route(Route::Clusters, n.clusters)
                .icon(icons::NETWORK)
                .covers(|r| matches!(r, Route::Clusters | Route::ClusterSettings(_))),
        ];
        if relay.transport_signs_in() && relay.is_admin() {
            items.extend(nav_section(
                n.administration,
                [nav_route(Route::Users, n.users).icon(icons::USERS)],
            ));
        }
        if relay.is_admin() {
            items.push(nav_route(Route::Audit, n.audit).icon(icons::CLIPBOARD_LIST));
        }
        return items;
    };
    let to = move |page: Page| Route::Cluster(id, page);
    macro_rules! under {
        ($($pattern:pat_param)|+) => {
            |r: &Route| matches!(r, Route::Cluster(_, $($pattern)|+))
        };
    }
    let mut items = vec![
        nav_route(to(Page::Overview), n.overview).icon(icons::LAYOUT_DASHBOARD),
        nav_route(to(Page::Events), n.events).icon(icons::ACTIVITY),
    ];
    items.extend(nav_section(
        n.core,
        [
            nav_route(to(Page::Live), n.live).icon(icons::MESSAGES_SQUARE),
            nav_route(to(Page::Subjects(None)), n.subjects)
                .icon(icons::RADIO)
                .covers(under!(Page::Subjects(_))),
            nav_route(to(Page::Connections), n.connections)
                .icon(icons::CABLE)
                .covers(under!(
                    Page::Connections | Page::Connection(..) | Page::ServerConnections(_)
                )),
            nav_route(to(Page::Servers), n.servers)
                .icon(icons::SERVER)
                .covers(under!(Page::Servers | Page::Server(_))),
        ],
    ));
    items.extend(nav_section(
        n.jetstream,
        [
            nav_route(to(Page::Streams), n.streams)
                .icon(icons::LAYERS)
                .covers(under!(
                    Page::Streams | Page::Stream(..) | Page::Messages(..)
                )),
            nav_route(to(Page::Consumers), n.consumers)
                .icon(icons::USERS)
                .covers(under!(Page::Consumers | Page::Consumer(..))),
            nav_route(to(Page::Buckets), n.kv)
                .icon(icons::KEY_ROUND)
                .covers(under!(Page::Buckets | Page::Bucket(..))),
        ],
    ));
    items.extend(nav_section(
        n.inspection,
        [
            nav_route(to(Page::Calls(None)), n.calls)
                .icon(icons::ARROW_RIGHT_LEFT)
                .covers(under!(Page::Calls(_))),
            nav_route(to(Page::Schemas(None)), n.schemas)
                .icon(icons::FILE_CODE)
                .covers(under!(Page::Schemas(_))),
            nav_route(to(Page::Profiles), n.profiles).icon(icons::WORKFLOW),
        ],
    ));
    items.extend(nav_section(
        n.tools,
        [nav_route(to(Page::Lab), n.lab).icon(icons::SQUARE_TERMINAL)],
    ));
    items
}

fn sidebar(relay: Relay) -> impl View {
    let t = translations();
    // The rows of the pane get more room, and the page none, for the bar above it goes
    // from edge to edge.
    let pages = move |route| {
        theme_scope_with(
            |theme: Theme| {
                theme.configure(|t| {
                    t.container.padding = 16.0;
                    t.metrics.row_height -= 2.0;
                    t.floating.padding -= 6.0;
                    t.row.padding_x -= 4.0;
                })
            },
            page_of(relay, route),
        )
    };
    let pane = nav_routes(relay.router, move || items(relay), pages)
        .header(move |folded| {
            either(
                move || folded.get(),
                logo(),
                row![
                    logo(),
                    col![text(t.app).heading(), text(t.subtitle).caption().muted()],
                ]
                .gap(12)
                .align(Alignment::Center)
                .padding(Insets::uniform_xy(4.0, 0.0)),
            )
        })
        .footer_items(vec![
            nav_route(Route::Settings, t.nav.settings).icon(icons::SETTINGS),
        ])
        .header_beside_button()
        .display_mode(PaneDisplayMode::Auto)
        // The default width cuts the longest Portuguese name.
        .pane_width(248.0);
    theme_scope_with(
        |theme: Theme| {
            theme.configure(|t| {
                t.container.padding = 0.0;
                t.metrics.row_height += 2.0;
                t.floating.padding += 6.0;
                t.row.padding_x += 4.0;
            })
        },
        pane,
    )
}

fn logo() -> impl View {
    let white = icon(icons::AUDIO_LINES).color(Color::WHITE).size(18.0);
    border(white)
        .padding(Insets::uniform(8.0))
        .background(Color::from_hex(0x674ACD))
        .corner_radius(9.0)
}

fn page_of(relay: Relay, route: Route) -> AnyView {
    let body = match route {
        Route::Clusters => pages::clusters::list(relay).boxed(),
        Route::ClusterSettings(id) => pages::clusters::settings(relay, id).boxed(),
        Route::Users => pages::users::list(relay).boxed(),
        Route::Audit => pages::users::audit(relay).boxed(),
        Route::Settings => pages::settings::screen(relay).boxed(),
        Route::NotFound(path) => {
            let t = translations().missing;
            empty_state(t.title)
                .description(t.text(path))
                .action(button(t.home).on_click(move || relay.router.go(Route::Clusters)))
                .boxed()
        }
        // A cluster that went away takes its pages with it.
        Route::Cluster(id, page) => either(
            move || !relay.clusters_known.get() || relay.cluster(id).is_some(),
            cluster_page(relay, id, page),
            empty_state(translations().missing.no_cluster_title)
                .description(translations().missing.no_cluster_text),
        )
        .boxed(),
    };
    dock![top_bar(relay).dock_top(), body].boxed()
}

fn cluster_page(relay: Relay, id: ClusterId, page: Page) -> AnyView {
    match page {
        Page::Overview => pages::overview::screen(relay, id).boxed(),
        Page::Events => pages::events::screen(relay, id).boxed(),
        Page::Live => pages::live::screen(relay, id).boxed(),
        Page::Subjects(subject) => pages::subjects::screen(relay, id, subject).boxed(),
        Page::Connections => pages::connections::list(relay, id, None).boxed(),
        Page::ServerConnections(name) => pages::connections::list(relay, id, Some(name)).boxed(),
        Page::Connection(server, cid) => pages::connections::detail(relay, id, server, cid).boxed(),
        Page::Servers => pages::servers::list(relay, id).boxed(),
        Page::Server(name) => pages::servers::detail(relay, id, name).boxed(),
        Page::Streams => pages::streams::list(relay, id).boxed(),
        Page::Stream(name, tab) => pages::streams::detail(relay, id, name, tab).boxed(),
        Page::Messages(name, seq) => pages::messages::screen(relay, id, name, seq).boxed(),
        Page::Consumers => pages::consumers::list(relay, id).boxed(),
        Page::Consumer(stream, name) => pages::consumers::detail(relay, id, stream, name).boxed(),
        Page::Buckets => pages::kv::list(relay, id).boxed(),
        Page::Bucket(name, key) => pages::kv::bucket(relay, id, name, key).boxed(),
        Page::Calls(call) => pages::calls::screen(relay, id, call).boxed(),
        Page::Schemas(file) => pages::schemas::screen(relay, id, file).boxed(),
        Page::Profiles => pages::profiles::screen(relay, id).boxed(),
        Page::Lab => pages::lab::screen(relay, id).boxed(),
    }
}

/// Which of the two languages is on.
fn language(relay: Relay) -> impl View {
    segmented([false, true], relay.portuguese())
        .label(|portuguese| if *portuguese { "PT" } else { "EN" })
        .accessible_label(translations().top.language)
}

/// The dot that says how the connection is.
fn link_dot(link: &Link) -> impl View + use<> {
    let t = translations().link;
    match link {
        Link::Idle => status_dot(t.idle),
        Link::Connecting => status_dot(t.connecting).pulse(true),
        Link::Connected { server, .. } => status_dot(t.connected(server.clone())).success(),
        Link::Lost { .. } => status_dot(t.lost).danger(),
    }
}

/// The cluster on show, and a menu of the others.
fn place(relay: Relay) -> impl View {
    let t = translations().top;
    let current = memo(move || {
        relay
            .router
            .current()
            .cluster()
            .and_then(|id| relay.cluster(id))
    });
    let link = memo(move || current.get().map(|c| c.link));
    // Only what the menu shows, so that a new state of a connection does not close it.
    let menu = memo(move || {
        let here = current.get()?;
        let others: Vec<_> = relay.clusters.with(|all| {
            all.iter()
                .filter(|c| c.id != here.id)
                .map(|c| (c.id, c.name.clone()))
                .collect()
        });
        Some((here.name, here.production, here.read_only, others))
    });
    row![
        dyn_view(
            move || link.get(),
            |link| match link {
                Some(link) => link_dot(link).boxed(),
                None => text(translations().top.no_cluster).bold().boxed(),
            },
        ),
        dyn_view(
            move || menu.get(),
            move |menu| {
                let Some((name, production, read_only, others)) = menu.clone() else {
                    return row![].boxed();
                };
                let mut items: Vec<MenuItem> = others
                    .into_iter()
                    .map(|(id, name)| {
                        MenuItem::action(name, move |_| relay.open(id, Page::Overview))
                    })
                    .collect();
                items.push(MenuItem::action(t.all, move |_| {
                    relay.router.go(Route::Clusters)
                }));
                row![
                    drop_down_button(name, items),
                    show(production, badge(t.production).warning()),
                    show(read_only, badge(t.read_only)),
                ]
                .gap(8)
                .align(Alignment::Center)
                .boxed()
            },
        ),
    ]
    .gap(8)
    .align(Alignment::Center)
}

fn top_bar(relay: Relay) -> impl View {
    breakpoints(move || bar(relay, false)).at(720.0, move || bar(relay, true))
}

/// Switches between light and dark.
fn theme_button(relay: Relay) -> impl View {
    let t = translations().top;
    // What is on screen: until the user chooses, the theme is that of the system.
    let system = system_dark();
    let dark = memo(move || match relay.theme.get() {
        ThemeMode::System => system.get(),
        mode => mode == ThemeMode::Dark,
    });
    let chosen = relay.chosen_theme();
    let theme = move || {
        chosen.set(if dark.get_untracked() {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        })
    };
    icon_button(icons::MOON, t.theme).quiet().on_click(theme)
}

fn bar(relay: Relay, wide: bool) -> impl View {
    let t = translations().top;
    let search = if wide {
        button(t.search)
            .content(
                row![
                    icon(icons::SEARCH).muted(),
                    text(t.search).muted(),
                    spacer(),
                    badge(t.search_hint),
                ]
                .gap(8)
                .align(Alignment::Center),
            )
            .width(280.0)
            .on_click(move || relay.palette.set(true))
    } else {
        icon_button(icons::SEARCH, t.search)
            .quiet()
            .on_click(move || relay.palette.set(true))
    };
    let sign_out = task(move |()| relay.client().transport().sign_out())
        .on_success(move |()| relay.me_changed.update(|n| *n += 1))
        .on_error(move |message| {
            relay.toasts.danger(message);
        });
    let end = row![
        search,
        show(wide, language(relay)),
        theme_button(relay),
        show(
            relay.transport_signs_in(),
            icon_button(icons::LOG_OUT, t.sign_out)
                .quiet()
                .on_click(move || sign_out.run(())),
        ),
    ]
    .gap(8)
    .align(Alignment::Center);
    let bar = dock![end.dock_right(), place(relay)]
        .spacing(8)
        .padding(Insets::uniform_xy(if wide { 28.0 } else { 12.0 }, 12.0));
    card(bar)
        .padding(Insets::uniform(0.0))
        .corner_radius(0.0)
        .border_widths((0.0, 0.0, 0.0, 1.0))
}

fn palette(relay: Relay) -> impl View {
    let t = translations();
    command_palette()
        .results(t.palette.go, move |query| {
            let n = translations().nav;
            let Some(id) = relay.router.current().cluster() else {
                return Vec::new();
            };
            [
                (n.overview, Page::Overview),
                (n.events, Page::Events),
                (n.live, Page::Live),
                (n.subjects, Page::Subjects(None)),
                (n.connections, Page::Connections),
                (n.servers, Page::Servers),
                (n.streams, Page::Streams),
                (n.consumers, Page::Consumers),
                (n.kv, Page::Buckets),
                (n.calls, Page::Calls(None)),
                (n.schemas, Page::Schemas(None)),
                (n.profiles, Page::Profiles),
                (n.lab, Page::Lab),
            ]
            .into_iter()
            .filter(|(name, _)| search::matches_words(&name.get(), query))
            .map(|(name, page)| {
                palette_item(action(name).run(move || relay.open(id, page.clone()))).key(name.get())
            })
            .collect()
        })
        .results(t.palette.clusters, move |query| {
            let clusters = relay.clusters.get_untracked().into_iter();
            clusters
                .filter(|c| search::matches_words(&c.name, query))
                .map(|c| {
                    let open = action(c.name).run(move || relay.open(c.id, Page::Overview));
                    palette_item(open).key(c.id.0.to_string())
                })
                .collect::<Vec<_>>()
        })
        .group_limit(6)
        .shortcut(KeyChord::ctrl(Key::Char('k')))
        .open(relay.palette)
}
