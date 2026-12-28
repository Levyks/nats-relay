//! What is in a message, and sending one.

use crate::{Blob, ClusterId, Right, Rights, Time, UserId};
use serde::{Deserialize, Serialize};

/// A body, read as well as Relay can.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Payload {
    /// The size of all of it.
    pub size: u64,
    /// The bytes, at most [`Payload::SHOWN`] of them.
    pub bytes: Blob,
    pub read: Reading,
    /// How it was found out, for the tab that explains it.
    pub steps: Vec<Step>,
}

impl Payload {
    /// Longer bodies are cut on their way to the screen, and downloaded whole.
    pub const SHOWN: usize = 256 * 1024;

    pub fn is_cut(&self) -> bool {
        self.size > self.bytes.0.len() as u64
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "as", rename_all = "snake_case")]
pub enum Reading {
    Empty,
    /// JSON text, indented.
    Json {
        text: String,
    },
    Text {
        text: String,
    },
    /// Protobuf, as JSON. More than one for a batch.
    Protobuf {
        type_name: String,
        messages: Vec<String>,
        unknown_fields: bool,
    },
    /// Bytes that nothing fits.
    Binary,
    /// A rule applies but the bytes do not follow it.
    Failed {
        type_name: Option<String>,
        error: String,
    },
}

/// One thing Relay concluded, such as the message type from a token of the subject.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub what: String,
    pub from: String,
    pub result: String,
}

/// How the text in an editor becomes bytes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "as", rename_all = "snake_case")]
pub enum Encoding {
    /// JSON is encoded as the message type the subject asks for, if there is one,
    /// and otherwise sent as it is.
    #[default]
    Auto,
    Text,
    Hex,
    Base64,
    Protobuf {
        type_name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Draft {
    pub subject: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub encoding: Encoding,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Published {
    /// The stream and sequence that confirmed it, if a stream was asked to.
    pub stored: Option<(String, u64)>,
    pub duplicate: bool,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub took_us: u64,
    pub subject: String,
    pub headers: Vec<(String, String)>,
    pub payload: Payload,
}

/// A draft that was kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedDraft {
    pub id: i64,
    pub name: String,
    pub draft: Draft,
    pub request: bool,
    /// Everybody who may view the cluster sees it.
    pub shared: bool,
    pub owner: Option<UserId>,
    pub changed: Time,
}

/// What sending this takes besides the right to publish, for it can change what NATS
/// keeps or how it runs. A key of a bucket (`$KV.<bucket>.<key>`) takes the right to
/// write keys, and every other subject whose first part begins with `$` all that there
/// are in NATS. A rollup header lets a message take the place of those before it.
pub fn takes(subject: &str, headers: &[(String, String)]) -> Rights {
    let mut parts = subject.split('.');
    let first = parts.next().unwrap_or_default();
    let subject = if first == "$KV" && parts.count() >= 2 {
        Rights::of(&[Right::Keys])
    } else if first.starts_with('$') {
        Rights::MANAGE
    } else {
        Rights::NONE
    };
    let rollup = headers
        .iter()
        .any(|(name, _)| name.trim().eq_ignore_ascii_case("Nats-Rollup"));
    if rollup {
        subject.and(Rights::of(&[Right::Delete]))
    } else {
        subject
    }
}

crate::op::ops! {
    /// With `confirm`, waits for a stream to store it.
    Publish { cluster: ClusterId, draft: Draft, confirm: bool } -> Published, Publish;
    Request { cluster: ClusterId, draft: Draft, timeout_ms: u32 } -> Reply, Publish;
    /// The bytes a draft would send, without sending it.
    EncodeDraft { cluster: ClusterId, draft: Draft } -> Payload, View;
    DraftList { cluster: ClusterId } -> Vec<SavedDraft>, View;
    /// Creates one, or changes the caller's own with `id`.
    DraftSave {
        cluster: ClusterId,
        id: Option<i64>,
        name: String,
        draft: Draft,
        request: bool,
        shared: bool,
    } -> i64, View;
    DraftDelete { cluster: ClusterId, id: i64 } -> (), View;
}
