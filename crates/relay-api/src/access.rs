//! Users, sessions and who may do what on which cluster.

use crate::{ClusterId, Rights, Time};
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: UserId,
    pub name: String,
    /// May do everything, on every cluster.
    pub admin: bool,
    /// May add clusters, which are then theirs to manage and to share.
    pub can_add_clusters: bool,
    pub disabled: bool,
    /// An LDAP directory checks the password.
    pub ldap: bool,
    pub created: Time,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Me {
    /// `None` on the desktop, where nobody signs in.
    pub user: Option<User>,
    pub can_add_clusters: bool,
    /// The server knows an LDAP directory, so that users can sign in with it.
    pub ldap: bool,
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct GroupId(pub i64);

/// Users who get rights together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    pub members: Vec<UserId>,
}

/// Who holds rights on a cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Holder {
    Group(GroupId),
    User(UserId),
}

/// What a user or a group was given on a cluster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Access {
    pub holder: Holder,
    pub name: String,
    pub rights: Rights,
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
    /// one and, for an old one, sets a new password and ends their sessions. With `ldap`
    /// there is none here.
    UserSave {
        id: Option<UserId>,
        name: String,
        password: Option<String>,
        admin: bool,
        can_add_clusters: bool,
        disabled: bool,
        ldap: bool,
    } -> User, Admin;
    UserDelete { id: UserId } -> (), Admin;

    GroupList {} -> Vec<Group>, Admin;
    /// Creates a group, or changes the one with `id`.
    GroupSave { id: Option<GroupId>, name: String, members: Vec<UserId> } -> Group, Admin;
    GroupDelete { id: GroupId } -> (), Admin;

    /// Who may use a cluster, and how.
    AccessList { cluster: ClusterId } -> Vec<Access>, Configure;
    /// Users and groups by name, to share a cluster with. Shows names only.
    AccessNames { cluster: ClusterId } -> Vec<(Holder, String)>, Configure;
    /// `None` takes the access away.
    AccessSet { cluster: ClusterId, holder: Holder, rights: Option<Rights> } -> (), Configure;

    /// Newest first, before `before`.
    AuditPage { before: Option<i64>, limit: u32 } -> Vec<AuditEntry>, Admin;
}
