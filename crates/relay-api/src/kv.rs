//! The key-value store.

use crate::jetstream::{Replica, Storage};
use crate::messages::Payload;
use crate::{Blob, ClusterId, Time};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BucketConfig {
    pub name: String,
    pub description: String,
    /// Revisions kept for each key, 1 to 64.
    pub history: u8,
    pub ttl_ms: Option<u64>,
    pub max_bytes: Option<u64>,
    pub max_value_size: Option<u32>,
    pub storage: Storage,
    pub replicas: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bucket {
    pub config: BucketConfig,
    /// Revisions and markers of deletion, not keys.
    pub entries: u64,
    pub bytes: u64,
    pub replicas: Vec<Replica>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Put,
    Delete,
    Purge,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyRow {
    pub key: String,
    pub revision: u64,
    pub at: Time,
    pub operation: Operation,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyPage {
    pub rows: Vec<KeyRow>,
    /// The key the next page comes after, if there is more.
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Revision {
    pub revision: u64,
    pub at: Time,
    pub operation: Operation,
    /// `None` for a deletion.
    pub value: Option<Payload>,
}

/// What must be true for a write to happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "if", rename_all = "snake_case")]
pub enum Expect {
    /// There is no such key.
    New,
    /// This is still its latest revision.
    Revision { revision: u64 },
    /// Nothing. The last one wins.
    Anything,
}

crate::op::ops! {
    BucketList { cluster: ClusterId } -> Vec<Bucket>, View;
    BucketGet { cluster: ClusterId, bucket: String } -> Bucket, View;
    BucketCreate { cluster: ClusterId, config: BucketConfig } -> (), Manage;
    BucketUpdate { cluster: ClusterId, config: BucketConfig } -> (), Manage;
    BucketDelete { cluster: ClusterId, bucket: String } -> (), Manage;

    /// Keys in order, after `after`.
    KeyList {
        cluster: ClusterId,
        bucket: String,
        /// Part of a key, or a pattern with `*` and `>`.
        search: String,
        deleted: bool,
        after: Option<String>,
        limit: u32,
    } -> KeyPage, View;
    /// The revisions that are kept, newest first.
    KeyHistory { cluster: ClusterId, bucket: String, key: String } -> Vec<Revision>, View;
    /// Answers the new revision, or `Conflict`.
    KeyPut {
        cluster: ClusterId,
        bucket: String,
        key: String,
        value: Blob,
        expect: Expect,
    } -> u64, Publish;
    /// Leaves a marker; older revisions stay.
    KeyDelete { cluster: ClusterId, bucket: String, key: String, expect: Expect } -> (), Publish;
    /// Older revisions go as well.
    KeyPurge { cluster: ClusterId, bucket: String, key: String, expect: Expect } -> (), Manage;
    /// Writes the value of a kept revision again, all of it, as a new revision.
    KeyRestore {
        cluster: ClusterId,
        bucket: String,
        key: String,
        revision: u64,
        expect: Expect,
    } -> u64, Publish;
    /// The whole value of a revision, for a download.
    KeyBody { cluster: ClusterId, bucket: String, key: String, revision: u64 } -> Blob, View;
}
