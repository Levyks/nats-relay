//! The key-value store.
//!
//! A bucket is the stream `KV_<bucket>`, a key the subject `$KV.<bucket>.<key>`.

use crate::hub::{Nats, PATIENCE};
use crate::read::read_payload;
use crate::{Backend, Result, Tap};
use async_nats::jetstream::consumer::{self, AckPolicy, DeliverPolicy, ReplayPolicy};
use async_nats::jetstream::context::GetStreamErrorKind;
use async_nats::jetstream::kv;
use async_nats::jetstream::stream::{Info, StorageType, Stream};
use async_nats::jetstream::{ErrorCode, Message};
use futures_util::StreamExt as _;
use relay_api::Code;
use relay_api::jetstream::{Replica, Storage};
use relay_api::kv::*;
use relay_api::{ApiError, Blob, Caller, ClusterId, Handle, LiveEvent, Time};
use std::collections::BTreeSet;
use std::time::Duration;

/// The most buckets that are listed.
const BUCKETS: usize = 1000;
/// The most keys in one page.
const PAGE: usize = 500;
/// How many times a page's size may be looked through to skip deleted keys.
const SKIP: usize = 5;

/// What NATS says, as it says it.
fn nats(error: impl std::fmt::Display) -> ApiError {
    let text = error.to_string();
    if text.contains("timed out") {
        ApiError::Timeout(Code::NatsTimeoutWhy.with(&[&text]))
    } else {
        ApiError::Nats(text)
    }
}

fn no_bucket(name: &str) -> ApiError {
    ApiError::NotFound(Code::NoBucket.with(&[&name]))
}

fn check_bucket(name: &str) -> Result<()> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if name.is_empty() || !name.chars().all(plain) {
        return Err(ApiError::Invalid(Code::BucketName.say()));
    }
    Ok(())
}

fn check_key(key: &str) -> Result<()> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-/_=.".contains(c);
    if key.is_empty() || !key.chars().all(plain) || key.split('.').any(str::is_empty) {
        return Err(ApiError::Invalid(Code::KeyName.say()));
    }
    Ok(())
}

async fn stream_of(nats_: &Nats, bucket: &str) -> Result<Stream<Info>> {
    check_bucket(bucket)?;
    match nats_.js.get_stream(format!("KV_{bucket}")).await {
        Ok(stream) => Ok(stream),
        Err(error) => match error.kind() {
            GetStreamErrorKind::JetStream(e) if e.error_code() == ErrorCode::STREAM_NOT_FOUND => {
                Err(no_bucket(bucket))
            }
            _ => Err(nats(error)),
        },
    }
}

async fn store_of(nats_: &Nats, bucket: &str) -> Result<kv::Store> {
    // Asked first only to tell a missing bucket from other faults.
    stream_of(nats_, bucket).await?;
    nats_.js.get_key_value(bucket).await.map_err(nats)
}

fn millis(nanos: i128) -> Time {
    Time((nanos / 1_000_000) as i64)
}

fn limit_of(value: i64) -> Option<u64> {
    u64::try_from(value).ok().filter(|v| *v > 0)
}

fn bucket_of(info: &Info) -> Option<Bucket> {
    let config = &info.config;
    let name = config.name.strip_prefix("KV_")?.to_owned();
    let replicas = info.cluster.as_ref().map_or_else(Vec::new, |cluster| {
        let leader = cluster.leader.iter().map(|server| Replica {
            server: server.clone(),
            leader: true,
            current: true,
            offline: false,
            lag: 0,
            active_ms: None,
        });
        let others = cluster.replicas.iter().map(|peer| Replica {
            server: peer.name.clone(),
            leader: false,
            current: peer.current,
            offline: peer.offline,
            lag: peer.lag.unwrap_or(0),
            active_ms: Some(peer.active.as_millis() as u64),
        });
        leader.chain(others).collect()
    });
    Some(Bucket {
        config: BucketConfig {
            name,
            description: config.description.clone().unwrap_or_default(),
            history: config.max_messages_per_subject.clamp(0, 64) as u8,
            ttl_ms: Some(config.max_age.as_millis() as u64).filter(|ms| *ms > 0),
            max_bytes: limit_of(config.max_bytes),
            max_value_size: limit_of(config.max_message_size.into()).map(|v| v as u32),
            storage: match config.storage {
                StorageType::Memory => Storage::Memory,
                StorageType::File => Storage::File,
            },
            replicas: config.num_replicas as u32,
        },
        entries: info.state.messages,
        bytes: info.state.bytes,
        replicas,
    })
}

fn check_config(config: &BucketConfig) -> Result<()> {
    check_bucket(&config.name)?;
    if !(1..=64).contains(&config.history) {
        return Err(ApiError::Invalid("History is 1 to 64 revisions.".into()));
    }
    if config.replicas > 5 {
        return Err(ApiError::Invalid("A bucket has 1 to 5 replicas.".into()));
    }
    Ok(())
}

fn storage_of(storage: Storage) -> StorageType {
    match storage {
        Storage::File => StorageType::File,
        Storage::Memory => StorageType::Memory,
    }
}

/// -1 is no limit to NATS.
fn or_unlimited<T: TryInto<i64>>(value: Option<T>) -> i64 {
    value
        .and_then(|v| v.try_into().ok())
        .filter(|v| *v > 0)
        .unwrap_or(-1)
}

impl Handle<BucketList> for Backend {
    async fn handle(&self, _: &Caller, op: BucketList) -> Result<Vec<Bucket>> {
        let nats_ = self.nats(op.cluster).await?;
        let mut streams = nats_.js.streams();
        let mut buckets = Vec::new();
        while let Some(info) = streams.next().await {
            if let Some(bucket) = bucket_of(&info.map_err(nats)?) {
                buckets.push(bucket);
                if buckets.len() == BUCKETS {
                    break;
                }
            }
        }
        buckets.sort_by(|a, b| a.config.name.cmp(&b.config.name));
        Ok(buckets)
    }
}

impl Handle<BucketGet> for Backend {
    async fn handle(&self, _: &Caller, op: BucketGet) -> Result<Bucket> {
        let nats_ = self.nats(op.cluster).await?;
        let stream = stream_of(&nats_, &op.bucket).await?;
        bucket_of(stream.cached_info()).ok_or_else(|| no_bucket(&op.bucket))
    }
}

impl Handle<BucketCreate> for Backend {
    async fn handle(&self, _: &Caller, op: BucketCreate) -> Result<()> {
        let config = op.config;
        check_config(&config)?;
        let nats_ = self.nats(op.cluster).await?;
        // NATS accepts a second create with the same settings without a word.
        match stream_of(&nats_, &config.name).await {
            Ok(_) => {
                return Err(ApiError::Conflict(Code::BucketExists.with(&[&config.name])));
            }
            Err(ApiError::NotFound(_)) => {}
            Err(error) => return Err(error),
        }
        let made = kv::Config {
            bucket: config.name,
            description: config.description,
            history: config.history.into(),
            max_age: Duration::from_millis(config.ttl_ms.unwrap_or(0)),
            max_bytes: or_unlimited(config.max_bytes),
            max_value_size: or_unlimited(config.max_value_size) as i32,
            storage: storage_of(config.storage),
            num_replicas: config.replicas.max(1) as usize,
            ..kv::Config::default()
        };
        nats_.js.create_key_value(made).await.map_err(nats)?;
        Ok(())
    }
}

impl Handle<BucketUpdate> for Backend {
    async fn handle(&self, _: &Caller, op: BucketUpdate) -> Result<()> {
        let new = op.config;
        check_config(&new)?;
        let nats_ = self.nats(op.cluster).await?;
        let stream = stream_of(&nats_, &new.name).await?;
        // Changed in place, so that what the form does not show stays.
        let mut config = stream.cached_info().config.clone();
        if config.storage != storage_of(new.storage) {
            return Err(ApiError::Invalid(
                "The storage of a bucket cannot be changed.".into(),
            ));
        }
        config.description = Some(new.description).filter(|d| !d.is_empty());
        config.max_messages_per_subject = new.history.into();
        config.max_age = Duration::from_millis(new.ttl_ms.unwrap_or(0));
        // NATS wants the window of duplicates no longer than the age.
        let window = Duration::from_secs(120);
        config.duplicate_window = match config.max_age {
            Duration::ZERO => window,
            age => age.min(window),
        };
        config.max_bytes = or_unlimited(new.max_bytes);
        config.max_message_size = or_unlimited(new.max_value_size) as i32;
        config.num_replicas = new.replicas.max(1) as usize;
        nats_.js.update_stream(config).await.map_err(nats)?;
        Ok(())
    }
}

impl Handle<BucketDelete> for Backend {
    async fn handle(&self, _: &Caller, op: BucketDelete) -> Result<()> {
        let nats_ = self.nats(op.cluster).await?;
        stream_of(&nats_, &op.bucket).await?;
        nats_.js.delete_key_value(&op.bucket).await.map_err(nats)?;
        Ok(())
    }
}

/// What a message of a bucket says about its key, without the value.
fn row_of(bucket: &str, message: &Message) -> Option<KeyRow> {
    let key = message
        .subject
        .as_str()
        .strip_prefix("$KV.")?
        .strip_prefix(bucket)?
        .strip_prefix('.')?;
    let info = message.info().ok()?;
    let headers = message.headers.as_ref();
    let header = |name: &str| headers.and_then(|h| h.get(name)).map(|v| v.as_str());
    let size = header("Nats-Msg-Size").and_then(|v| v.parse().ok());
    Some(KeyRow {
        key: key.to_owned(),
        revision: info.stream_sequence,
        at: millis(info.published.unix_timestamp_nanos()),
        operation: operation_of(header),
        size: size.unwrap_or(message.payload.len() as u64),
    })
}

fn operation_of<'a>(header: impl Fn(&str) -> Option<&'a str>) -> Operation {
    match (header("KV-Operation"), header("Nats-Marker-Reason")) {
        (Some("DEL"), _) => Operation::Delete,
        (Some("PURGE"), _) | (_, Some("MaxAge" | "Purge")) => Operation::Purge,
        (_, Some("Remove")) => Operation::Delete,
        _ => Operation::Put,
    }
}

/// Reads the newest (or every) message of some subjects, with a consumer that is
/// gone again afterwards. Its time to live cleans up if nobody waits for this.
async fn read_subjects(
    stream: &Stream<Info>,
    subjects: Vec<String>,
    deliver_policy: DeliverPolicy,
    headers_only: bool,
) -> Result<Vec<Message>> {
    let config = consumer::pull::Config {
        filter_subjects: subjects,
        deliver_policy,
        headers_only,
        ack_policy: AckPolicy::None,
        replay_policy: ReplayPolicy::Instant,
        memory_storage: true,
        inactive_threshold: Duration::from_secs(10),
        ..Default::default()
    };
    let consumer = stream.create_consumer(config).await.map_err(nats)?;
    let info = consumer.cached_info();
    let (name, pending) = (info.name.clone(), info.num_pending as usize);
    let read = async {
        let mut found = Vec::with_capacity(pending);
        if pending == 0 {
            return Ok(found);
        }
        // In a cluster the server Relay is connected to may hear of the new consumer
        // only after the answer that made it, and says "no responders" (503) until
        // then. The client gives that no type of its own, so every error before the
        // first message is tried again, for less than a second.
        let mut wait = Duration::from_millis(10);
        'again: loop {
            let fetch = consumer.fetch().max_messages(pending).expires(PATIENCE);
            let mut messages = fetch.messages().await.map_err(nats)?;
            while let Some(message) = messages.next().await {
                match message {
                    Ok(message) => found.push(message),
                    Err(error) if found.is_empty() && wait < Duration::from_millis(600) => {
                        tracing::debug!(%error, "reading again");
                        tokio::time::sleep(wait).await;
                        wait *= 2;
                        continue 'again;
                    }
                    Err(error) => return Err(nats(error)),
                }
                if found.len() == pending {
                    break;
                }
            }
            break;
        }
        Ok(found)
    }
    .await;
    if let Err(error) = stream.delete_consumer(&name).await {
        tracing::debug!(%error, "a consumer that will time out");
    }
    read
}

/// Which keys a search means.
struct Search {
    /// The subjects to ask about.
    filter: String,
    /// A part of a key, if the search is no pattern.
    part: Option<String>,
}

impl Search {
    fn new(bucket: &str, search: &str) -> Result<Self> {
        let search = search.trim();
        if search.contains(['*', '>']) {
            let tokens: Vec<_> = search.split('.').collect();
            let fine = tokens.iter().enumerate().all(|(at, token)| match *token {
                "*" => true,
                ">" => at + 1 == tokens.len(),
                token => check_key(token).is_ok(),
            });
            if !fine {
                return Err(ApiError::Invalid(
                    "A pattern is parts of a key, * for one part, and > at the end.".into(),
                ));
            }
            Ok(Self {
                filter: format!("$KV.{bucket}.{search}"),
                part: None,
            })
        } else {
            Ok(Self {
                filter: format!("$KV.{bucket}.>"),
                part: Some(search.to_lowercase()).filter(|p| !p.is_empty()),
            })
        }
    }

    fn matches(&self, key: &str) -> bool {
        self.part
            .as_ref()
            .is_none_or(|part| key.to_lowercase().contains(part))
    }
}

/// Keeps the `room` smallest keys after `after`, however many are offered.
struct Smallest<'a> {
    after: Option<&'a str>,
    room: usize,
    keys: BTreeSet<String>,
    /// Whether there were more than fit.
    cut: bool,
}

impl<'a> Smallest<'a> {
    fn new(after: Option<&'a str>, room: usize) -> Self {
        Self {
            after,
            room,
            keys: BTreeSet::new(),
            cut: false,
        }
    }

    fn offer(&mut self, key: &str) {
        if self.after.is_some_and(|after| key <= after) {
            return;
        }
        if self.keys.len() >= self.room {
            self.cut = true;
            if self.keys.last().is_some_and(|last| key >= last.as_str()) {
                return;
            }
            self.keys.pop_last();
        }
        self.keys.insert(key.to_owned());
    }
}

impl Handle<KeyList> for Backend {
    async fn handle(&self, _: &Caller, op: KeyList) -> Result<KeyPage> {
        let limit = (op.limit as usize).clamp(1, PAGE);
        let search = Search::new(&op.bucket, &op.search)?;
        let nats_ = self.nats(op.cluster).await?;
        let stream = stream_of(&nats_, &op.bucket).await?;
        // The keys come from the subjects of the stream (`STREAM.INFO` with a filter,
        // in pages of 100,000 names) and not from a watcher: that would deliver a
        // message for every key of the bucket to show one page, and leaves a consumer
        // to clean up. Only the smallest keys of the page are kept, so a million keys
        // cost ten answers and no memory. NATS gives the subjects in no order, so all
        // of them have to be seen for each page.
        let room = if op.deleted { limit } else { limit * SKIP };
        let mut smallest = Smallest::new(op.after.as_deref(), room);
        let prefix = format!("$KV.{}.", op.bucket);
        let mut subjects = stream
            .info_with_subjects(&search.filter)
            .await
            .map_err(nats)?;
        while let Some(subject) = subjects.next().await {
            let (subject, _) = subject.map_err(nats)?;
            if let Some(key) = subject.strip_prefix(&prefix)
                && search.matches(key)
            {
                smallest.offer(key);
            }
        }
        let cut = smallest.cut;
        let keys: Vec<String> = smallest.keys.into_iter().collect();
        let mut rows: Vec<KeyRow> = Vec::new();
        let mut looked = 0;
        // Only headers are read, for the page's keys: never a value.
        for chunk in keys.chunks(limit) {
            let subjects = chunk.iter().map(|key| format!("{prefix}{key}")).collect();
            let found =
                read_subjects(&stream, subjects, DeliverPolicy::LastPerSubject, true).await?;
            let mut found: Vec<KeyRow> = found
                .iter()
                .filter_map(|message| row_of(&op.bucket, message))
                .collect();
            found.sort_by(|a, b| a.key.cmp(&b.key));
            let room = limit - rows.len();
            let mut live = found
                .into_iter()
                .filter(|row| op.deleted || row.operation == Operation::Put);
            rows.extend(live.by_ref().take(room));
            // Stopped within the chunk: the next page starts after the last one shown.
            if live.next().is_some() {
                let after = rows.last().map(|row| row.key.clone());
                return Ok(KeyPage { rows, after });
            }
            looked += chunk.len();
            if rows.len() == limit {
                break;
            }
        }
        let more = cut || looked < keys.len();
        let after = more.then(|| keys[looked - 1].clone());
        Ok(KeyPage { rows, after })
    }
}

impl Handle<KeyHistory> for Backend {
    async fn handle(&self, _: &Caller, op: KeyHistory) -> Result<Vec<Revision>> {
        check_key(&op.key)?;
        let nats_ = self.nats(op.cluster).await?;
        let stream = stream_of(&nats_, &op.bucket).await?;
        let subject = format!("$KV.{}.{}", op.bucket, op.key);
        let messages = read_subjects(&stream, vec![subject.clone()], DeliverPolicy::All, false);
        let mut revisions = Vec::new();
        for message in messages.await? {
            let info = message.info().map_err(nats)?;
            let (revision, at) = (
                info.stream_sequence,
                millis(info.published.unix_timestamp_nanos()),
            );
            let headers = headers_of(message.headers.as_ref());
            let operation = operation_of(|name| {
                let found = headers.iter().find(|(n, _)| n == name);
                found.map(|(_, value)| value.as_str())
            });
            let value = match operation {
                Operation::Put => {
                    Some(read_payload(self, op.cluster, &subject, &headers, &message.payload).await)
                }
                _ => None,
            };
            revisions.push(Revision {
                revision,
                at,
                operation,
                value,
            });
        }
        revisions.sort_by_key(|r| std::cmp::Reverse(r.revision));
        Ok(revisions)
    }
}

pub(crate) fn headers_of(headers: Option<&async_nats::HeaderMap>) -> Vec<(String, String)> {
    let Some(headers) = headers else {
        return Vec::new();
    };
    let mut all: Vec<(String, String)> = headers
        .iter()
        .flat_map(|(name, values)| {
            let name = name.to_string();
            values
                .iter()
                .map(move |value| (name.clone(), value.as_str().to_owned()))
        })
        .collect();
    // NATS keeps no order between names; the values of one name keep theirs.
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

/// The revision a key is at, deleted or not.
async fn current(store: &kv::Store, key: &str) -> Result<Option<(u64, bool)>> {
    let entry = store.entry(key).await.map_err(nats)?;
    Ok(entry.map(|e| (e.revision, e.operation == kv::Operation::Put)))
}

/// Why a write with a revision in mind did not happen.
async fn changed(store: &kv::Store, key: &str, revision: u64) -> ApiError {
    match current(store, key).await {
        Ok(Some((now, _))) => ApiError::Conflict(Code::KeyChanged.with(&[&revision, &now])),
        Ok(None) => ApiError::Conflict(Code::KeyGone.with(&[&revision])),
        Err(error) => error,
    }
}

async fn update_failed(
    store: &kv::Store,
    key: &str,
    revision: u64,
    error: kv::UpdateError,
) -> ApiError {
    match error.kind() {
        kv::UpdateErrorKind::WrongLastRevision => changed(store, key, revision).await,
        _ => nats(with_source(&error)),
    }
}

/// An error of the client with what caused it, which holds NATS's own words.
pub(crate) fn with_source(error: &dyn std::error::Error) -> String {
    match error.source() {
        Some(source) => format!("{error}: {source}"),
        None => error.to_string(),
    }
}

fn exists(revision: u64) -> ApiError {
    ApiError::Conflict(Code::KeyExists.with(&[&revision]))
}

/// Writes `value` to a key as far as `expect` allows, and answers the new revision.
async fn write(store: &kv::Store, key: &str, value: bytes::Bytes, expect: Expect) -> Result<u64> {
    match expect {
        Expect::New => match store.create(key, value).await {
            Ok(revision) => Ok(revision),
            Err(error) if error.kind() == kv::CreateErrorKind::AlreadyExists => {
                let now = current(store, key).await?;
                Err(exists(now.map_or(0, |(revision, _)| revision)))
            }
            Err(error) => Err(nats(with_source(&error))),
        },
        Expect::Revision { revision } => match store.update(key, value, revision).await {
            Ok(new) => Ok(new),
            Err(error) => Err(update_failed(store, key, revision, error).await),
        },
        Expect::Anything => store
            .put(key, value)
            .await
            .map_err(|error| nats(with_source(&error))),
    }
}

impl Handle<KeyPut> for Backend {
    async fn handle(&self, _: &Caller, op: KeyPut) -> Result<u64> {
        check_key(&op.key)?;
        let nats_ = self.nats(op.cluster).await?;
        let store = store_of(&nats_, &op.bucket).await?;
        write(&store, &op.key, op.value.0.into(), op.expect).await
    }
}

/// The value of one kept revision of a key, all of it.
async fn kept_value(store: &kv::Store, key: &str, revision: u64) -> Result<bytes::Bytes> {
    check_key(key)?;
    let found = store
        .entry_for_revision(key, revision)
        .await
        .map_err(nats)?;
    match found {
        Some(entry) if entry.operation == kv::Operation::Put => Ok(entry.value),
        Some(_) => Err(ApiError::Invalid(format!(
            "Revision {revision} is a deletion and has no value."
        ))),
        None => Err(ApiError::NotFound(Code::NoRevision.with(&[&revision]))),
    }
}

impl Handle<KeyRestore> for Backend {
    async fn handle(&self, _: &Caller, op: KeyRestore) -> Result<u64> {
        let nats_ = self.nats(op.cluster).await?;
        let store = store_of(&nats_, &op.bucket).await?;
        let value = kept_value(&store, &op.key, op.revision).await?;
        write(&store, &op.key, value, op.expect).await
    }
}

impl Handle<KeyBody> for Backend {
    async fn handle(&self, _: &Caller, op: KeyBody) -> Result<Blob> {
        let nats_ = self.nats(op.cluster).await?;
        let store = store_of(&nats_, &op.bucket).await?;
        let value = kept_value(&store, &op.key, op.revision).await?;
        Ok(Blob(value.to_vec()))
    }
}

impl Backend {
    /// A deletion, or a purge, as far as `expect` allows.
    async fn remove(
        &self,
        cluster: ClusterId,
        bucket: &str,
        key: &str,
        expect: Expect,
        purge: bool,
    ) -> Result<()> {
        check_key(key)?;
        let nats_ = self.nats(cluster).await?;
        let store = store_of(&nats_, bucket).await?;
        let revision = match expect {
            Expect::New => {
                return match current(&store, key).await? {
                    Some((revision, true)) => Err(exists(revision)),
                    _ => Ok(()),
                };
            }
            Expect::Revision { revision } => Some(revision),
            Expect::Anything => None,
        };
        let done = if purge {
            store.purge_expect_revision(key, revision).await
        } else {
            store.delete_expect_revision(key, revision).await
        };
        match (done, revision) {
            (Ok(()), _) => Ok(()),
            (Err(error), Some(revision)) => Err(update_failed(&store, key, revision, error).await),
            (Err(error), None) => Err(nats(with_source(&error))),
        }
    }
}

impl Handle<KeyDelete> for Backend {
    async fn handle(&self, _: &Caller, op: KeyDelete) -> Result<()> {
        self.remove(op.cluster, &op.bucket, &op.key, op.expect, false)
            .await
    }
}

impl Handle<KeyPurge> for Backend {
    async fn handle(&self, _: &Caller, op: KeyPurge) -> Result<()> {
        self.remove(op.cluster, &op.bucket, &op.key, op.expect, true)
            .await
    }
}

/// Deletes a consumer when the listener goes. Should that not happen, or should the
/// consumer have been made anew after a gap, NATS removes it after 30 seconds.
struct Forget {
    stream: Stream<Info>,
    name: String,
}

impl Drop for Forget {
    fn drop(&mut self) {
        let (stream, name) = (self.stream.clone(), std::mem::take(&mut self.name));
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { stream.delete_consumer(&name).await });
        }
    }
}

/// Changes from now on, without their values. The consumer goes with the listener.
pub(crate) async fn listen(
    backend: &Backend,
    cluster: ClusterId,
    bucket: String,
    pattern: String,
    tap: Tap,
) -> Result<()> {
    let pattern = match pattern.trim() {
        "" => ">",
        pattern => pattern,
    };
    // A part of a key is matched here, as in the list.
    let search = Search::new(&bucket, if pattern == ">" { "" } else { pattern })?;
    let nats_ = backend.nats(cluster).await?;
    let stream = stream_of(&nats_, &bucket).await?;
    let config = consumer::push::OrderedConfig {
        deliver_subject: nats_.client.new_inbox(),
        filter_subject: search.filter.clone(),
        headers_only: true,
        deliver_policy: DeliverPolicy::New,
        replay_policy: ReplayPolicy::Instant,
        ..Default::default()
    };
    let consumer = stream.create_consumer(config).await.map_err(nats)?;
    let _forget = Forget {
        stream: stream.clone(),
        name: consumer.cached_info().name.clone(),
    };
    let mut messages = consumer.messages().await.map_err(nats)?;
    if !tap.send(LiveEvent::Started) {
        return Ok(());
    }
    while let Some(message) = messages.next().await {
        let message = message.map_err(nats)?;
        let Some(row) = row_of(&bucket, &message) else {
            continue;
        };
        if search.matches(&row.key) && !tap.send(LiveEvent::Key(row)) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_keeps_the_smallest_keys_in_order_however_many_there_are() {
        let mut smallest = Smallest::new(Some("key.000010"), 3);
        // A million keys, out of order.
        for i in 0..1_000_000_u64 {
            smallest.offer(&format!("key.{:06}", (i * 999_983) % 1_000_000));
        }
        assert!(smallest.cut);
        let keys: Vec<_> = smallest.keys.iter().map(String::as_str).collect();
        assert_eq!(keys, ["key.000011", "key.000012", "key.000013"]);

        let mut few = Smallest::new(None, 3);
        few.offer("b");
        few.offer("a");
        assert!(!few.cut);
        assert_eq!(few.keys.into_iter().collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    fn a_search_is_a_part_or_a_pattern() {
        let part = Search::new("B", "Ord").unwrap();
        assert_eq!(part.filter, "$KV.B.>");
        assert!(part.matches("shop.orders") && !part.matches("shop.users"));
        let pattern = Search::new("B", "shop.*.total").unwrap();
        assert_eq!(pattern.filter, "$KV.B.shop.*.total");
        assert!(Search::new("B", "a.>.b").is_err());
        assert!(Search::new("B", "a b.*").is_err());
    }

    #[test]
    fn names_are_checked_before_they_become_subjects() {
        for key in ["a", "a.b-c_d=e/f"] {
            assert!(check_key(key).is_ok(), "{key}");
        }
        for key in ["", ".a", "a.", "a..b", "a b", "a.*", "a.>"] {
            assert!(check_key(key).is_err(), "{key}");
        }
        assert!(check_bucket("orders_1").is_ok());
        assert!(check_bucket("a.b").is_err());
    }
}
