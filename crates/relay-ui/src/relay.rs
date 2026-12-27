//! What all screens share.

use crate::client::{Client, Reply};
use crate::{Page, Route, languages};
use relay_api::access::Me;
use relay_api::clusters::Cluster;
use relay_api::{ClusterId, Level, Listen, LiveEvent, Op};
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
        }
    }

    pub fn client(self) -> Client {
        self.client.get_untracked()
    }

    /// Asks the backend: `load(move || relay.call(StreamList { cluster }))`.
    pub fn call<O: Op>(self, op: O) -> Reply<O::Out> {
        self.client().call(op)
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
