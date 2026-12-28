//! What the audit log says and how it is searched. The questions are in [`crate::access`].

use crate::Time;
use serde::{Deserialize, Serialize};

/// What an entry is about, to look for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditKind {
    /// Signing in and out.
    SignIn,
    /// Users, groups, tokens and who may do what.
    Access,
    /// Relay's own settings: clusters, schemas and profiles.
    Settings,
    /// Streams, consumers and buckets.
    Streams,
    /// Messages and keys that were sent, written or deleted.
    Contents,
    /// Contents that a program read with a token.
    Read,
}

impl AuditKind {
    pub const ALL: [Self; 6] = [
        Self::SignIn,
        Self::Access,
        Self::Settings,
        Self::Streams,
        Self::Contents,
        Self::Read,
    ];

    /// Those of this kind, by their names in the log.
    pub fn actions(self) -> impl Iterator<Item = &'static str> {
        let own = ACTIONS.iter().filter(move |(_, kind)| *kind == self);
        own.map(|(name, _)| *name)
    }

    /// `None` for an action of an older version that is no more.
    pub fn of(action: &str) -> Option<Self> {
        let found = ACTIONS.iter().find(|(name, _)| *name == action);
        found.map(|(_, kind)| *kind)
    }

    /// How many of the newest entries are kept. Each of the three has room of its own, so
    /// that a busy program or somebody who guesses passwords does not push out who
    /// deleted a stream.
    pub fn kept(self) -> u32 {
        match self {
            Self::SignIn => 20_000,
            Self::Read => 50_000,
            _ => 100_000,
        }
    }
}

/// All that is written down.
pub const ACTIONS: &[(&str, AuditKind)] = {
    use AuditKind::*;
    &[
        ("SignIn", SignIn),
        ("SignOut", SignIn),
        ("FirstAdmin", Access),
        ("ChangePassword", Access),
        ("UserSave", Access),
        ("UserDelete", Access),
        ("GroupSave", Access),
        ("GroupDelete", Access),
        ("AccessSet", Access),
        ("TokenCreate", Access),
        ("TokenDelete", Access),
        ("ClusterAdd", Settings),
        ("ClusterChange", Settings),
        ("ClusterForget", Settings),
        ("SchemaAdd", Settings),
        ("SchemaDelete", Settings),
        ("ProfileSave", Settings),
        ("ProfileDelete", Settings),
        ("ProfileSetOrder", Settings),
        ("StreamCreate", Streams),
        ("StreamUpdate", Streams),
        ("StreamDelete", Streams),
        ("StreamPurge", Streams),
        ("ConsumerCreate", Streams),
        ("ConsumerUpdate", Streams),
        ("ConsumerDelete", Streams),
        ("ConsumerPause", Streams),
        ("BucketCreate", Streams),
        ("BucketUpdate", Streams),
        ("BucketDelete", Streams),
        ("Publish", Contents),
        ("Request", Contents),
        ("MessageDelete", Contents),
        ("KeyPut", Contents),
        ("KeyDelete", Contents),
        ("KeyPurge", Contents),
        ("KeyRestore", Contents),
        ("MessageList", Read),
        ("MessageGet", Read),
        ("KeyHistory", Read),
    ]
};

/// Which entries to show. What is left empty does not matter.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuditFilter {
    /// Words that must all be in an entry: in its names, target or error, or as `also`.
    pub search: Vec<AuditWord>,
    pub user: Option<String>,
    /// Done by a program with a token, or by a person.
    pub program: Option<bool>,
    pub cluster: Option<String>,
    pub kind: Option<AuditKind>,
    pub failed: bool,
    pub from: Option<Time>,
    /// Without this moment.
    pub until: Option<Time>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuditWord {
    pub text: String,
    /// The actions that the screen calls by this word, in the language of the user.
    pub also: Vec<String>,
}

/// The names in the log, to choose from. Those of users and clusters that are gone too.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuditNames {
    pub users: Vec<String>,
    pub clusters: Vec<String>,
}
