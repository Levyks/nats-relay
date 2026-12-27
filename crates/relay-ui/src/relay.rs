//! What all screens share.

use crate::client::{Client, Reply};
use crate::payload::Seed;
use crate::words::Words;
use crate::{Page, Route, languages};
use relay_api::access::{Language, Me, Preferences, PreferencesSet, ThemeChoice};
use relay_api::clusters::Cluster;
use relay_api::{ClusterId, Level, Listen, LiveEvent, Op};
use sagui::core::reactive::untracked;
use sagui::localization::Localization;
use sagui::prelude::*;

/// Handed to every screen. A copy is the same application.
#[derive(Clone, Copy)]
pub struct Relay {
    client: RwSignal<Client>,
    pub router: Router<Route>,
    pub locale: RwSignal<Localization>,
    pub theme: RwSignal<ThemeMode>,
    pub palette: RwSignal<bool>,
    pub toasts: Toasts,
    /// `None` until somebody is signed in.
    pub me: RwSignal<Option<Me>>,
    /// Those the user may see. The shell keeps it fresh.
    pub clusters: RwSignal<Vec<Cluster>>,
    /// Whether `clusters` was answered once.
    pub clusters_known: RwSignal<bool>,
    /// Counts up to have `clusters` asked for again.
    pub clusters_changed: RwSignal<u32>,
    /// Counts up to have it asked again who is signed in.
    pub me_changed: RwSignal<u32>,
    /// What the Message lab starts with, the next time it opens.
    pub(crate) seed: RwSignal<Option<(ClusterId, Seed)>>,
}

impl Relay {
    pub fn new(client: Client) -> Self {
        Self {
            client: signal(client),
            router: router(Route::Clusters),
            locale: signal(crate::shell::locale_for_user(languages())),
            theme: signal(ThemeMode::System),
            palette: signal(false),
            toasts: toasts(),
            me: signal(None),
            clusters: signal(Vec::new()),
            clusters_known: signal(false),
            clusters_changed: signal(0),
            me_changed: signal(0),
            seed: signal(None),
        }
    }

    /// Puts on what a person chose before; what they never chose stays.
    pub fn apply(self, preferences: Preferences) {
        if let Some(language) = preferences.language {
            let [english, brazilian] = languages();
            self.locale.set(match language {
                Language::English => english,
                Language::Portuguese => brazilian,
            });
        }
        if let Some(theme) = preferences.theme {
            self.theme.set(match theme {
                ThemeChoice::System => ThemeMode::System,
                ThemeChoice::Light => ThemeMode::Light,
                ThemeChoice::Dark => ThemeMode::Dark,
            });
        }
    }

    /// Back to the language and theme of the computer.
    pub(crate) fn forget_preferences(self) {
        self.locale.set(crate::shell::locale_for_user(languages()));
        self.theme.set(ThemeMode::System);
    }

    /// Keeps a choice for the next time. Call in a view.
    fn keeper(self) -> Action<Preferences, ()> {
        task(move |preferences| self.call(PreferencesSet { preferences })).on_error(move |error| {
            self.toasts.danger(error);
        })
    }

    /// Puts a choice on, and keeps it if somebody is signed in to keep it for.
    fn choose(self, keep: Action<Preferences, ()>, preferences: Preferences) {
        self.apply(preferences);
        if self.me.with_untracked(Option::is_some) {
            keep.run(preferences);
        }
    }

    /// Whether Portuguese is on; setting it is kept. Call in a view.
    pub(crate) fn portuguese(self) -> Binding<bool> {
        let keep = self.keeper();
        Binding::new(
            move || {
                self.locale
                    .with(|l| l.formats().language_tag.starts_with("pt"))
            },
            move |portuguese: bool| {
                let language = match portuguese {
                    true => Language::Portuguese,
                    false => Language::English,
                };
                let chosen = Preferences {
                    language: Some(language),
                    theme: None,
                };
                self.choose(keep, chosen);
            },
        )
    }

    /// The theme; setting it is kept. Call in a view.
    pub(crate) fn chosen_theme(self) -> Binding<ThemeMode> {
        let keep = self.keeper();
        Binding::new(
            move || self.theme.get(),
            move |mode: ThemeMode| {
                let theme = match mode {
                    ThemeMode::Light => ThemeChoice::Light,
                    ThemeMode::Dark => ThemeChoice::Dark,
                    _ => ThemeChoice::System,
                };
                let chosen = Preferences {
                    theme: Some(theme),
                    language: None,
                };
                self.choose(keep, chosen);
            },
        )
    }

    /// Opens the Message lab with this in its editor. Nothing is sent.
    pub(crate) fn open_in_lab(self, cluster: ClusterId, seed: Seed) {
        self.seed.set(Some((cluster, seed)));
        self.open(cluster, Page::Lab);
    }

    pub fn client(self) -> Client {
        self.client.get_untracked()
    }

    /// Asks the backend: `load(move || relay.call(StreamList { cluster }))`.
    pub fn call<O: Op>(self, op: O) -> Reply<O::Out> {
        let answer = self.client().call(op);
        let words = Words::now();
        Box::pin(async move { answer.await.map_err(|error| words.error(error)) })
    }

    /// See [`Client::listen`].
    pub fn listen(
        self,
        what: Listen,
        room: usize,
        receive: impl FnMut(Batch<LiveEvent>) + 'static,
    ) {
        self.client().listen(what, room, receive);
    }

    /// Whether this is the web console, where people sign in.
    pub fn transport_signs_in(self) -> bool {
        self.client().transport().signs_in()
    }

    /// Opens a page of a cluster.
    pub fn open(self, cluster: ClusterId, page: Page) {
        self.router.go(Route::Cluster(cluster, page));
    }

    /// Keeps the address at what is open on a page: a tab, or a chosen row. The page
    /// stays as it is. Call in the view of that page.
    pub(crate) fn keep_address(self, cluster: ClusterId, page: impl Fn() -> Page + 'static) {
        Effect::new(move || {
            let page = page();
            // A page that was left is kept for a while, and must not speak for the
            // one on show.
            let shown = untracked(|| self.router.current());
            if let Some(route) = shown.on_same_page(cluster, page) {
                self.router.set_current(route);
            }
        });
    }

    /// A cluster by its id. Tracked.
    pub fn cluster(self, id: ClusterId) -> Option<Cluster> {
        self.clusters
            .with(|all| all.iter().find(|c| c.id == id).cloned())
    }

    /// Whether the user may change things in NATS at `level`. Tracked. It only hides
    /// what would fail: the backend decides.
    pub fn may(self, id: ClusterId, level: Level) -> bool {
        self.cluster(id)
            .is_some_and(|c| c.level >= level && (!c.read_only || level == Level::View))
    }

    /// Whether the user may change what Relay keeps about a cluster. Tracked.
    pub fn may_configure(self, id: ClusterId) -> bool {
        self.cluster(id).is_some_and(|c| c.level == Level::Manage)
    }

    pub fn is_admin(self) -> bool {
        self.me.with(|me| {
            me.as_ref()
                .is_some_and(|me| me.user.as_ref().is_none_or(|user| user.admin))
        })
    }
}
