//! One watcher for each cluster that somebody looks at. It samples the servers,
//! lists JetStream from time to time, keeps the problems and gathers events. It
//! ends when nobody asked for ten minutes.

use super::problems::{self, Backlogs, Input, Ledger, Slow};
use super::rates::{History, Meter};
use super::scope::Scope;
use super::sources::{Answers, Ask, Endpoint, ask};
use super::{events, js, parse};
use crate::hub::Nats;
use crate::{Backend, Inner, Result, now};
use async_nats::Client;
use futures_util::{StreamExt, stream};
use relay_api::Code;
use relay_api::clusters::Link;
use relay_api::monitor::{Event, Problem, Sample, Server, Severity, Subject, Trouble};
use relay_api::{ApiError, ClusterId};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};

const TICK: Duration = Duration::from_secs(2);
/// Listing all consumers is expensive.
const LISTING: Duration = Duration::from_secs(15);
const IDLE: Duration = Duration::from_secs(600);
/// A server that did not answer for this long is no longer expected.
const FORGET: Duration = Duration::from_secs(3600);
const EVENTS: usize = 1000;

/// The watchers that run.
#[derive(Default)]
pub(crate) struct Monitors(Mutex<HashMap<ClusterId, Arc<Watch>>>);

struct Known {
    id: String,
    seen: Instant,
}

/// An event, and whose connection it is about, which the contract does not say.
#[derive(Debug, Clone)]
pub(crate) struct Kept {
    pub account: Option<String>,
    pub event: Event,
}

impl Kept {
    /// What `scope` lets through: all that is about no connection, and its own.
    pub fn seen_by(&self, scope: &Scope) -> bool {
        self.account.as_ref().is_none_or(|a| scope.sees(a))
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub servers: Vec<Server>,
    /// Servers that did not answer, by name or address, with the reason.
    pub missing: Vec<(String, String)>,
    /// Why there are no server figures at all.
    pub note: Option<String>,
    /// By name, those that answered or that the metadata group names.
    known: BTreeMap<String, Known>,
    meter: Meter,
    pub history: History,
    slow: Slow,
    pub listing: Option<Arc<js::Listing>>,
    listed: Option<Instant>,
    listing_runs: bool,
    backlogs: Backlogs,
    pub ledger: Ledger,
    ring: VecDeque<Kept>,
    next_event: u64,
    lost: bool,
}

impl State {
    /// The names of the servers, by id.
    pub fn names(&self) -> HashMap<String, String> {
        let known = self.known.iter();
        known
            .map(|(name, k)| (k.id.clone(), name.clone()))
            .collect()
    }

    /// How many servers are expected to answer.
    pub fn expected(&self) -> usize {
        self.known.len()
    }

    pub fn problems(&self) -> Vec<Problem> {
        self.ledger.problems().to_vec()
    }

    /// Newest first, older than `before`, those `scope` lets through.
    pub fn events(&self, before: Option<u64>, limit: usize, scope: &Scope) -> Vec<Event> {
        let all = self.ring.iter().rev().filter(|k| k.seen_by(scope));
        let older = all.filter(|k| before.is_none_or(|b| k.event.id < b));
        older.take(limit).map(|k| k.event.clone()).collect()
    }

    /// Forgets what was known of the connection before its settings changed. The
    /// events too: they may be of what is now another account.
    fn restart(&mut self) {
        *self = State {
            next_event: self.next_event,
            ..State::default()
        };
    }
}

pub(crate) struct Watch {
    state: Mutex<State>,
    /// Counts the rounds that are done.
    rounds: watch::Sender<u64>,
    pub rates: broadcast::Sender<Sample>,
    pub events: broadcast::Sender<Kept>,
    asked: Mutex<Instant>,
}

impl Watch {
    fn new() -> Self {
        Self {
            state: Mutex::default(),
            rounds: watch::Sender::new(0),
            rates: broadcast::Sender::new(64),
            events: broadcast::Sender::new(1024),
            asked: Mutex::new(Instant::now()),
        }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Waits for the first round, so that there is something to answer with.
    async fn ready(&self) {
        let mut rounds = self.rounds.subscribe();
        let _ = timeout(Duration::from_secs(12), rounds.wait_for(|n| *n > 0)).await;
    }

    pub fn push(
        &self,
        severity: Severity,
        about: Subject,
        kind: &str,
        summary: String,
        json: Option<String>,
        account: Option<String>,
    ) {
        let kept = {
            let mut state = self.state();
            state.next_event += 1;
            let event = Event {
                id: state.next_event,
                at: now(),
                severity,
                about,
                kind: kind.to_owned(),
                summary,
                json,
            };
            if state.ring.len() == EVENTS {
                state.ring.pop_front();
            }
            let kept = Kept { account, event };
            state.ring.push_back(kept.clone());
            kept
        };
        let _ = self.events.send(kept);
    }
}

/// The watcher of a cluster, started if there is none, after its first round.
pub(crate) async fn watch(backend: &Backend, id: ClusterId) -> Result<Arc<Watch>> {
    // A cluster that cannot be reached is told as such, watched or not.
    let connected = backend.nats(id).await;
    let existing = backend.monitors.0.lock().unwrap().get(&id).cloned();
    let watch = match (existing, connected) {
        (Some(watch), _) => watch,
        (None, Err(error)) => return Err(error),
        (None, Ok(_)) => {
            let mut all = backend.monitors.0.lock().unwrap();
            all.entry(id)
                .or_insert_with(|| {
                    let watch = Arc::new(Watch::new());
                    let work = run(Arc::downgrade(&backend.0), id, watch.clone());
                    tokio::spawn(work);
                    watch
                })
                .clone()
        }
    };
    *watch.asked.lock().unwrap() = Instant::now();
    watch.ready().await;
    Ok(watch)
}

async fn run(backend: Weak<Inner>, id: ClusterId, watch: Arc<Watch>) {
    let mut ticks = interval(TICK);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut current: Option<Arc<Nats>> = None;
    // Dropped, and with it the subscriptions, when this ends.
    let mut listeners = JoinSet::new();
    loop {
        ticks.tick().await;
        let Some(inner) = backend.upgrade() else {
            return;
        };
        let backend = Backend(inner);
        if watch.rates.receiver_count() + watch.events.receiver_count() > 0 {
            *watch.asked.lock().unwrap() = Instant::now();
        }
        {
            let mut all = backend.monitors.0.lock().unwrap();
            if watch.asked.lock().unwrap().elapsed() > IDLE {
                all.remove(&id);
                return;
            }
        }
        match backend.nats(id).await {
            Ok(nats) => {
                if !current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &nats)) {
                    if current.is_some() {
                        watch.state().restart();
                    }
                    listeners.abort_all();
                    listeners.spawn(listen(nats.clone(), Arc::downgrade(&watch)));
                    current = Some(nats.clone());
                }
                round(&watch, &nats).await;
            }
            // The cluster was forgotten.
            Err(ApiError::NotFound(_)) => {
                backend.monitors.0.lock().unwrap().remove(&id);
                return;
            }
            Err(error) => {
                listeners.abort_all();
                current = None;
                unreachable(&watch, error.to_string());
            }
        }
        watch.rounds.send_modify(|n| *n += 1);
    }
}

fn connection(watch: &Watch, lost: bool) {
    if std::mem::replace(&mut watch.state().lost, lost) == lost {
        return;
    }
    let (severity, kind, summary) = if lost {
        (
            Severity::Danger,
            "relay.connection.lost",
            "Relay lost its connection to the cluster.",
        )
    } else {
        (
            Severity::Info,
            "relay.connection.restored",
            "Relay is connected to the cluster again.",
        )
    };
    watch.push(
        severity,
        Subject::Cluster,
        kind,
        summary.to_owned(),
        None,
        None,
    );
}

/// There is no connection at all.
fn unreachable(watch: &Watch, error: String) {
    connection(watch, true);
    let found = vec![(
        Severity::Danger,
        Subject::Cluster,
        Trouble::ServerUnreachable {
            error: error.clone(),
        },
    )];
    let mut state = watch.state();
    state.servers.clear();
    state.listing = None;
    state.note = Some(error.clone());
    state.missing = vec![(String::new(), error)];
    let changes = state.ledger.update(now(), found);
    drop(state);
    tell(watch, changes);
}

/// The servers of one round, with their JetStream figures.
fn servers(varz: &Answers, jsz: Option<&Answers>) -> (Vec<Server>, Vec<String>) {
    let stores: HashMap<String, parse::Jsz> = jsz
        .into_iter()
        .flat_map(|answers| &answers.values)
        .map(|(id, _, value)| {
            let mut read = parse::jsz(value);
            if read.server_id.is_empty() {
                read.server_id = id.clone();
            }
            (read.server_id.clone(), read)
        })
        .collect();
    let mut peers = Vec::new();
    let mut servers: Vec<Server> = varz
        .values
        .iter()
        .map(|(id, name, value)| {
            let mut server = parse::server(value);
            if server.id.is_empty() {
                server.id = id.clone();
            }
            if server.name.is_empty() {
                server.name = name.clone();
            }
            if server.name.is_empty() {
                server.name = server.id.clone();
            }
            if let Some(jsz) = stores.get(&server.id) {
                if let (Some(own), Some(more)) = (&mut server.jetstream, &jsz.storage) {
                    own.streams = more.streams;
                    own.consumers = more.consumers;
                }
                server.meta_leader = !jsz.meta_leader.is_empty() && jsz.meta_leader == server.name;
                peers.extend(jsz.meta_peers.iter().cloned());
            }
            server
        })
        .collect();
    servers.sort_by(|a, b| a.name.cmp(&b.name));
    (servers, peers)
}

/// Id, name and reason of a server that did not answer.
type Gone = (String, String, String);

/// Who is expected and did not answer. `errors` are what the sources said, which
/// for an address cannot be matched with a name, so they are only added where
/// they are more than the servers that are known to be missing.
fn absent(
    state: &mut State,
    servers: &[Server],
    peers: &[String],
    errors: &[(String, String)],
) -> (Vec<(String, String)>, Vec<Gone>) {
    let now = Instant::now();
    for server in servers {
        let known = Known {
            id: server.id.clone(),
            seen: now,
        };
        state.known.insert(server.name.clone(), known);
    }
    for peer in peers {
        state
            .known
            .entry(peer.clone())
            .or_insert_with(|| Known {
                id: String::new(),
                seen: now,
            })
            .seen = now;
    }
    state
        .known
        .retain(|_, known| now.duration_since(known.seen) < FORGET);
    let reason = |name: &str| {
        let own = errors.iter().find(|(who, _)| who == name);
        own.or(errors.first())
            .map_or_else(|| "did not answer".to_owned(), |(_, error)| error.clone())
    };
    let mut unreachable: Vec<Gone> = state
        .known
        .iter()
        .filter(|(name, _)| !servers.iter().any(|s| &s.name == *name))
        .map(|(name, known)| (known.id.clone(), name.clone(), reason(name)))
        .collect();
    let named: Vec<&str> = unreachable.iter().map(|u| u.1.as_str()).collect();
    let others = errors
        .iter()
        .filter(|(who, _)| !named.contains(&who.as_str()));
    let surplus = errors.len().saturating_sub(unreachable.len());
    let extra: Vec<_> = others.take(surplus).cloned().collect();
    unreachable.extend(
        extra
            .into_iter()
            .map(|(who, error)| (String::new(), who, error)),
    );
    let missing = unreachable
        .iter()
        .map(|(_, name, error)| (name.clone(), error.clone()))
        .collect();
    (missing, unreachable)
}

async fn round(watch: &Arc<Watch>, nats: &Arc<Nats>) {
    let lost = matches!(nats.link(), Link::Lost { .. });
    connection(watch, lost);
    let expected = watch.state().expected();
    let options = Ask::default();
    let (varz, jsz) = tokio::join!(
        ask(nats, Endpoint::Varz, &options, None, expected),
        ask(nats, Endpoint::Jsz, &options, None, expected),
    );
    list_if_due(watch, nats).await;

    let at = now();
    let mut guard = watch.state();
    let state = &mut *guard;
    let (found_servers, peers, errors) = match &varz {
        Ok(varz) => {
            let (found, peers) = servers(varz, jsz.as_ref().ok());
            state.note = None;
            (found, peers, varz.missing.clone())
        }
        Err(error) => {
            state.note = Some(error.to_string());
            (Vec::new(), Vec::new(), Vec::new())
        }
    };
    let (mut missing, mut gone) = absent(state, &found_servers, &peers, &errors);
    if lost {
        let error = Code::RelayLost.say();
        gone = vec![(String::new(), String::new(), error)];
    }
    if missing.is_empty()
        && let Some(note) = &state.note
    {
        missing.push((String::new(), note.clone()));
    }
    state.servers = found_servers;
    state.missing = missing;

    let sample = state.meter.read(at, &state.servers);
    if let Some(sample) = sample {
        state.history.push(sample);
    }
    let slow = state.slow.note(at, &state.servers);
    let listing = state.listing.clone();
    let account: Vec<(u64, u64)> = listing.iter().flat_map(|l| l.account.limits).collect();
    let found = problems::find(&Input {
        servers: &state.servers,
        unreachable: &gone,
        slow: &slow,
        streams: listing.as_ref().map_or(&[], |l| &l.streams),
        consumers: listing.as_ref().map_or(&[], |l| &l.consumers),
        account: &account,
        backlogs: Some(&state.backlogs),
    });
    let changes = state.ledger.update(at, found);
    drop(guard);
    tell(watch, changes);
    if let Some(sample) = sample {
        let _ = watch.rates.send(sample);
    }
}

/// Lists JetStream beside the rounds, so that a slow list does not stop the
/// samples. Only the first one is waited for.
async fn list_if_due(watch: &Arc<Watch>, nats: &Arc<Nats>) {
    let first = {
        let mut state = watch.state();
        let due = state.listed.is_none_or(|at| at.elapsed() >= LISTING);
        if !due || state.listing_runs {
            return;
        }
        state.listing_runs = true;
        state.listed.is_none()
    };
    let (watch, nats) = (watch.clone(), nats.clone());
    let work = tokio::spawn(async move {
        let listing = js::listing(&nats).await;
        let mut state = watch.state();
        state.listing_runs = false;
        state.listed = Some(Instant::now());
        match listing {
            Ok(listing) => {
                problems::note_backlogs(&mut state.backlogs, now(), &listing.consumers);
                state.listing = Some(Arc::new(listing));
            }
            // What was seen stays while JetStream does not answer.
            Err(ApiError::Unavailable(_)) => state.listing = None,
            Err(error) => tracing::debug!(%error, "listing JetStream"),
        }
    });
    if first {
        let _ = timeout(Duration::from_secs(8), work).await;
    }
}

/// The problem in a line of English, for the list of events.
fn words(problem: &Problem) -> String {
    let of = match &problem.about {
        Subject::Cluster => "The cluster".to_owned(),
        Subject::Server { name, .. } => format!("Server {name}"),
        Subject::Connection { name, cid, .. } => format!("Connection {name} ({cid})"),
        Subject::Stream { name } => format!("Stream {name}"),
        Subject::Consumer { stream, name } => format!("Consumer {name} of {stream}"),
        Subject::Bucket { name } => format!("Bucket {name}"),
    };
    let what = match &problem.what {
        Trouble::AckLimit { limit } => format!("reached its limit of {limit} unacknowledged"),
        Trouble::BacklogGrowing { pending, .. } => {
            format!("has a growing backlog of {pending} messages")
        }
        Trouble::ReplicaBehind { server, lag } => {
            format!("has a replica on {server} that is {lag} behind")
        }
        Trouble::ReplicaOffline { server } => format!("has a replica on {server} that is offline"),
        Trouble::NoLeader => "has no leader".into(),
        Trouble::StorageAlmostFull { .. } => "has almost no storage left".into(),
        Trouble::SlowConsumer { count } => format!("dropped {count} slow consumers"),
        Trouble::ServerUnreachable { error } => format!("cannot be reached: {error}"),
    };
    format!("{of} {what}")
}

fn tell(watch: &Watch, (began, ended): (Vec<Problem>, Vec<Problem>)) {
    // The problem goes along, so that a screen can say it in its own language.
    let json = |problem: &Problem| serde_json::to_string(problem).ok();
    for problem in began {
        let summary = format!("{}.", words(&problem));
        let (kind, json) = ("relay.problem.began", json(&problem));
        watch.push(problem.severity, problem.about, kind, summary, json, None);
    }
    for problem in ended {
        let summary = format!("No longer: {}.", words(&problem));
        let (kind, json) = ("relay.problem.ended", json(&problem));
        watch.push(Severity::Info, problem.about, kind, summary, json, None);
    }
}

async fn listen(nats: Arc<Nats>, watch: Weak<Watch>) {
    let mut all = Vec::new();
    let mut subjects: Vec<(&Client, &'static str)> = Vec::new();
    for subject in events::ACCOUNT {
        subjects.push((&nats.client, subject));
    }
    if let Some(system) = &nats.system {
        for subject in events::SYSTEM {
            subjects.push((system, subject));
        }
    }
    for (client, subject) in subjects {
        match client.subscribe(subject).await {
            Ok(subscription) => all.push(subscription),
            Err(error) => tracing::warn!(%error, subject, "cannot listen for events"),
        }
    }
    let mut messages = stream::select_all(all);
    while let Some(message) = messages.next().await {
        let Some(watch) = watch.upgrade() else {
            return;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&message.payload) else {
            continue;
        };
        if let Some(told) = events::tell(&message.subject, &value) {
            let json = (message.payload.len() <= events::JSON)
                .then(|| String::from_utf8_lossy(&message.payload).into_owned());
            let (kind, account) = (told.kind, told.account);
            watch.push(
                told.severity,
                told.about,
                &kind,
                told.summary,
                json,
                account,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn server(name: &str) -> Server {
        parse::server(&json!({"server_id": format!("ID{name}"), "server_name": name}))
    }

    #[test]
    fn connection_events_of_other_accounts_are_left_out() {
        let watch = Watch::new();
        for account in [None, Some("APP"), Some("OTHER"), Some("")] {
            let text = account.map_or("cluster", |a| a).to_owned();
            let account = account.map(str::to_owned);
            watch.push(Severity::Info, Subject::Cluster, "x", text, None, account);
        }
        let told = |scope: &Scope, limit| {
            let events = watch.state().events(None, limit, scope);
            events.into_iter().map(|e| e.summary).collect::<Vec<_>>()
        };
        let own = Scope::Only("APP".into());
        assert_eq!(told(&own, 10), ["APP", "cluster"]);
        // The limit counts what is seen, not what is kept.
        assert_eq!(told(&own, 2).len(), 2);
        assert_eq!(told(&Scope::All, 10).len(), 4);
        watch.state().restart();
        assert!(told(&Scope::All, 10).is_empty());
    }

    #[test]
    fn who_did_not_answer() {
        let mut state = State::default();
        let all = [server("n1"), server("n2")];
        let (missing, _) = absent(&mut state, &all, &["n3".into()], &[]);
        assert_eq!(missing, [("n3".to_owned(), "did not answer".to_owned())]);
        // An address that fails is the same server, not one more.
        let errors = [("http://n2:8222".to_owned(), "cannot connect".to_owned())];
        let (missing, gone) = absent(&mut state, &all[..1], &[], &errors);
        assert_eq!(missing.len(), 2, "{missing:?}");
        assert_eq!(gone[0].2, "cannot connect");
        // An address of a server never seen is told by itself.
        let mut fresh = State::default();
        let (missing, _) = absent(&mut fresh, &all[..1], &[], &errors);
        assert_eq!(missing[0].0, "http://n2:8222");
    }

    #[test]
    fn servers_take_their_storage_and_the_leader() {
        let varz = Answers {
            values: vec![(
                "A".into(),
                "n1".into(),
                json!({"server_id": "A", "jetstream": {"config": {}, "stats": {}}}),
            )],
            missing: Vec::new(),
        };
        let jsz = Answers {
            values: vec![(
                "A".into(),
                "n1".into(),
                json!({"config": {}, "streams": 3, "consumers": 4,
                       "meta_cluster": {"leader": "n1", "replicas": [{"name": "n2"}]}}),
            )],
            missing: Vec::new(),
        };
        let (servers, peers) = servers(&varz, Some(&jsz));
        assert_eq!(servers[0].name, "n1");
        assert!(servers[0].meta_leader);
        assert_eq!(servers[0].jetstream.as_ref().unwrap().streams, 3);
        assert_eq!(peers, ["n2"]);
    }
}
