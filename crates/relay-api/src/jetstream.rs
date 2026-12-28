//! Streams, their consumers and the messages they keep.

use crate::messages::Payload;
use crate::{Blob, ClusterId, Time};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Retention {
    #[default]
    Limits,
    Interest,
    WorkQueue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Storage {
    #[default]
    File,
    Memory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Discard {
    #[default]
    Old,
    New,
}

/// The settings that the form offers. The rest is in the raw JSON.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StreamConfig {
    pub name: String,
    pub description: String,
    pub subjects: Vec<String>,
    pub retention: Retention,
    pub storage: Storage,
    pub discard: Discard,
    pub replicas: u32,
    /// `None` is no limit, here and below.
    pub max_age_ms: Option<u64>,
    pub max_bytes: Option<u64>,
    pub max_messages: Option<u64>,
    pub max_messages_per_subject: Option<u64>,
    pub max_message_size: Option<u32>,
    pub duplicate_window_ms: u64,
    pub allow_direct: bool,
    pub allow_rollup: bool,
    pub deny_delete: bool,
    pub deny_purge: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replica {
    pub server: String,
    pub leader: bool,
    pub current: bool,
    pub offline: bool,
    pub lag: u64,
    /// Nanoseconds are not worth it: milliseconds since it was last heard of.
    pub active_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stream {
    pub config: StreamConfig,
    pub created: Time,
    pub messages: u64,
    pub bytes: u64,
    pub first_seq: u64,
    pub last_seq: u64,
    pub first_at: Option<Time>,
    pub last_at: Option<Time>,
    pub deleted: u64,
    pub subjects_seen: Option<u64>,
    pub consumers: u32,
    /// Empty on a server without a cluster.
    pub replicas: Vec<Replica>,
    /// Holds a bucket of the key-value or the object store.
    pub backing: bool,
    /// The names of the streams it copies from.
    pub mirror: Option<String>,
    pub sources: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AckPolicy {
    #[default]
    Explicit,
    All,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum DeliverPolicy {
    #[default]
    All,
    Last,
    New,
    LastPerSubject,
    Sequence {
        seq: u64,
    },
    Time {
        at: Time,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ConsumerConfig {
    /// Empty for one that NATS names and forgets again.
    pub name: String,
    pub description: String,
    pub filters: Vec<String>,
    pub ack: AckPolicy,
    pub ack_wait_ms: u64,
    pub deliver: DeliverPolicy,
    /// `None` is no limit.
    pub max_ack_pending: Option<i64>,
    pub max_deliver: Option<i64>,
    /// The subject of a push consumer; `None` for a pull consumer.
    pub push_to: Option<String>,
    pub queue: Option<String>,
    pub inactive_after_ms: Option<u64>,
    pub replicas: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Consumer {
    pub stream: String,
    pub config: ConsumerConfig,
    pub created: Time,
    /// Not delivered yet.
    pub pending: u64,
    /// Delivered and not acknowledged yet.
    pub ack_pending: u64,
    pub redelivered: u64,
    /// Pull requests that wait for a message.
    pub waiting: u64,
    pub delivered_seq: u64,
    pub ack_floor_seq: u64,
    pub last_delivered: Option<Time>,
    pub last_ack: Option<Time>,
    /// Whether anybody listens to a push consumer.
    pub push_bound: bool,
    pub paused_until: Option<Time>,
    pub replicas: Vec<Replica>,
}

/// The streams of a cluster, or the first of them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StreamPage {
    pub rows: Vec<Stream>,
    /// The list stops at a limit and NATS has more.
    pub more: bool,
}

/// Consumers, or the first of them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ConsumerPage {
    pub rows: Vec<Consumer>,
    /// The list stops at a limit and NATS has more.
    pub more: bool,
}

/// Where to start reading a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "at", rename_all = "snake_case")]
pub enum From {
    /// The newest messages, newest first.
    #[default]
    Newest,
    /// Back from this one, without it.
    Before {
        seq: u64,
    },
    /// On from this one, with it, oldest first.
    Sequence {
        seq: u64,
    },
    Time {
        time: Time,
    },
}

/// A message without its body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRow {
    pub seq: u64,
    pub at: Time,
    pub subject: String,
    pub size: u64,
    /// The beginning of the decoded body, on one line.
    pub preview: String,
    /// The message type or the format it was read as.
    pub format: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessagePage {
    pub rows: Vec<MessageRow>,
    /// What was looked through to find them, for searches.
    pub scanned: u64,
    pub scanned_bytes: u64,
    /// Where the next page starts, if there is more.
    pub next: Option<From>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredMessage {
    pub seq: u64,
    pub at: Time,
    pub subject: String,
    pub headers: Vec<(String, String)>,
    pub payload: Payload,
}

crate::op::ops! {
    StreamList { cluster: ClusterId } -> StreamPage, View;
    StreamGet { cluster: ClusterId, stream: String } -> Stream, View;
    /// Configuration and state as NATS sends them, as JSON.
    StreamRaw { cluster: ClusterId, stream: String } -> String, View;
    StreamCreate { cluster: ClusterId, config: StreamConfig } -> (), Streams;
    /// Changes what the form shows and keeps every other setting.
    StreamUpdate { cluster: ClusterId, config: StreamConfig } -> (), Streams;
    StreamDelete { cluster: ClusterId, stream: String } -> (), Delete;
    /// Answers how many messages went.
    StreamPurge {
        cluster: ClusterId,
        stream: String,
        subject: Option<String>,
        /// Only those before this sequence.
        before: Option<u64>,
        /// All but this many. Not together with `before`.
        keep: Option<u64>,
    } -> u64, Delete;

    /// Reads without a consumer, so that nothing is acknowledged or moved on.
    MessageList {
        cluster: ClusterId,
        stream: String,
        from: From,
        /// A subject, with wildcards.
        subject: Option<String>,
        /// Words to look for in headers and decoded bodies.
        search: String,
        limit: u32,
        /// Stop after looking at this many.
        scan_limit: u32,
    } -> MessagePage, Read;
    MessageGet { cluster: ClusterId, stream: String, seq: u64 } -> StoredMessage, Read;
    MessageDelete { cluster: ClusterId, stream: String, seq: u64, erase: bool } -> (), Delete;
    /// The whole body, for a download.
    MessageBody { cluster: ClusterId, stream: String, seq: u64 } -> Blob, Read;

    /// Of one stream, or of all.
    ConsumerList { cluster: ClusterId, stream: Option<String> } -> ConsumerPage, View;
    ConsumerGet { cluster: ClusterId, stream: String, consumer: String } -> Consumer, View;
    ConsumerRaw { cluster: ClusterId, stream: String, consumer: String } -> String, View;
    ConsumerCreate { cluster: ClusterId, stream: String, config: ConsumerConfig } -> (), Consumers;
    ConsumerUpdate { cluster: ClusterId, stream: String, config: ConsumerConfig } -> (), Consumers;
    ConsumerDelete { cluster: ClusterId, stream: String, consumer: String } -> (), Consumers;
    /// `until: None` goes on.
    ConsumerPause {
        cluster: ClusterId,
        stream: String,
        consumer: String,
        until: Option<Time>,
    } -> (), Consumers;
}
