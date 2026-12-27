//! The messages a stream keeps, read without a consumer: nothing is acknowledged and
//! nothing is left behind. Direct get, in batches from NATS 2.11, where the stream
//! allows it; otherwise one get for each message. Dropping the question stops it.

use super::api::{self, ask};
use super::walk::{Backwards, Numbered};
use super::{config, streams};
use crate::hub::{Nats, PATIENCE};
use crate::read::{preview, read_payload};
use crate::{Backend, Result};
use async_nats::{Message, RequestErrorKind};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use futures_util::StreamExt;
use relay_api::jetstream::*;
use relay_api::messages::{Payload, Reading};
use relay_api::{ApiError, Blob, Caller, ClusterId, Handle, Time};
use serde_json::{Value, json};
use std::future::Future;
use std::time::{Duration, Instant};

/// Rows of one answer.
const MOST_ROWS: u32 = 500;
/// Messages one question looks at.
const MOST_SCANNED: u32 = 100_000;
/// Messages of one request.
const BATCH: usize = 200;
/// Bytes of bodies in one request.
const BATCH_BYTES: usize = 8 * 1024 * 1024;
/// A question that scans for longer answers with what it has and where to go on.
const LONGEST: Duration = Duration::from_secs(10);

/// A message as the stream keeps it.
pub(super) struct Kept {
    seq: u64,
    at: Time,
    subject: String,
    headers: Vec<(String, String)>,
    header_bytes: usize,
    body: Bytes,
}

impl Kept {
    fn size(&self) -> u64 {
        (self.header_bytes + self.body.len()) as u64
    }
}

impl Numbered for Kept {
    fn seq(&self) -> u64 {
        self.seq
    }
}

/// Where messages come from, apart so that the rules of a search can be tried
/// without a server.
pub(super) trait Source: Sync {
    /// Up to `batch` messages with the wanted subject from `from` on, oldest first,
    /// and whether more follow them.
    fn fetch(
        &self,
        from: u64,
        batch: usize,
    ) -> impl Future<Output = Result<(Vec<Kept>, bool)>> + Send;

    fn read(&self, message: &Kept) -> impl Future<Output = Payload> + Send;
}

struct Live<'a> {
    backend: &'a Backend,
    cluster: ClusterId,
    nats: &'a Nats,
    stream: &'a str,
    subject: &'a str,
    batched: bool,
}

impl Source for Live<'_> {
    async fn fetch(&self, from: u64, batch: usize) -> Result<(Vec<Kept>, bool)> {
        if self.batched {
            batched(self.nats, self.stream, self.subject, from, batch).await
        } else {
            one_by_one(self.nats, self.stream, self.subject, from, batch).await
        }
    }

    async fn read(&self, message: &Kept) -> Payload {
        read_payload(
            self.backend,
            self.cluster,
            &message.subject,
            &message.headers,
            &message.body,
        )
        .await
    }
}

async fn batched(
    nats: &Nats,
    stream: &str,
    subject: &str,
    from: u64,
    batch: usize,
) -> Result<(Vec<Kept>, bool)> {
    let broken = |error: String| ApiError::Nats(error);
    let inbox = nats.client.new_inbox();
    let mut answers = nats
        .client
        .subscribe(inbox.clone())
        .await
        .map_err(|error| broken(error.to_string()))?;
    let request = json!({
        "seq": from, "batch": batch, "next_by_subj": subject, "max_bytes": BATCH_BYTES,
    });
    let to = format!("{}.DIRECT.GET.{stream}", api::prefix(nats));
    nats.client
        .publish_with_reply(to, inbox, Bytes::from(request.to_string()))
        .await
        .map_err(|error| broken(error.to_string()))?;
    let mut found = Vec::new();
    loop {
        let message = tokio::time::timeout(PATIENCE, answers.next())
            .await
            .map_err(|_| ApiError::Timeout("NATS did not answer in time.".into()))?
            .ok_or_else(|| ApiError::Offline("The connection was lost.".into()))?;
        match message.status.map(|s| s.as_u16()) {
            // The end of the batch.
            Some(204) => {
                let pending = header(&message, "Nats-Num-Pending")
                    .and_then(|n| n.parse::<u64>().ok())
                    .unwrap_or(0);
                return Ok((found, pending > 0));
            }
            Some(404) => return Ok((found, false)),
            Some(code) => {
                return Err(broken(format!(
                    "{} (code {code})",
                    message
                        .description
                        .as_deref()
                        .unwrap_or("direct get failed")
                )));
            }
            None => found.push(direct(message)?),
        }
    }
}

async fn one_by_one(
    nats: &Nats,
    stream: &str,
    subject: &str,
    mut from: u64,
    batch: usize,
) -> Result<(Vec<Kept>, bool)> {
    let mut found = Vec::new();
    let mut bytes = 0;
    while found.len() < batch && bytes < BATCH_BYTES {
        let request = json!({ "seq": from, "next_by_subj": subject });
        match get(nats, stream, &request).await {
            Ok(message) => {
                from = message.seq + 1;
                bytes += message.body.len();
                found.push(message);
            }
            Err(ApiError::NotFound(_)) => return Ok((found, false)),
            Err(error) => return Err(error),
        }
    }
    Ok((found, true))
}

/// One message from the leader of the stream.
async fn get(nats: &Nats, stream: &str, request: &Value) -> Result<Kept> {
    let answer = ask(nats, &format!("STREAM.MSG.GET.{stream}"), request).await?;
    let message = &answer["message"];
    let decode = |key: &str| {
        STANDARD
            .decode(message[key].as_str().unwrap_or_default())
            .map_err(|_| ApiError::Internal("JetStream sent a broken message.".into()))
    };
    let headers = decode("hdrs")?;
    Ok(Kept {
        seq: message["seq"].as_u64().unwrap_or(0),
        at: api::time(&message["time"]).unwrap_or_default(),
        subject: message["subject"].as_str().unwrap_or_default().to_owned(),
        header_bytes: headers.len(),
        headers: parse_headers(&headers),
        body: decode("data")?.into(),
    })
}

fn parse_headers(block: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(block);
    // The first line is the version.
    text.split("\r\n")
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_owned(), value.trim().to_owned()))
        .collect()
}

fn header<'a>(message: &'a Message, name: &str) -> Option<&'a str> {
    message.headers.as_ref()?.get(name).map(|v| v.as_str())
}

/// What a direct get adds to the headers of the message.
const ADDED: [&str; 7] = [
    "Nats-Stream",
    "Nats-Subject",
    "Nats-Sequence",
    "Nats-Time-Stamp",
    "Nats-Num-Pending",
    "Nats-Last-Sequence",
    "Nats-UpTo-Sequence",
];

fn direct(message: Message) -> Result<Kept> {
    let odd = || ApiError::Internal("JetStream sent a message without its place.".into());
    let seq = header(&message, "Nats-Sequence")
        .and_then(|s| s.parse().ok())
        .ok_or_else(odd)?;
    let at = header(&message, "Nats-Time-Stamp")
        .and_then(|t| api::time(&t.into()))
        .unwrap_or_default();
    let subject = header(&message, "Nats-Subject").ok_or_else(odd)?.to_owned();
    let mut headers = Vec::new();
    for (name, values) in message.headers.iter().flat_map(|h| h.iter()) {
        let name: &str = name.as_ref();
        if !ADDED.contains(&name) {
            headers.extend(values.iter().map(|v| (name.to_owned(), v.to_string())));
        }
    }
    // The client does not keep the order they came in.
    headers.sort();
    let header_bytes = match headers.len() {
        0 => 0,
        _ => {
            12 + headers
                .iter()
                .map(|(n, v)| n.len() + v.len() + 4)
                .sum::<usize>()
        }
    };
    Ok(Kept {
        seq,
        at,
        subject,
        headers,
        header_bytes,
        body: message.payload,
    })
}

/// One message by its sequence, direct where the stream allows it, as that also
/// brings bodies too large for the answer of the API.
async fn one(nats: &Nats, stream: &str, seq: u64) -> Result<Kept> {
    let stream = api::name("stream", stream)?;
    let request = json!({ "seq": seq });
    let to = format!("{}.DIRECT.GET.{stream}", api::prefix(nats));
    match nats.client.request(to, request.to_string().into()).await {
        Ok(message) => match message.status.map(|s| s.as_u16()) {
            None => direct(message),
            Some(404) => Err(gone(seq)),
            Some(_) => get(nats, stream, &request).await,
        },
        Err(error) if error.kind() == RequestErrorKind::NoResponders => {
            get(nats, stream, &request).await
        }
        Err(error) => Err(api::lost(error)),
    }
}

fn gone(seq: u64) -> ApiError {
    ApiError::NotFound(format!("The stream does not keep message {seq}."))
}

/// The rules of a list and a search.
struct Scan {
    words: Vec<String>,
    limit: usize,
    scan_limit: u64,
    started: Instant,
    page: MessagePage,
}

impl Scan {
    fn new(search: &str, limit: u32, scan_limit: u32) -> Self {
        Self {
            words: search.split_whitespace().map(str::to_lowercase).collect(),
            limit: limit.clamp(1, MOST_ROWS) as usize,
            scan_limit: u64::from(scan_limit.clamp(1, MOST_SCANNED)),
            started: Instant::now(),
            page: MessagePage {
                rows: Vec::new(),
                scanned: 0,
                scanned_bytes: 0,
                next: None,
            },
        }
    }

    fn batch(&self) -> usize {
        if self.words.is_empty() {
            self.limit.min(BATCH)
        } else {
            BATCH
        }
    }

    fn matches(&self, message: &Kept, payload: &Payload) -> bool {
        if self.words.is_empty() {
            return true;
        }
        let mut text = String::new();
        for (name, value) in &message.headers {
            text.push_str(name);
            text.push_str(": ");
            text.push_str(value);
            text.push('\n');
        }
        match &payload.read {
            Reading::Json { text: body } | Reading::Text { text: body } => text.push_str(body),
            Reading::Protobuf { messages, .. } => {
                for body in messages {
                    text.push_str(body);
                }
            }
            Reading::Empty | Reading::Binary | Reading::Failed { .. } => {
                text.push_str(&String::from_utf8_lossy(&payload.bytes.0));
            }
        }
        let text = text.to_lowercase();
        self.words.iter().all(|word| text.contains(word.as_str()))
    }

    /// Looks at one message, and says whether that was the last one to look at.
    async fn take(&mut self, source: &impl Source, message: Kept) -> bool {
        self.page.scanned += 1;
        self.page.scanned_bytes += message.size();
        let payload = source.read(&message).await;
        if self.matches(&message, &payload) {
            let (preview, format) = preview(&payload);
            self.page.rows.push(MessageRow {
                seq: message.seq,
                at: message.at,
                size: message.size(),
                subject: message.subject,
                preview,
                format,
            });
        }
        self.page.rows.len() >= self.limit
            || self.page.scanned >= self.scan_limit
            || self.out_of_time()
    }

    fn out_of_time(&self) -> bool {
        self.started.elapsed() > LONGEST
    }

    async fn older(mut self, source: &impl Source, first: u64, end: u64) -> Result<MessagePage> {
        let batch = self.batch();
        let mut walk = Backwards::new(first, end, batch);
        while let Some(from) = walk.ask() {
            let (messages, more) = source.fetch(from, batch).await?;
            for message in walk.answer(messages, more).into_iter().flatten() {
                let seq = message.seq;
                if self.take(source, message).await {
                    self.page.next = (seq > first).then_some(From::Before { seq });
                    return Ok(self.page);
                }
            }
        }
        Ok(self.page)
    }

    async fn newer(
        mut self,
        source: &impl Source,
        mut from: u64,
        last: u64,
    ) -> Result<MessagePage> {
        let batch = self.batch();
        loop {
            let (messages, more) = source.fetch(from, batch).await?;
            let read_on = more && !messages.is_empty();
            for message in messages {
                let seq = message.seq;
                from = seq + 1;
                if self.take(source, message).await {
                    self.page.next = (seq < last).then_some(From::Sequence { seq: seq + 1 });
                    return Ok(self.page);
                }
            }
            if !read_on {
                return Ok(self.page);
            }
        }
    }
}

/// The first sequence stored at or after `time`, found by halving: as good for 500
/// million messages as for 500, with any NATS.
async fn sequence_at(source: &impl Source, first: u64, last: u64, time: Time) -> Result<u64> {
    let (mut low, mut high) = (first, last + 1);
    while low < high {
        let middle = low + (high - low) / 2;
        let (found, _) = source.fetch(middle, 1).await?;
        match found.first() {
            Some(message) if message.at < time => low = message.seq + 1,
            _ => high = middle,
        }
    }
    Ok(low)
}

impl Handle<MessageList> for Backend {
    async fn handle(&self, _: &Caller, op: MessageList) -> Result<MessagePage> {
        let subject = match op.subject.as_deref().map(str::trim) {
            None | Some("") => ">",
            Some(subject) => api::subject(subject)?,
        };
        let nats = self.js(op.cluster).await?;
        let info = streams::info(&nats, &op.stream).await?;
        let state = &info["state"];
        let first = state["first_seq"].as_u64().unwrap_or(0).max(1);
        let last = state["last_seq"].as_u64().unwrap_or(0);
        let scan = Scan::new(&op.search, op.limit, op.scan_limit);
        if state["messages"].as_u64().unwrap_or(0) == 0 {
            return Ok(scan.page);
        }
        let batched = config::stream(&info["config"]).allow_direct
            && api::at_least(&nats.client.server_info().version, 2, 11);
        let source = |subject| Live {
            backend: self,
            cluster: op.cluster,
            nats: &nats,
            stream: &op.stream,
            subject,
            batched,
        };
        let wanted = source(subject);
        match op.from {
            From::Newest => scan.older(&wanted, first, last + 1).await,
            From::Before { seq } => scan.older(&wanted, first, seq.min(last + 1)).await,
            From::Sequence { seq } => scan.newer(&wanted, seq.max(first), last).await,
            From::Time { time } => {
                // By every subject: the time of a place does not depend on the filter.
                let from = sequence_at(&source(">"), first, last, time).await?;
                scan.newer(&wanted, from, last).await
            }
        }
    }
}

impl Handle<MessageGet> for Backend {
    async fn handle(&self, _: &Caller, op: MessageGet) -> Result<StoredMessage> {
        let nats = self.js(op.cluster).await?;
        let message = one(&nats, &op.stream, op.seq).await?;
        let payload = read_payload(
            self,
            op.cluster,
            &message.subject,
            &message.headers,
            &message.body,
        )
        .await;
        Ok(StoredMessage {
            seq: message.seq,
            at: message.at,
            subject: message.subject,
            headers: message.headers,
            payload,
        })
    }
}

impl Handle<MessageBody> for Backend {
    async fn handle(&self, _: &Caller, op: MessageBody) -> Result<Blob> {
        let nats = self.js(op.cluster).await?;
        let message = one(&nats, &op.stream, op.seq).await?;
        Ok(Blob(message.body.to_vec()))
    }
}

impl Handle<MessageDelete> for Backend {
    async fn handle(&self, _: &Caller, op: MessageDelete) -> Result<()> {
        let nats = self.js(op.cluster).await?;
        let stream = api::name("stream", &op.stream)?;
        let request = json!({ "seq": op.seq, "no_erase": !op.erase });
        ask(&nats, &format!("STREAM.MSG.DELETE.{stream}"), &request).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A stream of `count` messages, one a second, every tenth of them "gold".
    struct Made {
        count: u64,
        fetches: AtomicUsize,
    }

    fn made(count: u64) -> Made {
        Made {
            count,
            fetches: AtomicUsize::new(0),
        }
    }

    impl Source for Made {
        async fn fetch(&self, from: u64, batch: usize) -> Result<(Vec<Kept>, bool)> {
            self.fetches.fetch_add(1, Ordering::Relaxed);
            let end = (from + batch as u64).min(self.count + 1);
            let messages = (from..end)
                .map(|seq| Kept {
                    seq,
                    at: Time(seq as i64 * 1000),
                    subject: "orders.new".into(),
                    headers: Vec::new(),
                    header_bytes: 0,
                    body: if seq % 10 == 0 { "gold" } else { "lead" }.into(),
                })
                .collect();
            Ok((messages, end <= self.count))
        }

        async fn read(&self, message: &Kept) -> Payload {
            let text = String::from_utf8_lossy(&message.body).into_owned();
            Payload {
                size: message.body.len() as u64,
                bytes: Blob(message.body.to_vec()),
                read: Reading::Text { text },
                steps: Vec::new(),
            }
        }
    }

    fn seqs(page: &MessagePage) -> Vec<u64> {
        page.rows.iter().map(|r| r.seq).collect()
    }

    #[tokio::test]
    async fn a_search_stops_at_its_limit_and_says_where_to_go_on() {
        let source = made(500_000_000);
        let page = Scan::new("GOLD", 50, 100)
            .older(&source, 1, 500_000_001)
            .await
            .unwrap();
        assert_eq!(page.scanned, 100);
        assert_eq!(page.scanned_bytes, 400);
        assert_eq!(page.rows.len(), 10);
        assert_eq!(page.next, Some(From::Before { seq: 499_999_901 }));
        assert!(source.fetches.load(Ordering::Relaxed) <= 2);
    }

    #[tokio::test]
    async fn a_page_stops_at_its_rows_both_ways() {
        let source = made(25);
        let page = Scan::new("", 10, 1000).older(&source, 1, 26).await.unwrap();
        assert_eq!(seqs(&page), (16..=25).rev().collect::<Vec<_>>());
        assert_eq!(page.next, Some(From::Before { seq: 16 }));
        let page = Scan::new("", 10, 1000)
            .newer(&source, 21, 25)
            .await
            .unwrap();
        assert_eq!(seqs(&page), [21, 22, 23, 24, 25]);
        assert_eq!(page.next, None);
        let page = Scan::new("", 10, 1000).older(&source, 1, 11).await.unwrap();
        assert_eq!(page.next, None, "the oldest was reached");
    }

    #[tokio::test]
    async fn a_time_is_found_by_halving() {
        let source = made(500_000_000);
        let seq = sequence_at(&source, 1, 500_000_000, Time(1_234_000 - 1))
            .await
            .unwrap();
        assert_eq!(seq, 1234);
        assert!(source.fetches.load(Ordering::Relaxed) < 40);
    }

    #[test]
    fn headers_are_read_in_their_order() {
        let block = b"NATS/1.0\r\nZ: 1\r\nA:  two: parts\r\n\r\n";
        assert_eq!(
            parse_headers(block),
            [("Z".into(), "1".into()), ("A".into(), "two: parts".into())]
        );
    }
}
