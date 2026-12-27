//! Puts the messages of remote calls together, one message at a time as they
//! arrive. It holds a bounded number of calls, frames and bytes, and forgets the
//! oldest.

use crate::Schemas;
use crate::payload::{self, DECODE_LIMIT, Expect};
use crate::rules::{self, Tokens, step};
use relay_api::decode::{
    Call, CallRules, CapturedFrame, Direction, Frame, FrameKind, Method, Outcome, Profile,
};
use relay_api::messages::{Payload, Reading};
use relay_api::{Blob, Time};
use std::collections::{HashMap, VecDeque};

/// How long a call may go without any answer before it counts as unanswered.
const PATIENCE_MS: f64 = 30_000.0;
/// The bytes of all payloads that one reading of a call decodes.
const READ_BUDGET: usize = 4 << 20;
/// The frames of one capture.
pub const CAPTURE: usize = 1000;
/// Messages that fit no call yet wait this long. Each subscription keeps the order
/// of its own messages only, so a reply can be taken before its request.
const HOLD_MS: f64 = 2000.0;
const HELD: usize = 1024;
const HELD_BYTES: usize = 4 << 20;

/// A message kept until its call shows up.
struct Held {
    at_ms: f64,
    subject: String,
    reply: Option<String>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Held {
    fn wire(&self) -> Wire<'_> {
        Wire {
            at_ms: self.at_ms,
            subject: &self.subject,
            reply: self.reply.as_deref(),
            headers: &self.headers,
            body: &self.body,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub calls: usize,
    /// Frames kept of one call; later ones are only counted.
    pub frames: usize,
    pub bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            calls: 500,
            frames: 1000,
            bytes: 64 << 20,
        }
    }
}

/// One message as it came from NATS.
#[derive(Debug, Clone, Copy)]
pub struct Wire<'a> {
    /// Milliseconds since 1970.
    pub at_ms: f64,
    pub subject: &'a str,
    pub reply: Option<&'a str>,
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
}

struct Raw {
    at_ms: f64,
    direction: Direction,
    kind: FrameKind,
    subject: String,
    headers: Vec<(String, String)>,
    /// At most [`DECODE_LIMIT`] and a byte, to tell that there was more.
    body: Vec<u8>,
    size: u64,
    seq: Option<u64>,
    count: u32,
    expected: Option<u64>,
    /// The template the subject fitted, or "" for the reply subject.
    pattern: String,
    /// How a frame of a stream was found to belong here.
    bound: Option<&'static str>,
}

struct Record {
    serial: u64,
    id: String,
    subject: String,
    reply: Option<String>,
    profile: String,
    rules: CallRules,
    tokens: Tokens,
    method: Option<Method>,
    stream: Option<String>,
    problem: Option<String>,
    frames: Vec<Raw>,
    total: u32,
    /// The next sequence of data, up and down.
    next: [Option<u64>; 2],
    gap: bool,
    /// How the callee ended it.
    end: Option<Outcome>,
    answered: bool,
    unanswered: bool,
    at_ms: f64,
    last_ms: f64,
    bytes: usize,
    revision: u64,
}

impl Record {
    fn outcome(&self) -> Outcome {
        match &self.end {
            Some(error @ Outcome::Error { .. }) => error.clone(),
            _ if self.gap => Outcome::Gap,
            Some(end) => end.clone(),
            None if self.unanswered => Outcome::NoReply,
            None => Outcome::Running,
        }
    }

    fn call(&self) -> Call {
        let outcome = self.outcome();
        let over = !matches!(outcome, Outcome::Running | Outcome::NoReply);
        Call {
            id: self.id.clone(),
            at: Time(self.at_ms as i64),
            subject: self.subject.clone(),
            method: self.method.clone(),
            caller: rules::token(&self.tokens, "caller").map(str::to_owned),
            outcome,
            duration_ms: (over && self.total > 1).then(|| (self.last_ms - self.at_ms).max(0.0)),
            frames: self.total,
        }
    }

    fn streams(&self) -> bool {
        self.method
            .as_ref()
            .is_none_or(|m| m.client_streams || m.server_streams)
    }
}

/// The calls seen so far, oldest first.
#[derive(Default)]
pub struct Recorder {
    limits: Limits,
    calls: VecDeque<Record>,
    by_id: HashMap<String, u64>,
    by_reply: HashMap<String, u64>,
    /// By profile and stream id.
    by_stream: HashMap<(String, String), u64>,
    /// Messages that fit no call so far, in the order they came.
    held: VecDeque<Held>,
    held_bytes: usize,
    /// Set when a held message may have found its call.
    opened: bool,
    serial: u64,
    revision: u64,
    bytes: usize,
}

/// Which way a frame goes and how it was matched to its call.
struct Arrival<'a> {
    direction: Direction,
    usual: FrameKind,
    pattern: &'a str,
    bound: Option<&'static str>,
}

fn kind_named(name: &str) -> FrameKind {
    match name.to_ascii_lowercase().as_str() {
        "request" => FrameKind::Request,
        "reply" => FrameKind::Reply,
        "open" => FrameKind::Open,
        "ack" => FrameKind::Ack,
        "data" => FrameKind::Data,
        "control" => FrameKind::Control,
        _ => FrameKind::Unknown,
    }
}

impl Recorder {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    pub fn clear(&mut self) {
        let (serial, revision) = (self.serial, self.revision);
        *self = Self::new(self.limits);
        (self.serial, self.revision) = (serial, revision);
    }

    /// Counts up with every change.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The calls with news since `revision`, the longest ago first.
    pub fn changed(&self, since: u64) -> Vec<Call> {
        let mut changed: Vec<&Record> = self.calls.iter().filter(|c| c.revision > since).collect();
        changed.sort_by_key(|c| c.revision);
        changed.into_iter().map(Record::call).collect()
    }

    fn record(&self, serial: u64) -> Option<&Record> {
        let i = self
            .calls
            .binary_search_by_key(&serial, |c| c.serial)
            .ok()?;
        self.calls.get(i)
    }

    fn record_mut(&mut self, serial: u64) -> Option<&mut Record> {
        let i = self
            .calls
            .binary_search_by_key(&serial, |c| c.serial)
            .ok()?;
        self.calls.get_mut(i)
    }

    /// Takes a message. `false` if it belongs to no call, at least not yet: it is
    /// held for a moment in case its call comes on another subscription.
    pub fn push(&mut self, wire: Wire<'_>, schemas: &Schemas, profiles: &[Profile]) -> bool {
        while self
            .held
            .front()
            .is_some_and(|h| wire.at_ms - h.at_ms > HOLD_MS)
        {
            self.release();
        }
        if !self.place(wire, schemas, profiles) {
            self.hold(wire);
            return false;
        }
        // What was held comes before anything that arrives from now on, or its
        // sequences would seem to have gaps.
        while std::mem::take(&mut self.opened) && !self.held.is_empty() {
            for held in std::mem::take(&mut self.held) {
                if self.place(held.wire(), schemas, profiles) {
                    self.held_bytes -= held.body.len();
                } else {
                    self.held.push_back(held);
                }
            }
        }
        true
    }

    fn release(&mut self) {
        if let Some(old) = self.held.pop_front() {
            self.held_bytes -= old.body.len();
        }
    }

    fn hold(&mut self, wire: Wire<'_>) {
        if wire.body.len() > DECODE_LIMIT {
            return;
        }
        self.held_bytes += wire.body.len();
        self.held.push_back(Held {
            at_ms: wire.at_ms,
            subject: wire.subject.to_owned(),
            reply: wire.reply.map(str::to_owned),
            headers: wire.headers.to_vec(),
            body: wire.body.to_vec(),
        });
        while self.held.len() > HELD || self.held_bytes > HELD_BYTES {
            self.release();
        }
    }

    fn place(&mut self, wire: Wire<'_>, schemas: &Schemas, profiles: &[Profile]) -> bool {
        if let Some(&serial) = self.by_reply.get(wire.subject) {
            let arrival = Arrival {
                direction: Direction::Down,
                usual: FrameKind::Reply,
                pattern: "",
                bound: None,
            };
            return self.add(serial, wire, arrival, schemas);
        }
        let enabled = || {
            profiles
                .iter()
                .filter(|p| p.enabled)
                .filter_map(|p| p.calls.as_ref().map(|c| (p, c)))
        };
        // The first template whose method is known, else the first that fits.
        let mut fitting = None;
        for (profile, calls) in enabled() {
            let Some(tokens) = rules::matches(&calls.call, wire.subject) else {
                continue;
            };
            let method = rules::method_of(calls, &tokens, schemas);
            let known = method.is_ok();
            if known || fitting.is_none() {
                fitting = Some((profile, calls, tokens, method));
            }
            if known {
                break;
            }
        }
        if let Some((profile, calls, tokens, method)) = fitting {
            return self.open(wire, schemas, &profile.name, calls, (tokens, method));
        }
        for (profile, calls) in enabled() {
            for (pattern, direction) in [(&calls.up, Direction::Up), (&calls.down, Direction::Down)]
            {
                if pattern.is_empty() {
                    continue;
                }
                let Some(tokens) = rules::matches(pattern, wire.subject) else {
                    continue;
                };
                let Some((serial, bound)) =
                    self.stream_of(&profile.name, calls, &tokens, wire.headers, schemas)
                else {
                    continue;
                };
                let arrival = Arrival {
                    direction,
                    usual: FrameKind::Data,
                    pattern,
                    bound: Some(bound),
                };
                return self.add(serial, wire, arrival, schemas);
            }
        }
        false
    }

    /// A message on the subject of a call: a new call, or one more of a known one.
    fn open(
        &mut self,
        wire: Wire<'_>,
        schemas: &Schemas,
        profile: &str,
        rules: &CallRules,
        (tokens, method): (Tokens, Result<Method, String>),
    ) -> bool {
        let id = rules::header(wire.headers, &rules.call_id_header).filter(|id| !id.is_empty());
        let kind = rules::header(wire.headers, &rules.frame_header).map(kind_named);
        let arrival = |usual| Arrival {
            direction: Direction::Up,
            usual,
            pattern: &rules.call,
            bound: None,
        };
        if let Some(&serial) = id.and_then(|id| self.by_id.get(id))
            && self
                .record(serial)
                .is_some_and(|c| c.subject == wire.subject)
            && kind.is_some_and(|k| !matches!(k, FrameKind::Request | FrameKind::Open))
        {
            return self.add(serial, wire, arrival(FrameKind::Data), schemas);
        }
        self.serial += 1;
        let serial = self.serial;
        let id = match id {
            Some(id) if !self.by_id.contains_key(id) => id.to_owned(),
            Some(id) => format!("{id}~{serial}"),
            None => format!("call-{serial}"),
        };
        let problem = match &method {
            Ok(method) => rules::disagreement(rules, method, wire.headers),
            Err(reason) => Some(reason.clone()),
        };
        self.opened = true;
        self.by_id.insert(id.clone(), serial);
        if let Some(reply) = wire.reply {
            self.by_reply.insert(reply.to_owned(), serial);
        }
        self.calls.push_back(Record {
            serial,
            id,
            subject: wire.subject.to_owned(),
            reply: wire.reply.map(str::to_owned),
            profile: profile.to_owned(),
            rules: rules.clone(),
            tokens,
            method: method.ok(),
            stream: None,
            problem,
            frames: Vec::new(),
            total: 0,
            next: [None; 2],
            gap: false,
            end: None,
            answered: false,
            unanswered: false,
            at_ms: wire.at_ms,
            last_ms: wire.at_ms,
            bytes: 0,
            revision: 0,
        });
        self.add(serial, wire, arrival(FrameKind::Request), schemas)
    }

    /// The call that a frame on an `up` or `down` subject belongs to, and why.
    fn stream_of(
        &mut self,
        profile: &str,
        rules: &CallRules,
        tokens: &Tokens,
        headers: &[(String, String)],
        schemas: &Schemas,
    ) -> Option<(u64, &'static str)> {
        // A frame that says which call it is of waits for that call rather than
        // being guessed onto another.
        let stream = rules::token(tokens, "stream");
        let key = stream.map(|s| (profile.to_owned(), s.to_owned()));
        if let Some(id) = rules::header(headers, &rules.call_id_header).filter(|id| !id.is_empty())
        {
            let &serial = self.by_id.get(id)?;
            if let Some(key) = key.filter(|key| !self.by_stream.contains_key(key)) {
                self.record_mut(serial)?.stream = Some(key.1.clone());
                self.by_stream.insert(key, serial);
            }
            return Some((serial, "call id header"));
        }
        if let Some(&serial) = key.as_ref().and_then(|key| self.by_stream.get(key)) {
            return Some((serial, "stream token"));
        }
        // Calls that could have this stream: still open, without one, and agreeing
        // on every part of the subject that both name.
        let candidates: Vec<&Record> = self
            .calls
            .iter()
            .rev()
            .filter(|c| c.profile == profile && c.end.is_none() && c.stream.is_none())
            .filter(|c| c.streams())
            .filter(|c| {
                tokens.iter().all(|(name, value)| {
                    name == "method" || rules::token(&c.tokens, name).is_none_or(|own| own == value)
                })
            })
            .collect();
        let named = stream.and_then(|stream| {
            if let Some(c) = candidates.iter().find(|c| c.id == stream) {
                return Some((c.serial, "stream token is the call id"));
            }
            candidates
                .iter()
                .find(|c| names(c, stream, schemas))
                .map(|c| (c.serial, "named in the opening frames"))
        });
        // A guess only where no other call could be meant.
        let found = named.or_else(|| match candidates[..] {
            [only] => Some((only.serial, "the only call it can be")),
            _ => None,
        })?;
        if let Some(key) = key {
            self.record_mut(found.0)?.stream = Some(key.1.clone());
            self.by_stream.insert(key, found.0);
        }
        Some(found)
    }

    fn add(
        &mut self,
        serial: u64,
        wire: Wire<'_>,
        arrival: Arrival<'_>,
        schemas: &Schemas,
    ) -> bool {
        self.revision += 1;
        let (limits, revision) = (self.limits, self.revision);
        let Some(call) = self.record_mut(serial) else {
            return false;
        };
        let rules = &call.rules;
        let kind = match rules::header(wire.headers, &rules.frame_header) {
            Some(name) => kind_named(name),
            None => arrival.usual,
        };
        let seq = rules::header(wire.headers, &rules.sequence_header)
            .and_then(|s| s.trim().parse::<u64>().ok());
        let count = rules::header(wire.headers, &rules.count_header)
            .and_then(|s| payload::count_of(s).ok())
            .unwrap_or(1);
        let mut expected = None;
        if let Some(seq) = seq
            && kind == FrameKind::Data
        {
            let next = &mut call.next[usize::from(arrival.direction == Direction::Down)];
            expected = next.filter(|&n| n != seq);
            call.gap |= expected.is_some();
            // A batch covers as many numbers as it has messages.
            *next = Some(seq.saturating_add(u64::from(count)));
        }
        if arrival.direction == Direction::Down {
            call.answered = true;
            call.unanswered = false;
            let status = rules::header(wire.headers, &rules.status_header);
            if rules::header(wire.headers, "Nats-Status") == Some("503") {
                call.end = Some(Outcome::Error {
                    code: 503,
                    text: "no responders".into(),
                });
            } else if let Some(status) = status.filter(|s| rules::is_error_status(s)) {
                let status = status.trim();
                let code = status.parse().unwrap_or(-1);
                let mut text = error_message(schemas, &rules.error_type, wire.body);
                if text.is_empty() && code == -1 {
                    text = status.chars().take(200).collect();
                }
                call.end = Some(Outcome::Error { code, text });
            } else if call.end.is_none()
                && (kind == FrameKind::Reply || (status.is_some() && kind != FrameKind::Ack))
            {
                call.end = Some(Outcome::Ok);
            }
        }
        // A stream can be named by what opens or acknowledges it.
        let opens = matches!(kind, FrameKind::Open | FrameKind::Ack | FrameKind::Reply);
        // One that was held may be a little older than its call.
        let at_ms = wire.at_ms.max(call.at_ms);
        call.total = call.total.saturating_add(1);
        call.last_ms = call.last_ms.max(at_ms);
        call.revision = revision;
        let mut added = 0;
        if call.frames.len() < limits.frames {
            let body = wire.body[..wire.body.len().min(DECODE_LIMIT + 1)].to_vec();
            let headers: usize = wire.headers.iter().map(|(n, v)| n.len() + v.len()).sum();
            added = body.len() + wire.subject.len() + headers + size_of::<Raw>();
            call.bytes += added;
            call.frames.push(Raw {
                at_ms,
                direction: arrival.direction,
                kind,
                subject: wire.subject.to_owned(),
                headers: wire.headers.to_vec(),
                body,
                size: wire.body.len() as u64,
                seq,
                count,
                expected,
                pattern: arrival.pattern.to_owned(),
                bound: arrival.bound,
            });
        }
        self.opened |= opens;
        self.bytes += added;
        self.forget_oldest();
        true
    }

    fn forget_oldest(&mut self) {
        while self.calls.len() > self.limits.calls
            || (self.bytes > self.limits.bytes && self.calls.len() > 1)
        {
            let Some(old) = self.calls.pop_front() else {
                return;
            };
            self.bytes -= old.bytes;
            let serial = old.serial;
            let drop_from = |map: &mut HashMap<String, u64>, key: &str| {
                if map.get(key) == Some(&serial) {
                    map.remove(key);
                }
            };
            drop_from(&mut self.by_id, &old.id);
            if let Some(reply) = &old.reply {
                drop_from(&mut self.by_reply, reply);
            }
            if let Some(stream) = old.stream {
                self.by_stream.remove(&(old.profile, stream));
            }
        }
    }

    /// Marks calls that nothing answered for too long. "No reply" means that none
    /// was seen.
    pub fn sweep(&mut self, now_ms: f64) {
        for call in &mut self.calls {
            if !call.answered && !call.unanswered && now_ms - call.last_ms > PATIENCE_MS {
                call.unanswered = true;
                self.revision += 1;
                call.revision = self.revision;
            }
        }
    }

    /// Newest first. `search` is looked for in the id, subject and method.
    pub fn list(&self, search: &str, limit: usize) -> Vec<Call> {
        let search = search.trim().to_lowercase();
        let fits = |c: &&Record| {
            let method = c.method.as_ref().map_or("", |m| &m.path);
            search.is_empty()
                || [c.id.as_str(), &c.subject, method]
                    .iter()
                    .any(|text| text.to_lowercase().contains(&search))
        };
        let newest = self.calls.iter().rev().filter(fits).take(limit);
        newest.map(Record::call).collect()
    }

    pub fn get(&self, id: &str) -> Option<Call> {
        self.record(*self.by_id.get(id)?).map(Record::call)
    }

    /// The frames of a call, read by the rules it was recorded with.
    pub fn frames(&self, id: &str, schemas: &Schemas) -> Option<Vec<Frame>> {
        let call = self.record(*self.by_id.get(id)?)?;
        let mut budget = READ_BUDGET;
        let frames = call.frames.iter().map(|raw| {
            let read = budget >= raw.body.len();
            budget = budget.saturating_sub(raw.body.len());
            Frame {
                after_ms: raw.at_ms - call.at_ms,
                direction: raw.direction,
                kind: raw.kind,
                subject: raw.subject.clone(),
                headers: raw.headers.clone(),
                payload: frame_payload(call, raw, schemas, read),
                seq: raw.seq,
                count: raw.count,
                expected: raw.expected,
            }
        });
        Some(frames.collect())
    }

    /// Puts one call together from captured frames and adds it, as if it began at
    /// `now_ms`. Answers its id.
    pub fn import(
        &mut self,
        frames: &[CapturedFrame],
        now_ms: f64,
        schemas: &Schemas,
        profiles: &[Profile],
    ) -> Result<String, String> {
        if frames.is_empty() || frames.len() > CAPTURE {
            return Err(format!("A capture holds 1 to {CAPTURE} frames."));
        }
        let mut alone = Recorder::new(self.limits);
        let mut last = 0.0;
        for (i, frame) in frames.iter().enumerate() {
            let at = frame.after_ms;
            if !(at.is_finite() && at >= last) {
                return Err(format!("Frame {}: the times go up from 0.", i + 1));
            }
            last = at;
            let wire = Wire {
                at_ms: now_ms + at,
                subject: &frame.subject,
                reply: frame.reply.as_deref(),
                headers: &frame.headers,
                body: &frame.body.0,
            };
            if !alone.push(wire, schemas, profiles) {
                return Err(format!(
                    "Frame {}: {} belongs to no call of the profiles.",
                    i + 1,
                    frame.subject
                ));
            }
            if alone.calls.len() > 1 {
                return Err(format!("Frame {} begins a second call.", i + 1));
            }
        }
        let mut call = alone.calls.pop_front().ok_or("No call was made.")?;
        // The capture is all there is.
        call.unanswered = !call.answered;
        self.serial += 1;
        self.revision += 1;
        call.serial = self.serial;
        call.revision = self.revision;
        if self.by_id.contains_key(&call.id) {
            call.id = format!("{}~{}", call.id, call.serial);
        }
        // Later traffic does not add to what was imported.
        call.reply = None;
        call.stream = None;
        let id = call.id.clone();
        self.by_id.insert(id.clone(), call.serial);
        self.bytes += call.bytes;
        self.calls.push_back(call);
        self.forget_oldest();
        Ok(id)
    }
}

/// Whether a frame that opened or acknowledged the stream names it.
fn names(call: &Record, stream: &str, schemas: &Schemas) -> bool {
    let quoted = serde_json::Value::from(stream).to_string();
    call.frames
        .iter()
        .take(8)
        .filter(|f| matches!(f.kind, FrameKind::Open | FrameKind::Ack | FrameKind::Reply))
        .any(|f| {
            f.headers.iter().any(|(_, v)| v == stream)
                || match frame_payload(call, f, schemas, true).read {
                    Reading::Protobuf { messages, .. } => {
                        messages.iter().any(|m| m.contains(&quoted))
                    }
                    Reading::Json { text } => text.contains(&quoted),
                    _ => false,
                }
        })
}

/// The `message` field of an error reply.
fn error_message(schemas: &Schemas, error_type: &str, body: &[u8]) -> String {
    if error_type.is_empty() {
        return String::new();
    }
    let expect = Expect::Type {
        name: error_type,
        batch: None,
    };
    let Reading::Protobuf { messages, .. } = payload::read(schemas, body, &expect, Vec::new()).read
    else {
        return String::new();
    };
    messages
        .first()
        .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
        .and_then(|v| Some(v.get("message")?.as_str()?.chars().take(200).collect()))
        .unwrap_or_default()
}

/// The type of a frame, and what says so.
fn type_of<'a>(call: &'a Record, raw: &Raw) -> Option<(&'a str, &'a str)> {
    let rules = &call.rules;
    let error =
        rules::header(&raw.headers, &rules.status_header).is_some_and(rules::is_error_status);
    let method = call.method.as_ref();
    let (name, from) = match raw.kind {
        _ if error => (rules.error_type.as_str(), rules.status_header.as_str()),
        FrameKind::Control => (rules.control_type.as_str(), "control type of the profile"),
        FrameKind::Open | FrameKind::Ack => (rules.open_type.as_str(), "open type of the profile"),
        _ => match (method, raw.direction) {
            (Some(m), Direction::Up) => (m.input.as_str(), m.path.as_str()),
            (Some(m), Direction::Down) => (m.output.as_str(), m.path.as_str()),
            (None, _) => ("", ""),
        },
    };
    (!name.is_empty()).then_some((name, from))
}

fn frame_payload(call: &Record, raw: &Raw, schemas: &Schemas, read: bool) -> Payload {
    let mut steps = vec![step("call", "id", &call.id)];
    if let Some(reply) = &call.reply {
        steps.push(step("reply", &call.subject, reply));
    }
    match raw.pattern.as_str() {
        "" => steps.push(step("rule", "reply subject", &call.profile)),
        pattern => steps.push(step("rule", pattern, &call.profile)),
    }
    if let Some(stream) = &call.stream
        && let Some(bound) = raw.bound
    {
        steps.push(step("stream", bound, stream));
    }
    if let Some(method) = &call.method {
        steps.push(step("method", &call.subject, &method.path));
    }
    if let Some(problem) = &call.problem {
        steps.push(step("problem", &call.subject, problem));
    }
    let typed = type_of(call, raw);
    if let Some((name, from)) = typed {
        steps.push(step("type", from, name));
    }
    let count = rules::header(&raw.headers, &call.rules.count_header);
    let expect = match typed {
        _ if !read => Expect::Binary,
        Some((name, _)) => Expect::Type {
            name,
            batch: count.map(|c| (c, call.rules.batch)),
        },
        None => Expect::Guess,
    };
    let mut payload = payload::read(schemas, &raw.body, &expect, steps);
    if !read {
        payload.read = Reading::Failed {
            type_name: typed.map(|(name, _)| name.to_owned()),
            error: "Not read: the call is too large to show all at once.".into(),
        };
        payload.bytes = Blob(raw.body[..raw.body.len().min(1024)].to_vec());
    }
    payload.size = raw.size;
    payload
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::to_protobuf;
    use crate::rules::tests::profile;
    use crate::schema::tests::shop;

    struct Bench {
        schemas: Schemas,
        profiles: Vec<Profile>,
        calls: Recorder,
        now: f64,
    }

    impl Bench {
        fn new() -> Self {
            Self {
                schemas: shop(),
                profiles: vec![profile()],
                calls: Recorder::new(Limits::default()),
                now: 1000.0,
            }
        }

        fn send(
            &mut self,
            subject: &str,
            reply: Option<&str>,
            headers: &[(&str, &str)],
            body: &[u8],
        ) -> bool {
            self.now += 5.0;
            let headers: Vec<_> = headers
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect();
            let wire = Wire {
                at_ms: self.now,
                subject,
                reply,
                headers: &headers,
                body,
            };
            self.calls.push(wire, &self.schemas, &self.profiles)
        }

        fn body(&self, type_name: &str, json: &str) -> Vec<u8> {
            to_protobuf(&self.schemas, type_name, json).unwrap()
        }

        fn only(&self) -> Call {
            let mut all = self.calls.list("", 10);
            assert_eq!(all.len(), 1);
            all.remove(0)
        }

        fn frames(&self) -> Vec<Frame> {
            self.calls.frames(&self.only().id, &self.schemas).unwrap()
        }
    }

    fn message(frame: &Frame) -> &str {
        match &frame.payload.read {
            Reading::Protobuf { messages, .. } => &messages[0],
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_request_and_its_reply_make_a_call() {
        let mut bench = Bench::new();
        let order = bench.body("shop.v1.Order", r#"{"orderId":"o-7"}"#);
        // A zero-byte request is a request with nothing set.
        assert!(bench.send(
            "rpc.Orders.web.Get",
            Some("_INBOX.a.1"),
            &[("Rpc-Id", "c1")],
            b""
        ));
        assert_eq!(bench.only().outcome, Outcome::Running);
        assert!(bench.send("_INBOX.a.1", None, &[("Rpc-Status", "0")], &order));
        let call = bench.only();
        assert_eq!(call.id, "c1");
        assert_eq!(call.outcome, Outcome::Ok);
        assert_eq!(call.caller.as_deref(), Some("web"));
        assert_eq!(call.duration_ms, Some(5.0));
        let frames = bench.frames();
        assert_eq!(frames[0].kind, FrameKind::Request);
        assert_eq!(message(&frames[0]), "{}");
        assert_eq!(frames[1].kind, FrameKind::Reply);
        assert!(message(&frames[1]).contains("o-7"));
        assert!(
            !bench.send("_INBOX.other", None, &[], b""),
            "nobody's reply"
        );
    }

    #[test]
    fn an_error_reply_reads_as_the_error_type() {
        let mut bench = Bench::new();
        let error = bench.body("shop.v1.Error", r#"{"code":5,"message":"no such order"}"#);
        bench.send("rpc.Orders.web.Get", Some("_INBOX.a.1"), &[], b"");
        bench.send("_INBOX.a.1", None, &[("Rpc-Status", "5")], &error);
        assert_eq!(
            bench.only().outcome,
            Outcome::Error {
                code: 5,
                text: "no such order".into()
            }
        );
        let payload = &bench.frames()[1].payload;
        assert!(
            matches!(&payload.read, Reading::Protobuf { type_name, .. } if type_name == "shop.v1.Error")
        );
    }

    #[test]
    fn a_header_that_disagrees_is_reported() {
        let mut bench = Bench::new();
        let header = [("Rpc-Method", "shop.v1.Orders/Watch")];
        bench.send("rpc.Orders.web.Get", Some("_INBOX.a.1"), &header, b"");
        let steps = &bench.frames()[0].payload.steps;
        assert!(
            steps
                .iter()
                .any(|s| s.what == "problem" && s.result.contains("Watch"))
        );
    }

    #[test]
    fn nothing_seen_in_time_is_no_reply() {
        let mut bench = Bench::new();
        bench.send("rpc.Orders.web.Get", Some("_INBOX.a.1"), &[], b"");
        bench.calls.sweep(bench.now + 29_000.0);
        assert_eq!(bench.only().outcome, Outcome::Running);
        bench.calls.sweep(bench.now + 31_000.0);
        assert_eq!(bench.only().outcome, Outcome::NoReply);
        bench.send("_INBOX.a.1", None, &[], b"");
        assert_eq!(
            bench.only().outcome,
            Outcome::Ok,
            "a late reply still counts"
        );
    }

    /// Open, ack, then data on the up and down subjects of stream `s9`.
    fn open_stream(bench: &mut Bench) {
        let window = bench.body("shop.v1.Window", r#"{"receiveWindow":8}"#);
        let headers = [("Rpc-Frame", "open")];
        assert!(bench.send(
            "rpc.Orders.web.Watch",
            Some("_INBOX.a.1"),
            &headers,
            &window
        ));
        assert!(bench.send("_INBOX.a.1", None, &[("Rpc-Frame", "ack")], &window));
    }

    #[test]
    fn a_stream_is_put_together_and_the_gap_after_a_batch_is_found() {
        let mut bench = Bench::new();
        open_stream(&mut bench);
        let item = bench.body("shop.v1.Item", r#"{"data":"x"}"#);
        let mut batch = Vec::new();
        for _ in 0..3 {
            prost::encoding::encode_varint(item.len() as u64, &mut batch);
            batch.extend(&item);
        }
        let up = "stream.web.s9.up";
        let down = "_INBOX.web.str.s9";
        let data = |seq| [("Rpc-Frame", "data"), ("Rpc-Seq", seq)];
        assert!(bench.send(up, None, &data("1"), &item));
        assert!(bench.send(down, None, &data("1"), &item));
        let three = [("Rpc-Frame", "data"), ("Rpc-Seq", "2"), ("Rpc-Count", "3")];
        assert!(bench.send(down, None, &three, &batch));
        assert!(bench.send(down, None, &data("5"), &item));
        assert_eq!(
            bench.only().outcome,
            Outcome::Running,
            "2 to 4 were the batch"
        );
        assert!(bench.send(down, None, &data("8"), &item));
        assert!(bench.send(up, None, &data("2"), &item));
        assert_eq!(bench.only().outcome, Outcome::Gap);
        let frames = bench.frames();
        let lost: Vec<_> = frames
            .iter()
            .filter_map(|f| Some((f.expected?, f.seq?)))
            .collect();
        assert_eq!(lost, [(6, 8)]);
        let Reading::Protobuf { messages, .. } = &frames[4].payload.read else {
            panic!()
        };
        assert_eq!((frames[4].count, messages.len()), (3, 3));
        assert_eq!(frames[0].kind, FrameKind::Open);
        assert_eq!(frames[1].kind, FrameKind::Ack);
        assert!(frames[2].payload.steps.iter().any(|s| s.what == "stream"));
        bench.send(
            down,
            None,
            &[("Rpc-Frame", "control"), ("Rpc-Status", "0")],
            b"",
        );
        assert_eq!(bench.only().outcome, Outcome::Gap, "a gap stays a gap");
    }

    #[test]
    fn a_wrong_batch_prefix_says_so() {
        let mut bench = Bench::new();
        open_stream(&mut bench);
        let headers = [("Rpc-Frame", "data"), ("Rpc-Count", "2")];
        bench.send("stream.web.s9.up", None, &headers, &[9, 0]);
        let frames = bench.frames();
        let Reading::Failed { error, .. } = &frames[2].payload.read else {
            panic!()
        };
        assert!(error.contains("varint length prefix"), "{error}");
    }

    #[test]
    fn a_stream_is_not_guessed_between_two_calls() {
        let mut bench = Bench::new();
        let headers = [("Rpc-Frame", "open")];
        bench.send("rpc.Orders.web.Watch", Some("_INBOX.a.1"), &headers, b"");
        bench.send("rpc.Orders.web.Watch", Some("_INBOX.a.2"), &headers, b"");
        assert!(!bench.send("_INBOX.web.str.s1", None, &[], b""));
        // Once one acknowledgement names the stream, it is known.
        let other = "syntax = \"proto3\"; package shop.v1; message Ack { string stream_id = 1; }";
        bench.schemas = Schemas::compile([
            ("shop/v1/orders.proto", crate::schema::tests::SHOP),
            ("shop/v1/money.proto", crate::schema::tests::MONEY),
            ("ack.proto", other),
        ])
        .unwrap();
        for p in &mut bench.profiles {
            p.calls.as_mut().unwrap().open_type = "shop.v1.Ack".into();
        }
        bench.calls.clear();
        bench.send("rpc.Orders.web.Watch", Some("_INBOX.a.3"), &headers, b"");
        bench.send("rpc.Orders.web.Watch", Some("_INBOX.a.4"), &headers, b"");
        let ack = bench.body("shop.v1.Ack", r#"{"streamId":"s1"}"#);
        bench.send("_INBOX.a.3", None, &[("Rpc-Frame", "ack")], &ack);
        assert!(bench.send("_INBOX.web.str.s1", None, &[], b""));
        let calls = bench.calls.list("", 10);
        assert_eq!((calls[0].frames, calls[1].frames), (1, 3));
    }

    #[test]
    fn the_oldest_are_forgotten() {
        let mut bench = Bench::new();
        bench.calls = Recorder::new(Limits {
            calls: 3,
            frames: 2,
            bytes: 1 << 20,
        });
        for i in 0..10 {
            let reply = format!("_INBOX.a.{i}");
            bench.send("rpc.Orders.web.Get", Some(&reply), &[], b"");
            for _ in 0..3 {
                bench.send(&reply, None, &[], b"");
            }
        }
        let calls = bench.calls.list("", 10);
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].frames, 4);
        assert_eq!(
            bench
                .calls
                .frames(&calls[0].id, &bench.schemas)
                .unwrap()
                .len(),
            2
        );
        assert!(!bench.send("_INBOX.a.0", None, &[], b""));
        for _ in 0..3 {
            bench.send("rpc.Orders.web.Get", None, &[], &vec![0; 600_000]);
        }
        assert_eq!(bench.calls.list("", 10).len(), 1, "bytes are bounded too");
    }

    #[test]
    fn a_capture_becomes_a_call_or_says_why_not() {
        let mut bench = Bench::new();
        let frame = |after_ms, subject: &str, reply: Option<&str>| CapturedFrame {
            after_ms,
            subject: subject.into(),
            reply: reply.map(str::to_owned),
            headers: Vec::new(),
            body: Blob::default(),
        };
        let (schemas, profiles) = (bench.schemas.clone(), bench.profiles.clone());
        let good = [
            frame(0.0, "rpc.Orders.web.Get", Some("_INBOX.a.1")),
            frame(4.0, "_INBOX.a.1", None),
        ];
        let id = bench
            .calls
            .import(&good, 50.0, &schemas, &profiles)
            .unwrap();
        let again = bench
            .calls
            .import(&good, 50.0, &schemas, &profiles)
            .unwrap();
        assert_ne!(id, again);
        assert_eq!(bench.calls.get(&id).unwrap().duration_ms, Some(4.0));
        let stray = [good[0].clone(), frame(1.0, "elsewhere", None)];
        let error = bench
            .calls
            .import(&stray, 0.0, &schemas, &profiles)
            .unwrap_err();
        assert!(error.starts_with("Frame 2:"), "{error}");
        let back = [good[0].clone(), frame(-1.0, "_INBOX.a.1", None)];
        assert!(bench.calls.import(&back, 0.0, &schemas, &profiles).is_err());
        assert!(bench.calls.import(&[], 0.0, &schemas, &profiles).is_err());
    }

    #[test]
    fn what_comes_ahead_of_its_call_waits_for_it() {
        let mut bench = Bench::new();
        let item = bench.body("shop.v1.Item", r#"{"data":"x"}"#);
        let data = |seq| [("Rpc-Frame", "data"), ("Rpc-Seq", seq)];
        // Taken from their subscriptions before the request that explains them.
        assert!(!bench.send("_INBOX.web.str.s9", None, &data("1"), &item));
        assert!(!bench.send("_INBOX.a.1", None, &[("Rpc-Frame", "ack")], b""));
        let open = [("Rpc-Frame", "open")];
        assert!(bench.send("rpc.Orders.web.Watch", Some("_INBOX.a.1"), &open, b""));
        assert!(bench.send("_INBOX.web.str.s9", None, &data("2"), &item));
        let call = bench.only();
        assert_eq!((call.frames, call.outcome), (4, Outcome::Running));
        let frames = bench.frames();
        assert!(
            frames
                .iter()
                .all(|f| f.after_ms >= 0.0 && f.expected.is_none())
        );
        // A reply does not wait for ever.
        assert!(!bench.send("_INBOX.a.2", None, &[], b""));
        bench.now += 3000.0;
        bench.send("rpc.Orders.web.Get", Some("_INBOX.a.2"), &[], b"");
        assert_eq!(bench.calls.list("", 1)[0].frames, 1);
    }

    #[test]
    fn a_frame_of_a_call_not_seen_yet_is_not_given_to_another() {
        let mut bench = Bench::new();
        let open = [("Rpc-Frame", "open"), ("Rpc-Id", "one")];
        bench.send("rpc.Orders.web.Watch", Some("_INBOX.a.1"), &open, b"");
        // Ahead of the call it names, while another stream is open.
        assert!(!bench.send("_INBOX.web.str.s2", None, &[("Rpc-Id", "two")], b""));
        let open = [("Rpc-Frame", "open"), ("Rpc-Id", "two")];
        bench.send("rpc.Orders.web.Watch", Some("_INBOX.a.2"), &open, b"");
        let calls = bench.calls.list("", 10);
        assert_eq!((calls[0].frames, calls[1].frames), (2, 1));
        assert!(
            bench.send("_INBOX.web.str.s2", None, &[], b""),
            "the stream is known"
        );
    }
}
