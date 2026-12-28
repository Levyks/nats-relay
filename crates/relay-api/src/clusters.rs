//! The clusters a console knows, and how to reach them.

use crate::{Rights, Time};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ClusterId(pub i64);

/// How Relay proves who it is. What is read back never holds a secret: the
/// backend sends [`Secret::Kept`] in its place.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Auth {
    #[default]
    None,
    Password {
        user: String,
        password: Secret,
    },
    Token {
        token: Secret,
    },
    /// The text of a `.creds` file.
    Credentials {
        file: Secret,
    },
    /// An NKey seed.
    NKey {
        seed: Secret,
    },
}

/// A secret on its way in.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Secret {
    /// The one that is stored stays. All that is ever sent out.
    #[default]
    Kept,
    New(String),
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Kept => "Kept",
            Self::New(_) => "New(…)",
        })
    }
}

/// What a person enters to register a cluster.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClusterConfig {
    pub name: String,
    /// `nats://host:4222`, one for each known server. `tls://` asks for TLS.
    pub urls: Vec<String>,
    pub auth: Auth,
    /// Of the system account, for what the whole cluster knows. Optional.
    pub system: Auth,
    /// `http://host:8222`, one for each server. Optional.
    pub monitoring: Vec<String>,
    /// Certificates of an authority of one's own, as PEM.
    pub tls_ca: Option<String>,
    /// The JetStream domain, if it is not the default one.
    pub js_domain: Option<String>,
    /// Marks an environment to be careful with, in the colour of a warning.
    pub production: bool,
    /// Nothing can be changed through Relay, whatever a user may do.
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Link {
    /// Not asked for since the console started.
    Idle,
    Connecting,
    Connected {
        server: String,
        version: String,
        rtt_us: Option<u64>,
    },
    Lost {
        since: Time,
        error: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cluster {
    pub id: ClusterId,
    pub name: String,
    pub production: bool,
    pub read_only: bool,
    /// What the caller may do. Where `read_only` is set, `Publish` and `Manage` only
    /// hold for what Relay itself keeps, such as schemas and who has access.
    pub rights: Rights,
    pub link: Link,
}

/// What the credentials of a cluster turned out to allow.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Abilities {
    pub jetstream: bool,
    /// Metrics from the system account.
    pub system: bool,
    /// Metrics over HTTP.
    pub monitoring: bool,
    /// Why something above is missing, for the person who set it up.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    pub server: String,
    pub version: String,
    pub rtt_us: u64,
    pub abilities: Abilities,
}

crate::op::ops! {
    /// Those the caller may see.
    ClusterList {} -> Vec<Cluster>, SignedIn;
    ClusterGet { cluster: ClusterId } -> Cluster, View;
    /// The configuration, without secrets.
    ClusterConfigGet { cluster: ClusterId } -> ClusterConfig, Configure;
    /// Needs the right to add clusters. The caller may then manage it.
    ClusterAdd { config: ClusterConfig } -> ClusterId, SignedIn;
    /// A changed address needs its secrets again, so that nobody can send a stored
    /// one to a server of their own.
    ClusterChange { cluster: ClusterId, config: ClusterConfig } -> (), Configure;
    /// Forgets the cluster and what is stored about it. Changes nothing in NATS.
    ClusterForget { cluster: ClusterId } -> (), Configure;
    /// Tries a configuration without keeping it. With `like`, secrets that are
    /// `Kept` are those of that cluster, which the caller must be able to manage,
    /// and only for its own addresses. Needs the right to add clusters without it.
    ClusterTest { config: ClusterConfig, like: Option<ClusterId> } -> TestResult, SignedIn;
    ClusterAbilities { cluster: ClusterId } -> Abilities, View;
}
