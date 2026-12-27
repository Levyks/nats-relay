//! Users, sessions and who may do what on which cluster.

use crate::{ClusterId, Time};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct UserId(pub i64);

/// Who asks. Made by the transport, never read from a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// The person at the desktop application, who may do everything.
    Local,
    /// Somebody signed in to the web console.
    User(UserId),
    /// Nobody yet.
    Nobody,
}

/// What a user may do on one cluster. Each level includes those before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Look at everything, message contents included.
    View,
    /// Publish, send requests and write keys.
    Publish,
    /// Create, change, purge and delete, and change the connection itself.
    Manage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: UserId,
    pub name: String,
    /// May do everything, on every cluster.
    pub admin: bool,
    /// May add clusters, which are then theirs to manage and to share.
    pub can_add_clusters: bool,
    pub disabled: bool,
    pub created: Time,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Me {
    /// `None` on the desktop, where nobody signs in.
    pub user: Option<User>,
    pub can_add_clusters: bool,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub user: UserId,
    pub cluster: ClusterId,
    pub level: Level,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[serde(rename = "en")]
    English,
    #[serde(rename = "pt-BR")]
    Portuguese,
}

/// What a person chose for the screens. `None` is what they never chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Preferences {
    pub theme: Option<ThemeChoice>,
    pub language: Option<Language>,
}

/// Something a person did through Relay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub at: Time,
    /// Kept as text, so that it outlives the user and the cluster.
    pub user: String,
    pub cluster: String,
    /// The name of the question, such as `StreamPurge`.
    pub action: String,
    pub target: String,
    /// Why it failed, if it did.
    pub error: Option<String>,
}

crate::op::ops! {
    /// Who am I? Fails with `SignedOut` in a browser without a session.
    WhoAmI {} -> Me, SignedIn;
    /// Signs out everywhere else as well.
    ChangePassword { current: String, new: String } -> (), SignedIn;

    /// The caller's own; on the desktop those of the computer.
    PreferencesGet {} -> Preferences, SignedIn;
    /// Keeps what is given and leaves the rest as it was.
    PreferencesSet { preferences: Preferences } -> (), SignedIn;

    UserList {} -> Vec<User>, Admin;
    /// Creates a user, or changes the one with `id`. `password` is required for a new
    /// one and, for an old one, sets a new password and ends their sessions.
    UserSave {
        id: Option<UserId>,
        name: String,
        password: Option<String>,
        admin: bool,
        can_add_clusters: bool,
        disabled: bool,
    } -> User, Admin;
    UserDelete { id: UserId } -> (), Admin;

    /// Who may use a cluster.
    GrantList { cluster: ClusterId } -> Vec<(User, Level)>, Configure;
    /// Users by name, to share a cluster with. Shows names only.
    UserNames { cluster: ClusterId } -> Vec<(UserId, String)>, Configure;
    /// `None` takes the access away.
    GrantSet { cluster: ClusterId, user: UserId, level: Option<Level> } -> (), Configure;

    /// Newest first, before `before`.
    AuditPage { before: Option<i64>, limit: u32 } -> Vec<AuditEntry>, Admin;
}
