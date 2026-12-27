//! Sending messages, the drafts that are kept, and watching messages pass.

use crate::encode::encode_draft;
use crate::hub::Nats;
use crate::ops::kv::{headers_of, with_source};
use crate::read::{preview, read_payload};
use crate::schema::{Draft as DraftRow, drafts};
use crate::{Backend, Result, Tap, now};
use async_nats::connection::State;
use async_nats::jetstream::context::PublishErrorKind;
use async_nats::{
    Client, HeaderMap, HeaderName, HeaderValue, Request as NatsRequest, RequestErrorKind,
    Subscriber,
};
use bytes::Bytes;
use futures_util::StreamExt as _;
use futures_util::stream::{SelectAll, select_all};
use queria_sqlite::prelude::*;
use relay_api::live::LiveMessage;
use relay_api::messages::*;
use relay_api::{ApiError, Blob, Caller, ClusterId, Gate, Handle, LiveEvent, Needs, Time, UserId};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// The most subjects to listen to at once.
const SUBJECTS: usize = 20;
/// The most of a body that goes to the screen with a message.
const BODY: usize = 16 * 1024;
/// Messages that wait to be read. With `BODY` this bounds what a flood can take.
const WAITING: usize = 1024;
/// The messages the client holds for one subscription (its own default).
const CLIENT_QUEUE: u64 = 64 * 1024;
/// Without a message for this long, nothing waits in the client.
const IDLE: Duration = Duration::from_millis(200);
/// The longest a request waits.
const PATIENCE_MS: u32 = 120_000;
/// The most drafts of a cluster, and the longest.
const DRAFTS: usize = 500;
const DRAFT_BYTES: usize = 1024 * 1024;

fn invalid(text: impl Into<String>) -> ApiError {
    ApiError::Invalid(text.into())
}

/// A subject as NATS takes it. Wildcards are for listening only.
fn check_subject(subject: &str, wildcards: bool) -> Result<()> {
    if subject.is_empty() {
        return Err(invalid("Enter a subject."));
    }
    if subject.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid("A subject has no spaces."));
    }
    let tokens: Vec<_> = subject.split('.').collect();
    for (at, token) in tokens.iter().enumerate() {
        match *token {
            "" => return Err(invalid("A subject has no empty part between dots.")),
            "*" | ">" if !wildcards => {
                return Err(invalid("A message goes to one subject, without * and >."));
            }
            ">" if at + 1 < tokens.len() => {
                return Err(invalid("> only ends a subject."));
            }
            _ => {}
        }
    }
    Ok(())
}

fn headers_map(headers: &[(String, String)]) -> Result<HeaderMap> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        let name: HeaderName = name
            .parse()
            .map_err(|_| invalid(format!("\u{201c}{name}\u{201d} cannot name a header.")))?;
        if value.contains(['\r', '\n']) {
            return Err(invalid("The value of a header is one line."));
        }
        map.append(
            name,
            value
                .parse::<HeaderValue>()
                .map_err(|_| invalid("The value of a header is one line."))?,
        );
    }
    Ok(map)
}

/// The size on the wire of headers and body, which the server limits.
fn wire_size(headers: &[(String, String)], body: usize) -> usize {
    if headers.is_empty() {
        return body;
    }
    let lines: usize = headers.iter().map(|(n, v)| n.len() + v.len() + 4).sum();
    "NATS/1.0\r\n".len() + lines + 2 + body
}

/// A draft, checked and ready to go.
struct Outgoing {
    nats: Arc<Nats>,
    headers: Option<HeaderMap>,
    body: Bytes,
}

impl Backend {
    async fn outgoing(&self, who: &Caller, cluster: ClusterId, draft: &Draft) -> Result<Outgoing> {
        check_subject(&draft.subject, false)?;
        if needs_manage(&draft.subject, &draft.headers) {
            self.allow(who, Needs::Manage, Some(cluster)).await?;
        }
        let headers = headers_map(&draft.headers)?;
        let body = encode_draft(self, cluster, draft).await?;
        let nats = self.nats(cluster).await?;
        if nats.client.connection_state() != State::Connected {
            return Err(ApiError::Offline(
                "The connection to the cluster is lost. Nothing was sent.".into(),
            ));
        }
        let (size, most) = (
            wire_size(&draft.headers, body.len()),
            nats.client.server_info().max_payload,
        );
        if size > most {
            return Err(invalid(format!(
                "The message is {size} bytes with its headers. This server takes {most}."
            )));
        }
        Ok(Outgoing {
            nats,
            headers: (!draft.headers.is_empty()).then_some(headers),
            body: body.into(),
        })
    }
}

impl Handle<Publish> for Backend {
    async fn handle(&self, who: &Caller, op: Publish) -> Result<Published> {
        let out = self.outgoing(who, op.cluster, &op.draft).await?;
        let size = out.body.len() as u64;
        let subject = op.draft.subject;
        let client = &out.nats.client;
        if !op.confirm {
            match out.headers {
                Some(headers) => {
                    client
                        .publish_with_headers(subject, headers, out.body)
                        .await
                }
                None => client.publish(subject, out.body).await,
            }
            .map_err(|error| ApiError::Nats(with_source(&error)))?;
            client.flush().await.map_err(|error| {
                ApiError::Offline(format!("The message may not have left: {error}"))
            })?;
            return Ok(Published {
                stored: None,
                duplicate: false,
                size,
            });
        }
        let js = &out.nats.js;
        let ack = async {
            match out.headers {
                Some(headers) => {
                    js.publish_with_headers(subject.clone(), headers, out.body)
                        .await?
                        .await
                }
                None => js.publish(subject.clone(), out.body).await?.await,
            }
        };
        match ack.await {
            Ok(ack) => Ok(Published {
                stored: Some((ack.stream, ack.sequence)),
                duplicate: ack.duplicate,
                size,
            }),
            Err(error) => {
                let none = || {
                    ApiError::NotFound(
                        "No stream stores this subject, so nothing confirmed the message. \
                         Those who listen may have received it."
                            .into(),
                    )
                };
                match error.kind() {
                    PublishErrorKind::StreamNotFound => Err(none()),
                    // With somebody listening on the subject, NATS does not say that
                    // there is no stream: the wait just ends. So it is looked up.
                    kind => match js.stream_by_subject(subject).await {
                        Err(found) if found.to_string().contains("not found") => Err(none()),
                        _ if kind == PublishErrorKind::TimedOut => Err(ApiError::Timeout(
                            "No stream confirmed the message in time. It may have been stored."
                                .into(),
                        )),
                        _ => Err(ApiError::Nats(with_source(&error))),
                    },
                }
            }
        }
    }
}

impl Handle<Request> for Backend {
    async fn handle(&self, who: &Caller, op: Request) -> Result<Reply> {
        let out = self.outgoing(who, op.cluster, &op.draft).await?;
        let wait = op.timeout_ms.clamp(1, PATIENCE_MS);
        let mut request = NatsRequest::new()
            .payload(out.body)
            .timeout(Some(Duration::from_millis(wait.into())));
        if let Some(headers) = out.headers {
            request = request.headers(headers);
        }
        let subject = op.draft.subject;
        let started = Instant::now();
        let answer = out.nats.client.send_request(subject.clone(), request).await;
        let took_us = started.elapsed().as_micros() as u64;
        let message = answer.map_err(|error| match error.kind() {
            RequestErrorKind::NoResponders => ApiError::NoResponders,
            RequestErrorKind::TimedOut => ApiError::Timeout(format!(
                "No answer within {wait} ms. Somebody listens, and may still act on the request."
            )),
            _ => ApiError::Nats(with_source(&error)),
        })?;
        let headers = headers_of(message.headers.as_ref());
        // Read by the subject that was asked, which says more than an inbox.
        let payload = read_payload(self, op.cluster, &subject, &headers, &message.payload).await;
        Ok(Reply {
            took_us,
            subject: message.subject.to_string(),
            headers,
            payload,
        })
    }
}

impl Handle<EncodeDraft> for Backend {
    async fn handle(&self, _: &Caller, op: EncodeDraft) -> Result<Payload> {
        let body = encode_draft(self, op.cluster, &op.draft).await?;
        let draft = op.draft;
        Ok(read_payload(self, op.cluster, &draft.subject, &draft.headers, &body).await)
    }
}

impl Writer {
    fn sees(&self, draft: &DraftRow) -> bool {
        draft.shared || draft.owner_id == self.id
    }
}

/// Who asks, as drafts see it.
struct Writer {
    /// `None` on the desktop.
    id: Option<i64>,
    /// Administers, and so may change what others share.
    admin: bool,
}

#[queries]
impl Backend {
    async fn writer(&self, who: &Caller) -> Result<Writer> {
        let standing = self.standing(who).await?;
        Ok(Writer {
            id: match who {
                Caller::User(UserId(id)) => Some(*id),
                _ => None,
            },
            admin: standing.is_none_or(|s| s.admin),
        })
    }

    async fn drafts_of(&self, cluster: ClusterId) -> Result<Vec<DraftRow>> {
        let ClusterId(cluster) = cluster;
        self.store
            .run(move |db| {
                drafts()
                    .filter(|d| d.cluster_id == cluster)
                    .order_by(|d| d.name)
                    .to_vec(db)
            })
            .await
    }

    /// The draft `id` of a cluster, if the caller may change it.
    async fn own_draft(&self, writer: &Writer, cluster: ClusterId, id: i64) -> Result<DraftRow> {
        let found = self.drafts_of(cluster).await?;
        // Another's private draft is not said to exist, to anybody.
        let found = found.into_iter().find(|d| d.id == id && writer.sees(d));
        let missing = || ApiError::NotFound("There is no such draft.".into());
        let draft = found.ok_or_else(missing)?;
        if writer.admin || draft.owner_id == writer.id {
            Ok(draft)
        } else {
            Err(ApiError::Forbidden(
                "Only who saved a draft, or an administrator, may change it.".into(),
            ))
        }
    }
}

impl Handle<DraftList> for Backend {
    async fn handle(&self, who: &Caller, op: DraftList) -> Result<Vec<SavedDraft>> {
        let writer = self.writer(who).await?;
        let rows = self.drafts_of(op.cluster).await?;
        Ok(rows
            .into_iter()
            .filter(|d| writer.sees(d))
            .filter_map(|d| {
                Some(SavedDraft {
                    id: d.id,
                    name: d.name,
                    draft: serde_json::from_str(&d.body).ok()?,
                    request: d.request,
                    shared: d.shared,
                    owner: d.owner_id.map(UserId),
                    changed: Time(d.changed_ms),
                })
            })
            .collect())
    }
}

#[queries]
impl Handle<DraftSave> for Backend {
    async fn handle(&self, who: &Caller, op: DraftSave) -> Result<i64> {
        let writer = self.writer(who).await?;
        let name = op.name.trim().to_owned();
        if name.is_empty() || name.chars().count() > 100 {
            return Err(invalid("A draft has a name of 1 to 100 characters."));
        }
        let body = serde_json::to_string(&op.draft)
            .map_err(|error| ApiError::Internal(error.to_string()))?;
        if body.len() > DRAFT_BYTES {
            return Err(invalid("This is too long to be kept as a draft."));
        }
        let (request, shared, changed_ms) = (op.request, op.shared, now().0);
        let cluster_id = op.cluster.0;
        match op.id {
            Some(id) => {
                self.own_draft(&writer, op.cluster, id).await?;
                self.store
                    .run(move |db| {
                        drafts().filter(|d| d.id == id).update(db, |d| {
                            [
                                d.name.set(name.clone()),
                                d.body.set(body.clone()),
                                d.request.set(request),
                                d.shared.set(shared),
                                d.changed_ms.set(changed_ms),
                            ]
                        })?;
                        Ok(id)
                    })
                    .await
            }
            None => {
                if self.drafts_of(op.cluster).await?.len() >= DRAFTS {
                    return Err(invalid(
                        "This cluster has as many drafts as Relay keeps. Delete one first.",
                    ));
                }
                let owner_id = writer.id;
                self.store
                    .run(move |db| {
                        insert!(DraftRow {
                            cluster_id,
                            owner_id,
                            name,
                            body,
                            request,
                            shared,
                            changed_ms
                        })
                        .id(db)
                    })
                    .await
            }
        }
    }
}

#[queries]
impl Handle<DraftDelete> for Backend {
    async fn handle(&self, who: &Caller, op: DraftDelete) -> Result<()> {
        let writer = self.writer(who).await?;
        let id = self.own_draft(&writer, op.cluster, op.id).await?.id;
        self.store
            .run(move |db| {
                drafts().filter(|d| d.id == id).delete(db)?;
                Ok(())
            })
            .await
    }
}

/// The most watches of messages at once, of one caller and of everybody. Each has a
/// connection of its own to NATS.
const WATCHES_EACH: usize = 8;
const WATCHES: usize = 64;

/// Who watches, and how often. `None` is the person at the desktop.
#[derive(Default)]
pub(crate) struct Watches(Mutex<HashMap<Option<i64>, usize>>);

/// A place among the watches, given back when it is dropped.
struct Watch {
    backend: Backend,
    who: Option<i64>,
}

impl Watch {
    fn take(backend: &Backend, who: &Caller) -> Result<Self> {
        let who = match who {
            Caller::User(UserId(id)) => Some(*id),
            _ => None,
        };
        let mut all = backend.watches.0.lock().unwrap();
        let own = all.get(&who).copied().unwrap_or(0);
        if own >= WATCHES_EACH {
            return Err(ApiError::Unavailable(format!(
                "You watch messages in {WATCHES_EACH} places already. Stop one of them, or \
                 close its tab, to watch here."
            )));
        }
        if all.values().sum::<usize>() >= WATCHES {
            return Err(ApiError::Unavailable(format!(
                "Relay watches messages for {WATCHES} screens already, which is the most. \
                 Somebody has to stop watching, or close a tab of live messages, first."
            )));
        }
        all.insert(who, own + 1);
        drop(all);
        Ok(Self {
            backend: backend.clone(),
            who,
        })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut all = self.backend.watches.0.lock().unwrap();
        if let Some(own) = all.get_mut(&self.who) {
            *own -= 1;
            if *own == 0 {
                all.remove(&self.who);
            }
        }
    }
}

/// The server's refusal of a subscription, naming the subject.
fn refusal(error: &str) -> ApiError {
    let subject = error.split('"').nth(1).unwrap_or("a subject of this watch");
    ApiError::Forbidden(format!(
        "NATS does not let this connection subscribe to {subject}. Watching stopped."
    ))
}

/// A message as it came, already cut.
struct Arrived {
    at: Time,
    message: async_nats::Message,
    size: u64,
}

/// Ends a task when the listener that started it goes.
struct Stop(tokio::task::JoinHandle<()>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Takes what arrives and keeps at most `WAITING` of it, each body cut.
fn keep(queue: &mpsc::Sender<Arrived>, dropped: &AtomicU64, mut message: async_nats::Message) {
    let size = message.payload.len() as u64;
    if message.payload.len() > BODY {
        // A copy, so that the whole body is not held.
        message.payload = Bytes::copy_from_slice(&message.payload[..BODY]);
    }
    let arrived = Arrived {
        at: now(),
        message,
        size,
    };
    if queue.try_send(arrived).is_err() {
        dropped.fetch_add(1, Ordering::Relaxed);
    }
}

/// A connection for one listener. NATS and the client drop what a connection cannot
/// take, and a flood must not do that to the one everybody else is using. It also
/// counts for this listener alone, which is how what was dropped is known.
async fn own_connection(backend: &Backend, cluster: ClusterId) -> Result<Nats> {
    let row = backend.cluster_row(cluster).await?;
    let mut config = backend.whole_config(&row)?;
    config.system = relay_api::clusters::Auth::None;
    backend.connect(cluster, config).await
}

/// Reads the subscriptions as fast as they come, apart from the previews.
async fn read_all(
    mut all: SelectAll<Subscriber>,
    client: Client,
    queue: mpsc::Sender<Arrived>,
    dropped: Arc<AtomicU64>,
) {
    let statistics = client.statistics();
    // Received by the connection, taken here, and already told as lost.
    let (mut seen, mut told) = (0_u64, 0_u64);
    loop {
        let next = tokio::time::timeout(IDLE, all.next()).await;
        let held = match next {
            Ok(Some(message)) => {
                seen += 1;
                keep(&queue, &dropped, message);
                // While they pour, what is still waiting in the client is not lost.
                if !seen.is_multiple_of(1024) {
                    continue;
                }
                CLIENT_QUEUE
            }
            Ok(None) => return,
            // Nothing waits, so what is missing was dropped by the client.
            Err(_) => 0,
        };
        let arrived = statistics.in_messages.load(Ordering::Relaxed);
        let lost = arrived.saturating_sub(seen + told + held);
        told += lost;
        dropped.fetch_add(lost, Ordering::Relaxed);
    }
}

pub(crate) async fn listen(
    backend: &Backend,
    who: &Caller,
    cluster: ClusterId,
    subjects: Vec<String>,
    tap: Tap,
) -> Result<()> {
    if subjects.is_empty() || subjects.len() > SUBJECTS {
        return Err(invalid(format!("Watch 1 to {SUBJECTS} subjects.")));
    }
    for subject in &subjects {
        check_subject(subject, true)?;
    }
    let _place = Watch::take(backend, who)?;
    let mut nats = own_connection(backend, cluster).await?;
    let mut subscriptions = Vec::new();
    for subject in subjects {
        // Never a queue group: that would take messages from those who work on them.
        let subscriber = nats.client.subscribe(subject).await;
        subscriptions.push(subscriber.map_err(|error| ApiError::Nats(with_source(&error)))?);
    }
    nats.client
        .flush()
        .await
        .map_err(|error| ApiError::Offline(error.to_string()))?;
    if !tap.send(LiveEvent::Started) {
        return Ok(());
    }
    let (queue, mut waiting) = mpsc::channel(WAITING);
    let dropped = Arc::new(AtomicU64::new(0));
    let _reader = Stop(tokio::spawn(read_all(
        select_all(subscriptions),
        nats.client.clone(),
        queue,
        dropped.clone(),
    )));
    let statistics = nats.client.statistics();
    let mut tick = tokio::time::interval(IDLE);
    let mut nr = 0;
    loop {
        let arrived = tokio::select! {
            arrived = waiting.recv() => match arrived {
                Some(arrived) => Some(arrived),
                None => return Ok(()),
            },
            _ = tick.tick() => None,
            // The server answers a subscription it does not allow with an error.
            Ok(()) = nats.refused.changed() => {
                return Err(refusal(&nats.refused.borrow()));
            }
        };
        tap.left_out(dropped.swap(0, Ordering::Relaxed));
        // What passed while the connection was away is gone, and not counted.
        if statistics.connects.load(Ordering::Relaxed) > 1 {
            return Err(ApiError::Offline(
                "The connection was lost, so messages may be missing. Watch again.".into(),
            ));
        }
        let Some(Arrived { at, message, size }) = arrived else {
            continue;
        };
        let headers = headers_of(message.headers.as_ref());
        let subject = message.subject.to_string();
        // A cut through the middle of a character would read as bytes.
        let readable = match std::str::from_utf8(&message.payload) {
            Err(error) if error.error_len().is_none() && size > BODY as u64 => {
                &message.payload[..error.valid_up_to()]
            }
            _ => &message.payload[..],
        };
        let mut payload = read_payload(backend, cluster, &subject, &headers, readable).await;
        payload.size = size;
        let (preview, format) = match &payload.read {
            // Only the beginning is here, which proves nothing about the whole.
            Reading::Failed { type_name, .. } if payload.is_cut() => (
                String::new(),
                type_name.clone().unwrap_or_else(|| "Binary".into()),
            ),
            _ => preview(&payload),
        };
        nr += 1;
        let event = LiveEvent::Message(LiveMessage {
            nr,
            at,
            subject,
            reply: message.reply.map(|r| r.to_string()),
            headers,
            size,
            body: Blob(message.payload.to_vec()),
            preview,
            format,
        });
        if !tap.send(event) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{Cluster, Grant, User};
    use crate::tests::backend;

    fn message(length: usize) -> async_nats::Message {
        let payload = Bytes::from(vec![b'x'; length]);
        async_nats::Message {
            subject: "orders.new".into(),
            reply: None,
            length,
            payload,
            headers: None,
            status: None,
            description: None,
        }
    }

    #[test]
    fn a_flood_stays_bounded() {
        let (queue, mut waiting) = mpsc::channel(WAITING);
        let dropped = AtomicU64::new(0);
        for _ in 0..WAITING + 500 {
            keep(&queue, &dropped, message(BODY * 4));
        }
        assert_eq!(dropped.load(Ordering::Relaxed), 500);
        assert_eq!(waiting.len(), WAITING);
        let first = waiting.try_recv().unwrap();
        assert_eq!(first.message.payload.len(), BODY);
        assert_eq!(first.size, (BODY * 4) as u64);
    }

    #[test]
    fn subjects_are_checked() {
        for subject in ["a", "a.b-c.d", "a*b.c"] {
            assert!(check_subject(subject, false).is_ok(), "{subject}");
        }
        for subject in ["", "a b", ".a", "a.", "a..b", "a.*", "a.>"] {
            assert!(check_subject(subject, false).is_err(), "{subject}");
        }
        assert!(check_subject("a.*.>", true).is_ok());
        assert!(check_subject("a.>.b", true).is_err());
    }

    #[test]
    fn headers_may_repeat_and_count_towards_the_size() {
        let headers = vec![
            ("Tag".to_owned(), "a".to_owned()),
            ("Tag".to_owned(), "b".to_owned()),
        ];
        let map = headers_map(&headers).unwrap();
        assert_eq!(map.get_all("Tag").count(), 2);
        assert_eq!(headers_of(Some(&map)), headers);
        assert_eq!(
            wire_size(&headers, 3),
            "NATS/1.0\r\nTag: a\r\nTag: b\r\n\r\n".len() + 3
        );
        assert!(headers_map(&[("a b".into(), "x".into())]).is_err());
        assert!(headers_map(&[("a".into(), "x\ny".into())]).is_err());
    }

    #[tokio::test]
    #[queries]
    async fn only_the_owner_an_admin_or_the_desktop_changes_a_draft() {
        let (backend, _dir) = backend().await;
        backend
            .store
            .run(|db| {
                for (id, name, admin) in [(1, "root", true), (2, "ann", false), (3, "bob", false)] {
                    insert!(User {
                        id,
                        name,
                        password: "",
                        admin,
                        created_ms: 0
                    })
                    .run(db)?;
                }
                insert!(Cluster {
                    id: 1,
                    name: "open",
                    config: "{}",
                    created_ms: 0
                })
                .run(db)?;
                Ok(())
            })
            .await
            .unwrap();
        let cluster = ClusterId(1);
        let [root, ann, bob] = [1, 2, 3].map(|id| Caller::User(UserId(id)));
        let save = |id, name: &str, shared| DraftSave {
            cluster,
            id,
            name: name.into(),
            draft: Draft::default(),
            request: false,
            shared,
        };
        let private = backend
            .handle(&ann, save(None, "private", false))
            .await
            .unwrap();
        let shared = backend
            .handle(&ann, save(None, "shared", true))
            .await
            .unwrap();
        let names = |who: Caller| {
            let backend = backend.clone();
            async move {
                let all = backend.handle(&who, DraftList { cluster }).await.unwrap();
                all.into_iter().map(|d| d.name).collect::<Vec<_>>()
            }
        };
        assert_eq!(names(ann.clone()).await, ["private", "shared"]);
        assert_eq!(names(bob.clone()).await, ["shared"]);
        assert_eq!(names(Caller::Local).await, ["shared"], "nor the desktop");

        let refused = backend.handle(&bob, save(Some(shared), "mine", true)).await;
        assert!(
            matches!(refused, Err(ApiError::Forbidden(_))),
            "{refused:?}"
        );
        let hidden = backend
            .handle(&bob, save(Some(private), "mine", true))
            .await;
        assert!(matches!(hidden, Err(ApiError::NotFound(_))), "{hidden:?}");
        let delete = |id| DraftDelete { cluster, id };
        assert!(backend.handle(&bob, delete(shared)).await.is_err());

        backend
            .handle(&root, save(Some(shared), "kept", true))
            .await
            .unwrap();
        assert_eq!(names(ann.clone()).await, ["kept", "private"]);
        // Not even the administrator sees or touches what another keeps to themselves.
        assert_eq!(names(root.clone()).await, ["kept"]);
        for who in [&root, &Caller::Local] {
            let changed = backend.handle(who, save(Some(private), "mine", true)).await;
            assert!(matches!(changed, Err(ApiError::NotFound(_))), "{changed:?}");
            let deleted = backend.handle(who, delete(private)).await;
            assert!(matches!(deleted, Err(ApiError::NotFound(_))), "{deleted:?}");
        }
        // The administrator changed it, and it is still the one who saved it first.
        backend.handle(&ann, delete(shared)).await.unwrap();
        backend.handle(&ann, delete(private)).await.unwrap();
        assert!(names(ann).await.is_empty());
    }

    #[tokio::test]
    #[queries]
    async fn what_changes_nats_takes_the_right_to_manage() {
        let (backend, _dir) = backend().await;
        backend
            .store
            .run(|db| {
                for (id, name, admin) in [(1, "root", true), (2, "pat", false)] {
                    insert!(User {
                        id,
                        name,
                        password: "",
                        admin,
                        created_ms: 0
                    })
                    .run(db)?;
                }
                for (id, name, read_only) in [(1, "open", false), (2, "sealed", true)] {
                    insert!(Cluster {
                        id,
                        name,
                        // Nothing listens here: what gets past the rights cannot connect.
                        config: r#"{"name":"x","urls":["nats://127.0.0.1:1"],"auth":{"kind":"none"},"system":{"kind":"none"},"monitoring":[],"tls_ca":null,"js_domain":null,"production":false,"read_only":false}"#,
                        read_only,
                        created_ms: 0
                    })
                    .run(db)?;
                    insert!(Grant {
                        user_id: 2,
                        cluster_id: id,
                        level: "publish"
                    })
                    .run(db)?;
                }
                Ok(())
            })
            .await
            .unwrap();
        let [root, pat] = [1, 2].map(|id| Caller::User(UserId(id)));
        let send = async |who: &Caller, cluster: i64, subject: &str, header: Option<&str>| {
            let cluster = ClusterId(cluster);
            let draft = Draft {
                subject: subject.into(),
                headers: header
                    .map(|h| (h.into(), "sub".into()))
                    .into_iter()
                    .collect(),
                ..Draft::default()
            };
            let publish = Publish {
                cluster,
                draft: draft.clone(),
                confirm: false,
            };
            let request = Request {
                cluster,
                draft,
                timeout_ms: 100,
            };
            let mut answers = Vec::new();
            for (name, body) in [
                ("Publish", serde_json::to_string(&publish)),
                ("Request", serde_json::to_string(&request)),
            ] {
                answers.push(backend.call(who, name, &body.unwrap()).await.unwrap_err());
            }
            answers
        };
        let refused =
            |answers: &[ApiError]| answers.iter().all(|a| matches!(a, ApiError::Forbidden(_)));
        let closed = [
            ("$JS.API.STREAM.PURGE.X", None),
            ("$JS.hub.API.STREAM.DELETE.X", None),
            ("$JS.ACK.S.C.1.2.3.4.5", None),
            ("$SYS.REQ.SERVER.PING", None),
            ("$ANYTHING.x", None),
            ("$KV.bucket", None),
            ("$O.bucket.C.x", None),
            ("orders.new", Some("Nats-Rollup")),
            ("orders.new", Some("nats-ROLLUP")),
        ];
        for (subject, header) in closed {
            let answers = send(&pat, 1, subject, header).await;
            assert!(refused(&answers), "{subject} {header:?}: {answers:?}");
            // Read-only holds for the administrator too.
            let answers = send(&root, 2, subject, header).await;
            assert!(refused(&answers), "{subject} {header:?}: {answers:?}");
        }
        for subject in ["orders.new", "$KV.bucket.key", "$KV.bucket.a.b"] {
            let answers = send(&pat, 1, subject, None).await;
            assert!(!refused(&answers), "{subject}: {answers:?}");
        }
    }

    #[tokio::test]
    async fn places_to_watch_are_limited_and_given_back() {
        let (backend, _dir) = backend().await;
        let user = |id| Caller::User(UserId(id));
        let mut held = Vec::new();
        for id in 0..8 {
            for _ in 0..WATCHES_EACH {
                held.push(Watch::take(&backend, &user(id)).unwrap());
            }
            let ninth = Watch::take(&backend, &user(id)).err();
            assert!(matches!(ninth, Some(ApiError::Unavailable(_))), "{ninth:?}");
        }
        assert_eq!(held.len(), WATCHES);
        let full = Watch::take(&backend, &Caller::Local).err();
        assert!(matches!(full, Some(ApiError::Unavailable(_))), "{full:?}");
        held.pop();
        held.push(Watch::take(&backend, &Caller::Local).unwrap());
        held.clear();
        assert!(backend.watches.0.lock().unwrap().is_empty());
    }

    #[test]
    fn a_refused_subscription_is_named() {
        let error = refusal("nats: Permissions Violation for Subscription to \"secret.>\"");
        assert!(
            matches!(&error, ApiError::Forbidden(t) if t.contains("secret.>")),
            "{error}"
        );
    }
}
