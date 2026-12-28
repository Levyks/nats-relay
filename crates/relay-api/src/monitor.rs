//! The state of a cluster: servers, connections, problems and who gets a subject.

use crate::{ClusterId, Time};
use serde::{Deserialize, Serialize};

/// An answer that may lack some servers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Partial<T> {
    pub value: T,
    /// Servers that did not answer, with the reason.
    pub missing: Vec<(String, String)>,
    pub at: Time,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub version: String,
    pub address: String,
    /// Of one core: 250 is two and a half cores.
    pub cpu: f64,
    pub cores: u32,
    pub memory: u64,
    pub connections: u32,
    pub subscriptions: u32,
    pub slow_consumers: u64,
    pub in_msgs: u64,
    pub out_msgs: u64,
    pub in_bytes: u64,
    pub out_bytes: u64,
    pub started: Time,
    pub jetstream: Option<ServerStorage>,
    /// The leader of the JetStream metadata.
    pub meta_leader: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerStorage {
    pub memory: u64,
    pub max_memory: u64,
    pub store: u64,
    pub max_store: u64,
    pub streams: u32,
    pub consumers: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Danger,
}

/// What a problem or an event is about, so that a screen can link to it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Subject {
    Cluster,
    Server {
        id: String,
        name: String,
    },
    Connection {
        server: String,
        cid: u64,
        name: String,
    },
    Stream {
        name: String,
    },
    Consumer {
        stream: String,
        name: String,
    },
    Bucket {
        name: String,
    },
}

/// Something that needs attention. Facts only: a guess says that it is one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Problem {
    pub severity: Severity,
    pub about: Subject,
    pub what: Trouble,
    /// Since when Relay has seen it.
    pub since: Time,
}

/// The screens put these into words, in the language of the user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Trouble {
    /// `ack_pending` reached the limit, so NATS delivers nothing more.
    AckLimit {
        limit: i64,
    },
    /// Pending messages grew the whole time Relay looked.
    BacklogGrowing {
        pending: u64,
        per_second: f64,
    },
    ReplicaBehind {
        server: String,
        lag: u64,
    },
    ReplicaOffline {
        server: String,
    },
    NoLeader,
    StorageAlmostFull {
        used: u64,
        limit: u64,
    },
    SlowConsumer {
        count: u64,
    },
    ServerUnreachable {
        error: String,
    },
}

impl Subject {
    /// Its kind and name in English.
    pub fn english(&self) -> String {
        match self {
            Subject::Cluster => "The cluster".to_owned(),
            Subject::Server { name, .. } => format!("Server {name}"),
            Subject::Connection { name, cid, .. } => format!("Connection {name} ({cid})"),
            Subject::Stream { name } => format!("Stream {name}"),
            Subject::Consumer { stream, name } => format!("Consumer {name} of {stream}"),
            Subject::Bucket { name } => format!("Bucket {name}"),
        }
    }
}

impl Problem {
    /// The problem in a line of English, for events and for programs.
    pub fn english(&self) -> String {
        let what = match &self.what {
            Trouble::AckLimit { limit } => format!("reached its limit of {limit} unacknowledged"),
            Trouble::BacklogGrowing { pending, .. } => {
                format!("has a growing backlog of {pending} messages")
            }
            Trouble::ReplicaBehind { server, lag } => {
                format!("has a replica on {server} that is {lag} behind")
            }
            Trouble::ReplicaOffline { server } => {
                format!("has a replica on {server} that is offline")
            }
            Trouble::NoLeader => "has no leader".into(),
            Trouble::StorageAlmostFull { .. } => "has almost no storage left".into(),
            Trouble::SlowConsumer { count } => format!("dropped {count} slow consumers"),
            Trouble::ServerUnreachable { error } => format!("cannot be reached: {error}"),
        };
        format!("{} {what}", self.about.english())
    }
}

/// Totals and rates over the whole cluster.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Overview {
    pub servers: Vec<Server>,
    pub connections: u32,
    pub subscriptions: u32,
    /// `None` without JetStream.
    pub streams: Option<u32>,
    pub consumers: Option<u32>,
    pub messages: Option<u64>,
    pub problems: Vec<Problem>,
}

/// Rates per second at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub at: Time,
    pub in_msgs: f64,
    pub out_msgs: f64,
    pub in_bytes: f64,
    pub out_bytes: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Connection {
    /// The id of its server, and its number there.
    pub server: String,
    pub server_name: String,
    pub cid: u64,
    pub name: String,
    pub ip: String,
    pub port: u16,
    pub account: String,
    pub user: String,
    pub lang: String,
    pub version: String,
    pub tls: Option<String>,
    pub rtt_us: Option<u64>,
    pub started: Time,
    pub last_activity: Time,
    pub pending_bytes: u64,
    pub in_msgs: u64,
    pub out_msgs: u64,
    pub in_bytes: u64,
    pub out_bytes: u64,
    /// How many it has, also where `subscriptions` is left empty, as in a list.
    pub subscription_count: u32,
    pub subscriptions: Vec<Subscription>,
    /// When it closed and why, for one that is gone.
    pub closed: Option<(Time, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    pub subject: String,
    pub queue: Option<String>,
    pub delivered: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionOrder {
    #[default]
    Name,
    Newest,
    Subscriptions,
    Pending,
    InMsgs,
    OutMsgs,
    Rtt,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectionPage {
    pub rows: Vec<Connection>,
    pub total: u64,
    /// Connections Relay did not look at, because a search or an order that
    /// NATS cannot do itself stops at a limit.
    pub unseen: u64,
}

/// Who would get a message on a subject, as far as Relay can see.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reach {
    pub subscriptions: Vec<ReachSubscription>,
    /// Streams that would store it, with the pattern that matches.
    pub streams: Vec<(String, String)>,
    /// Consumers of those streams that would deliver it.
    pub consumers: Vec<(String, String)>,
    /// `false` where Relay cannot see all connections of the account.
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReachSubscription {
    pub pattern: String,
    pub queue: Option<String>,
    pub server: String,
    pub server_id: String,
    pub cid: u64,
    pub name: String,
}

/// One level of the tree of known subjects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubjectNode {
    /// The whole subject down to here.
    pub path: String,
    pub token: String,
    pub children: bool,
    pub subscriptions: u32,
    pub streams: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: u64,
    pub at: Time,
    pub severity: Severity,
    pub about: Subject,
    /// What NATS calls it, such as `io.nats.jetstream.advisory.v1.max_deliver`,
    /// or a name of Relay's own that starts with `relay.`.
    pub kind: String,
    /// One line in English, for kinds the screens have no words for.
    pub summary: String,
    pub json: Option<String>,
}

crate::op::ops! {
    OverviewGet { cluster: ClusterId } -> Partial<Overview>, View;
    /// What Relay saw while it was connected, at most `points` samples, oldest first.
    RateHistory { cluster: ClusterId, minutes: u32, points: u32 } -> Vec<Sample>, View;
    ServerList { cluster: ClusterId } -> Partial<Vec<Server>>, View;
    /// The raw answer of the server, as JSON. It names accounts and settings.
    ServerRaw { cluster: ClusterId, id: String } -> String, Configure;
    /// The NATS account that connections and their events are narrowed to for this
    /// caller, or `None` where all accounts are shown: to who manages the cluster.
    ScopeGet { cluster: ClusterId } -> Option<String>, View;
    ConnectionList {
        cluster: ClusterId,
        /// Words to look for in names, addresses, users and subjects.
        search: String,
        server: Option<String>,
        closed: bool,
        order: ConnectionOrder,
        offset: u64,
        limit: u32,
    } -> Partial<ConnectionPage>, View;
    ConnectionGet { cluster: ClusterId, server: String, cid: u64 } -> Connection, View;
    ReachOf { cluster: ClusterId, subject: String } -> Reach, View;
    /// The children of `under`, or the roots.
    SubjectTree { cluster: ClusterId, under: Option<String> } -> Vec<SubjectNode>, View;
    /// Newest first, before the event `before`.
    EventPage { cluster: ClusterId, before: Option<u64>, limit: u32 } -> Vec<Event>, View;
}
