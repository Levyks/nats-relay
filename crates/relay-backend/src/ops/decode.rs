//! Schemas, profiles and recorded calls.
//!
//! The schemas and profiles of a cluster are compiled once and kept until
//! something changes, so that reading a message touches no database. Recorded
//! calls belong to the caller who recorded them and live in memory only.

use crate::schema::{Profile as ProfileRow, Schema as SchemaRow, profiles, schemas};
use crate::{Backend, Result, Tap, now};
use futures_util::StreamExt as _;
use futures_util::stream::{SelectAll, select_all};
use queria_sqlite::prelude::*;
use relay_api::decode::*;
use relay_api::messages::Payload;
use relay_api::{ApiError, Caller, ClusterId, Handle, LiveEvent, Time, UserId};
use relay_decode::calls::{Limits, Recorder, Wire};
use relay_decode::payload::{self, Expect};
use relay_decode::{Schemas, rules, schema};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FILE_BYTES: usize = 256 << 10;
const FILES: usize = 2000;
const CLUSTER_BYTES: usize = 16 << 20;
const PROFILES: usize = 100;
/// Recordings kept at once, over all callers and clusters.
const RECORDINGS: usize = 32;
const CALLS_LISTED: u32 = 500;
/// How often a listener tells what changed.
const TICK: Duration = Duration::from_millis(250);

/// What reading a message of one cluster needs.
#[derive(Default)]
pub(crate) struct Compiled {
    pub schemas: Schemas,
    /// In their order.
    pub profiles: Vec<Profile>,
    /// Sources and when they changed, by path.
    files: BTreeMap<String, (String, i64)>,
}

struct Recording {
    calls: Mutex<Recorder>,
    /// Held by the one listener that records, so that two tabs do not record twice.
    writer: tokio::sync::Mutex<()>,
    used: Mutex<Instant>,
}

type Slot = Arc<tokio::sync::Mutex<Option<Arc<Compiled>>>>;
type Owner = (Option<i64>, ClusterId);

#[derive(Default)]
pub(crate) struct State {
    compiled: Mutex<HashMap<ClusterId, Slot>>,
    recordings: Mutex<HashMap<Owner, Arc<Recording>>>,
}

impl State {
    fn slot(&self, cluster: ClusterId) -> Slot {
        let mut all = self.compiled.lock().unwrap();
        all.entry(cluster).or_default().clone()
    }

    fn recording(&self, who: &Caller, cluster: ClusterId) -> Arc<Recording> {
        let user = match who {
            Caller::User(UserId(id)) => Some(*id),
            _ => None,
        };
        let mut all = self.recordings.lock().unwrap();
        if !all.contains_key(&(user, cluster)) && all.len() >= RECORDINGS {
            let idle = all
                .iter()
                .filter(|(_, r)| Arc::strong_count(r) == 1)
                .min_by_key(|(_, r)| *r.used.lock().unwrap())
                .map(|(key, _)| *key);
            if let Some(key) = idle {
                all.remove(&key);
            }
        }
        let recording = all.entry((user, cluster)).or_insert_with(|| {
            Arc::new(Recording {
                calls: Mutex::new(Recorder::new(Limits::default())),
                writer: tokio::sync::Mutex::new(()),
                used: Mutex::new(Instant::now()),
            })
        });
        *recording.used.lock().unwrap() = Instant::now();
        recording.clone()
    }
}

/// What the column `body` of a profile holds.
#[derive(Serialize, Deserialize)]
struct Body {
    #[serde(default)]
    position: i64,
    calls: Option<CallRules>,
    mappings: Vec<Mapping>,
}

fn broken(error: serde_json::Error) -> ApiError {
    ApiError::Internal(error.to_string())
}

async fn compile(files: Vec<(String, String)>) -> Result<Result<Schemas, schema::SchemaError>> {
    tokio::task::spawn_blocking(move || {
        Schemas::compile(files.iter().map(|(p, s)| (p.as_str(), s.as_str())))
    })
    .await
    .map_err(|error| ApiError::Internal(error.to_string()))
}

#[queries]
impl Backend {
    async fn schema_rows(&self, cluster: ClusterId) -> Result<Vec<SchemaRow>> {
        let ClusterId(id) = cluster;
        self.store
            .run(move |db| schemas().filter(|s| s.cluster_id == id).to_vec(db))
            .await
    }

    /// In their order.
    async fn profile_rows(&self, cluster: ClusterId) -> Result<Vec<(ProfileRow, Body)>> {
        let ClusterId(id) = cluster;
        let rows = self
            .store
            .run(move |db| profiles().filter(|p| p.cluster_id == id).to_vec(db))
            .await?;
        let mut rows = rows
            .into_iter()
            .map(|row| {
                let body: Body = serde_json::from_str(&row.body).map_err(broken)?;
                Ok((row, body))
            })
            .collect::<Result<Vec<_>>>()?;
        rows.sort_by_key(|(row, body)| (body.position, row.id));
        Ok(rows)
    }

    async fn load_compiled(&self, cluster: ClusterId) -> Result<Compiled> {
        let files: BTreeMap<String, (String, i64)> = self
            .schema_rows(cluster)
            .await?
            .into_iter()
            .map(|row| (row.path, (row.source, row.changed_ms)))
            .collect();
        let sources = files.iter().map(|(p, (s, _))| (p.clone(), s.clone()));
        let schemas = compile(sources.collect()).await?.unwrap_or_else(|error| {
            // Only what compiled is stored, so this is a change of the compiler.
            tracing::warn!(cluster = cluster.0, %error, "the stored schemas");
            Schemas::default()
        });
        let profiles = self.profile_rows(cluster).await?;
        let profiles = profiles.into_iter().map(|(row, body)| Profile {
            id: row.id,
            name: row.name,
            enabled: row.enabled,
            calls: body.calls,
            mappings: body.mappings,
        });
        Ok(Compiled {
            schemas,
            profiles: profiles.collect(),
            files,
        })
    }

    pub(crate) async fn compiled(&self, cluster: ClusterId) -> Result<Arc<Compiled>> {
        let slot = self.decode.slot(cluster);
        let mut slot = slot.lock().await;
        if let Some(compiled) = &*slot {
            return Ok(compiled.clone());
        }
        let compiled = Arc::new(self.load_compiled(cluster).await?);
        *slot = Some(compiled.clone());
        Ok(compiled)
    }
}

impl Handle<SchemaList> for Backend {
    async fn handle(&self, _: &Caller, op: SchemaList) -> Result<Vec<Schema>> {
        let compiled = self.compiled(op.cluster).await?;
        let list = compiled.files.iter().map(|(path, (_, changed))| {
            let file = compiled.schemas.file(path).cloned().unwrap_or_default();
            Schema {
                path: path.clone(),
                package: file.package,
                messages: file.messages,
                methods: file.methods,
                changed: Time(*changed),
            }
        });
        Ok(list.collect())
    }
}

impl Handle<SchemaSource> for Backend {
    async fn handle(&self, _: &Caller, op: SchemaSource) -> Result<String> {
        let compiled = self.compiled(op.cluster).await?;
        let found = compiled.files.get(&op.path);
        found
            .map(|(source, _)| source.clone())
            .ok_or_else(|| ApiError::NotFound(format!("There is no file {}.", op.path)))
    }
}

fn check_file(file: &SchemaFile) -> Result<()> {
    let path = file.path.as_str();
    let fine = path.ends_with(".proto")
        && path.len() <= 300
        && !path.contains(['\\', ':'])
        && !path.contains(char::is_control)
        && path.split('/').all(|p| !matches!(p, "" | "." | ".."));
    if !fine {
        return Err(ApiError::Invalid(format!(
            "\u{201c}{path}\u{201d} is not a path such as shop/v1/orders.proto."
        )));
    }
    if path.starts_with("google/protobuf/") {
        return Err(ApiError::Invalid(format!(
            "{path}: Google's own files are there already."
        )));
    }
    if file.source.len() > FILE_BYTES {
        return Err(ApiError::Invalid(format!("{path} is larger than 256 KB.")));
    }
    Ok(())
}

#[queries]
impl Handle<SchemaAdd> for Backend {
    async fn handle(&self, _: &Caller, op: SchemaAdd) -> Result<()> {
        if op.files.is_empty() || op.files.len() > FILES {
            return Err(ApiError::Invalid(format!("Add 1 to {FILES} files.")));
        }
        let slot = self.decode.slot(op.cluster);
        // Held until the end, so that two changes do not pass each other.
        let mut slot = slot.lock().await;
        let mut all: BTreeMap<String, String> = self
            .schema_rows(op.cluster)
            .await?
            .into_iter()
            .map(|row| (row.path, row.source))
            .collect();
        let mut new = BTreeMap::new();
        for file in op.files {
            check_file(&file)?;
            new.insert(file.path, file.source);
        }
        all.extend(new.clone());
        if all.len() > FILES {
            return Err(ApiError::Invalid(format!(
                "A cluster has at most {FILES} files."
            )));
        }
        if all.values().map(String::len).sum::<usize>() > CLUSTER_BYTES {
            return Err(ApiError::Invalid(
                "The files of a cluster have at most 16 MB together.".into(),
            ));
        }
        if let Err(error) = compile(all.into_iter().collect()).await? {
            return Err(ApiError::Invalid(error.to_string()));
        }
        let (cluster_id, changed_ms) = (op.cluster.0, now().0);
        self.store
            .run(move |db| {
                db.write(|tx| {
                    for (path, source) in &new {
                        let (path, source) = (path.clone(), source.clone());
                        upsert!(SchemaRow {
                            cluster_id,
                            path,
                            source,
                            changed_ms
                        })
                        .run(tx)?;
                    }
                    Ok(())
                })
            })
            .await?;
        *slot = None;
        Ok(())
    }
}

#[queries]
impl Handle<SchemaDelete> for Backend {
    async fn handle(&self, _: &Caller, op: SchemaDelete) -> Result<()> {
        let slot = self.decode.slot(op.cluster);
        let mut slot = slot.lock().await;
        let rows = self.schema_rows(op.cluster).await?;
        if !rows.iter().any(|row| row.path == op.path) {
            return Err(ApiError::NotFound(format!("There is no file {}.", op.path)));
        }
        let users: Vec<&str> = rows
            .iter()
            .filter(|row| row.path != op.path)
            .filter(|row| schema::imports(&row.path, &row.source).contains(&op.path))
            .map(|row| row.path.as_str())
            .collect();
        if !users.is_empty() {
            return Err(ApiError::Conflict(format!(
                "{} is imported by {}.",
                op.path,
                users.join(", ")
            )));
        }
        let (cluster, path) = (op.cluster.0, op.path);
        self.store
            .run(move |db| {
                schemas()
                    .filter(|s| s.cluster_id == cluster && s.path == path)
                    .delete(db)
            })
            .await?;
        *slot = None;
        Ok(())
    }
}

impl Handle<TypeNames> for Backend {
    async fn handle(&self, _: &Caller, op: TypeNames) -> Result<Vec<String>> {
        Ok(self.compiled(op.cluster).await?.schemas.type_names())
    }
}

impl Handle<TypeExample> for Backend {
    async fn handle(&self, _: &Caller, op: TypeExample) -> Result<String> {
        let compiled = self.compiled(op.cluster).await?;
        compiled.schemas.example(&op.type_name).ok_or_else(|| {
            ApiError::NotFound(format!("No schema declares the type {}.", op.type_name))
        })
    }
}

impl Handle<ProfileList> for Backend {
    async fn handle(&self, _: &Caller, op: ProfileList) -> Result<Vec<Profile>> {
        Ok(self.compiled(op.cluster).await?.profiles.clone())
    }
}

#[queries]
impl Handle<ProfileSave> for Backend {
    async fn handle(&self, _: &Caller, op: ProfileSave) -> Result<i64> {
        let profile = op.profile;
        rules::check_profile(&profile).map_err(ApiError::Invalid)?;
        let slot = self.decode.slot(op.cluster);
        let mut slot = slot.lock().await;
        let rows = self.profile_rows(op.cluster).await?;
        let position = match rows.iter().find(|(row, _)| row.id == profile.id) {
            Some((_, body)) => body.position,
            None if profile.id != 0 => {
                return Err(ApiError::NotFound("There is no such profile.".into()));
            }
            None if rows.len() >= PROFILES => {
                return Err(ApiError::Invalid(format!(
                    "A cluster has at most {PROFILES} profiles."
                )));
            }
            None => rows.iter().map(|(_, b)| b.position).max().unwrap_or(0) + 1,
        };
        let body = serde_json::to_string(&Body {
            position,
            calls: profile.calls,
            mappings: profile.mappings,
        })
        .map_err(broken)?;
        if body.len() > FILE_BYTES {
            return Err(ApiError::Invalid("The profile is too large.".into()));
        }
        let (cluster_id, id) = (op.cluster.0, profile.id);
        let (name, enabled) = (profile.name.trim().to_owned(), profile.enabled);
        let id = self
            .store
            .run(move |db| {
                if id == 0 {
                    return insert!(ProfileRow {
                        cluster_id,
                        name,
                        enabled,
                        body
                    })
                    .id(db);
                }
                profiles()
                    .filter(|p| p.id == id && p.cluster_id == cluster_id)
                    .update(db, |p| {
                        [
                            p.name.set(name.clone()),
                            p.enabled.set(enabled),
                            p.body.set(body.clone()),
                        ]
                    })?;
                Ok(id)
            })
            .await?;
        *slot = None;
        Ok(id)
    }
}

#[queries]
impl Handle<ProfileDelete> for Backend {
    async fn handle(&self, _: &Caller, op: ProfileDelete) -> Result<()> {
        let slot = self.decode.slot(op.cluster);
        let mut slot = slot.lock().await;
        let (cluster, id) = (op.cluster.0, op.id);
        self.store
            .run(move |db| {
                profiles()
                    .filter(|p| p.id == id && p.cluster_id == cluster)
                    .delete(db)
            })
            .await?;
        *slot = None;
        Ok(())
    }
}

#[queries]
impl Handle<ProfileSetOrder> for Backend {
    async fn handle(&self, _: &Caller, op: ProfileSetOrder) -> Result<()> {
        let slot = self.decode.slot(op.cluster);
        let mut slot = slot.lock().await;
        let rows = self.profile_rows(op.cluster).await?;
        let mut changed = Vec::new();
        for (row, mut body) in rows {
            // What is not named goes after what is.
            let at = op.ids.iter().position(|&id| id == row.id);
            body.position = at.unwrap_or(op.ids.len()) as i64 + 1;
            changed.push((row.id, serde_json::to_string(&body).map_err(broken)?));
        }
        self.store
            .run(move |db| {
                db.write(|tx| {
                    for (id, body) in &changed {
                        let id = *id;
                        profiles()
                            .filter(|p| p.id == id)
                            .update(tx, |p| [p.body.set(body.clone())])?;
                    }
                    Ok(())
                })
            })
            .await?;
        *slot = None;
        Ok(())
    }
}

impl Handle<SubjectResolve> for Backend {
    async fn handle(&self, _: &Caller, op: SubjectResolve) -> Result<Resolved> {
        let compiled = self.compiled(op.cluster).await?;
        let draft = match op.draft {
            Some(mut draft) => {
                rules::check_profile(&draft).map_err(ApiError::Invalid)?;
                draft.enabled = true;
                Some(draft)
            }
            None => None,
        };
        let profiles = match &draft {
            Some(draft) => std::slice::from_ref(draft),
            None => &compiled.profiles,
        };
        let found = rules::resolve(profiles, &compiled.schemas, &op.subject, &op.headers);
        Ok(Resolved {
            profile: found.profile.map(|p| p.name.clone()),
            format: found.format,
            method: found.method,
            tokens: found.tokens,
            steps: found.steps,
        })
    }
}

impl Handle<DecodeBytes> for Backend {
    async fn handle(&self, _: &Caller, op: DecodeBytes) -> Result<Payload> {
        let compiled = self.compiled(op.cluster).await?;
        let (schemas, body) = (&compiled.schemas, &op.body.0);
        Ok(match &op.type_name {
            Some(name) => {
                let expect = Expect::Type { name, batch: None };
                payload::read(schemas, body, &expect, Vec::new())
            }
            None => {
                payload::read_message(schemas, &compiled.profiles, &op.subject, &op.headers, body)
            }
        })
    }
}

/// Milliseconds since 1970, with their fraction.
fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.0
}

impl Handle<CallList> for Backend {
    async fn handle(&self, who: &Caller, op: CallList) -> Result<Vec<Call>> {
        let recording = self.decode.recording(who, op.cluster);
        let mut calls = recording.calls.lock().unwrap();
        calls.sweep(now_ms());
        Ok(calls.list(&op.search, op.limit.min(CALLS_LISTED) as usize))
    }
}

impl Handle<CallFrames> for Backend {
    async fn handle(&self, who: &Caller, op: CallFrames) -> Result<Vec<Frame>> {
        let compiled = self.compiled(op.cluster).await?;
        let recording = self.decode.recording(who, op.cluster);
        let frames = recording
            .calls
            .lock()
            .unwrap()
            .frames(&op.id, &compiled.schemas);
        frames.ok_or_else(|| ApiError::NotFound("This call is not recorded any more.".into()))
    }
}

impl Handle<CallImport> for Backend {
    async fn handle(&self, who: &Caller, op: CallImport) -> Result<String> {
        let compiled = self.compiled(op.cluster).await?;
        let recording = self.decode.recording(who, op.cluster);
        let mut calls = recording.calls.lock().unwrap();
        calls
            .import(&op.frames, now_ms(), &compiled.schemas, &compiled.profiles)
            .map_err(ApiError::Invalid)
    }
}

impl Handle<CallsClear> for Backend {
    async fn handle(&self, who: &Caller, op: CallsClear) -> Result<()> {
        let recording = self.decode.recording(who, op.cluster);
        recording.calls.lock().unwrap().clear();
        Ok(())
    }
}

type Subscriptions =
    SelectAll<futures_util::stream::BoxStream<'static, (usize, Option<async_nats::Message>)>>;

async fn subscribe(client: &async_nats::Client, subjects: &[String]) -> Result<Subscriptions> {
    let failed = |error: String| ApiError::Nats(error);
    let mut all = Vec::new();
    for (i, subject) in subjects.iter().enumerate() {
        let subscriber = client
            .subscribe(subject.clone())
            .await
            .map_err(|error| failed(error.to_string()))?;
        // The last item says that this subscription ended.
        let end = futures_util::stream::iter([(i, None)]);
        all.push(subscriber.map(move |m| (i, Some(m))).chain(end).boxed());
    }
    client
        .flush()
        .await
        .map_err(|error| failed(error.to_string()))?;
    Ok(select_all(all))
}

fn headers_of(message: &async_nats::Message) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = message
        .headers
        .iter()
        .flat_map(|map| map.iter())
        .flat_map(|(name, values)| {
            values
                .iter()
                .map(|value| (name.to_string(), value.to_string()))
        })
        .collect();
    headers.sort_by(|a, b| a.0.cmp(&b.0));
    // How the server says that nobody listens.
    if message.status.is_some_and(|s| s.as_u16() == 503) {
        headers.push(("Nats-Status".into(), "503".into()));
    }
    headers
}

/// Records while it runs. Subscribing counts as listening: a request on these
/// subjects with no responder no longer fails at once, which the screen says.
pub(crate) async fn listen_calls(
    backend: &Backend,
    who: &Caller,
    cluster: ClusterId,
    tap: Tap,
) -> Result<()> {
    let recording = backend.decode.recording(who, cluster);
    let mut compiled = backend.compiled(cluster).await?;
    let mut subjects = rules::subscriptions(&compiled.profiles);
    if subjects.is_empty() {
        return Err(ApiError::Unavailable(
            "No enabled profile describes remote calls. Add one under Decode profiles.".into(),
        ));
    }
    let nats = backend.nats(cluster).await?;
    let mut writer = recording.writer.try_lock().ok();
    let mut messages = match writer {
        Some(_) => subscribe(&nats.client, &subjects).await?,
        None => SelectAll::new(),
    };
    let mut seen = recording.calls.lock().unwrap().revision();
    if !tap.send(LiveEvent::Started) {
        return Ok(());
    }
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            Some((i, message)) = messages.next() => {
                let Some(message) = message else {
                    return Err(ApiError::Offline("The subscription ended.".into()));
                };
                let subject = message.subject.as_str();
                // Two subscriptions may bring the same message.
                if subjects[..i].iter().any(|s| rules::matches(s, subject).is_some()) {
                    continue;
                }
                let headers = headers_of(&message);
                let wire = Wire {
                    at_ms: now_ms(),
                    subject,
                    reply: message.reply.as_deref(),
                    headers: &headers,
                    body: &message.payload,
                };
                let mut calls = recording.calls.lock().unwrap();
                calls.push(wire, &compiled.schemas, &compiled.profiles);
            }
            _ = tick.tick() => {
                let latest = backend.compiled(cluster).await?;
                let changed = !Arc::ptr_eq(&latest, &compiled);
                compiled = latest;
                if writer.is_none() {
                    writer = recording.writer.try_lock().ok();
                    if writer.is_some() {
                        subjects = rules::subscriptions(&compiled.profiles);
                        messages = subscribe(&nats.client, &subjects).await?;
                    }
                } else if changed {
                    let new = rules::subscriptions(&compiled.profiles);
                    if new != subjects {
                        subjects = new;
                        messages = subscribe(&nats.client, &subjects).await?;
                    }
                }
                let news = {
                    let mut calls = recording.calls.lock().unwrap();
                    calls.sweep(now_ms());
                    let news = calls.changed(seen);
                    seen = calls.revision();
                    news
                };
                for call in news {
                    if !tap.send(LiveEvent::Call(call)) {
                        return Ok(());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
