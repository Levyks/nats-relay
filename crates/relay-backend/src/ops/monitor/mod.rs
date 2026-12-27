//! The state of a cluster: servers, connections, problems, events and subjects.

mod connections;
mod events;
mod js;
mod parse;
mod problems;
mod rates;
mod reach;
mod scope;
mod sources;
mod watcher;

pub(crate) use watcher::Monitors;

use crate::{Backend, Result, Tap, now};
use relay_api::monitor::*;
use relay_api::{ApiError, Caller, ClusterId, Handle, LiveEvent};
use sources::{Ask, Endpoint, ask};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;

/// The most events of one page.
const EVENT_PAGE: u32 = 500;
/// How long a listener goes on before its rights are read again.
const RECHECK: Duration = Duration::from_secs(2);

fn partial<T>(value: T, missing: Vec<(String, String)>) -> Partial<T> {
    Partial {
        value,
        missing,
        at: now(),
    }
}

impl Handle<OverviewGet> for Backend {
    async fn handle(&self, _: &Caller, op: OverviewGet) -> Result<Partial<Overview>> {
        let watch = watcher::watch(self, op.cluster).await?;
        let state = watch.state();
        let servers = state.servers.clone();
        let listing = state.listing.as_deref();
        let overview = Overview {
            connections: servers.iter().map(|s| s.connections).sum(),
            subscriptions: servers.iter().map(|s| s.subscriptions).sum(),
            streams: listing.map(|l| l.account.streams),
            consumers: listing.map(|l| l.account.consumers),
            messages: listing
                .filter(|l| l.all_streams)
                .map(|l| l.streams.iter().map(|s| s.messages).sum()),
            problems: state.problems(),
            servers,
        };
        Ok(partial(overview, state.missing.clone()))
    }
}

impl Handle<RateHistory> for Backend {
    async fn handle(&self, _: &Caller, op: RateHistory) -> Result<Vec<Sample>> {
        let watch = watcher::watch(self, op.cluster).await?;
        let state = watch.state();
        let samples = state.history.read(now(), op.minutes, op.points);
        match &state.note {
            Some(note) if samples.is_empty() => Err(ApiError::Unavailable(note.clone())),
            _ => Ok(samples),
        }
    }
}

impl Handle<ServerList> for Backend {
    async fn handle(&self, _: &Caller, op: ServerList) -> Result<Partial<Vec<Server>>> {
        let watch = watcher::watch(self, op.cluster).await?;
        let state = watch.state();
        match &state.note {
            Some(note) if state.servers.is_empty() => Err(ApiError::Unavailable(note.clone())),
            _ => Ok(partial(state.servers.clone(), state.missing.clone())),
        }
    }
}

impl Handle<ServerRaw> for Backend {
    async fn handle(&self, _: &Caller, op: ServerRaw) -> Result<String> {
        sources::check_id(&op.id)?;
        let nats = self.nats(op.cluster).await?;
        let options = Ask::default();
        let answers = ask(&nats, Endpoint::Varz, &options, Some(&op.id), 1).await?;
        let (.., mut raw) = answers
            .values
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::NotFound("This server did not answer.".into()))?;
        parse::scrub(&mut raw);
        serde_json::to_string_pretty(&raw).map_err(|e| ApiError::Internal(e.to_string()))
    }
}

impl Handle<ConnectionList> for Backend {
    async fn handle(&self, who: &Caller, op: ConnectionList) -> Result<Partial<ConnectionPage>> {
        let watch = watcher::watch(self, op.cluster).await?;
        let nats = self.nats(op.cluster).await?;
        let scope = scope::of(self, who, op.cluster, &nats).await?;
        let (names, mut missing) = {
            let state = watch.state();
            (state.names(), state.missing.clone())
        };
        let query = connections::Query {
            search: &op.search,
            server: op.server.as_deref(),
            account: scope.only(),
            closed: op.closed,
            order: op.order,
            offset: op.offset,
            limit: op.limit,
        };
        let (page, more) = connections::page(&nats, &names, query).await?;
        // The note of the watcher is about the same sources as this answer.
        missing.retain(|(who, _)| !who.is_empty());
        for entry in more {
            if !missing.iter().any(|m| m.0 == entry.0) {
                missing.push(entry);
            }
        }
        Ok(partial(page, missing))
    }
}

impl Handle<ConnectionGet> for Backend {
    async fn handle(&self, who: &Caller, op: ConnectionGet) -> Result<Connection> {
        sources::check_id(&op.server)?;
        let watch = watcher::watch(self, op.cluster).await?;
        let nats = self.nats(op.cluster).await?;
        let scope = scope::of(self, who, op.cluster, &nats).await?;
        let names = watch.state().names();
        let options = Ask {
            auth: true,
            subjects: true,
            detail: true,
            any_state: true,
            cid: Some(op.cid),
            limit: 1,
            ..Ask::default()
        };
        let answers = ask(&nats, Endpoint::Connz, &options, Some(&op.server), 1).await?;
        let found = answers.values.iter().find_map(|(id, name, value)| {
            let row = parse::list(value, "connections").first()?;
            let name = names.get(id).unwrap_or(name);
            Some(parse::connection(row, (id, name)))
        });
        found
            // One of another account is answered as one that is not there.
            .filter(|c| c.cid == op.cid && scope.sees(&c.account))
            .ok_or_else(|| ApiError::NotFound("This connection is not there any more.".into()))
    }
}

impl Handle<ReachOf> for Backend {
    async fn handle(&self, who: &Caller, op: ReachOf) -> Result<Reach> {
        let watch = watcher::watch(self, op.cluster).await?;
        let nats = self.nats(op.cluster).await?;
        let (names, expected) = {
            let state = watch.state();
            (state.names(), state.expected())
        };
        let manages = scope::manages(self, who, op.cluster).await?;
        reach::reach(&nats, &op.subject, &names, expected, manages).await
    }
}

impl Handle<SubjectTree> for Backend {
    async fn handle(&self, who: &Caller, op: SubjectTree) -> Result<Vec<SubjectNode>> {
        let watch = watcher::watch(self, op.cluster).await?;
        let nats = self.nats(op.cluster).await?;
        let (names, listing) = {
            let state = watch.state();
            (state.names(), state.listing.clone())
        };
        let manages = scope::manages(self, who, op.cluster).await?;
        let under = op.under.as_deref();
        reach::tree(&nats, under, &names, listing.as_deref(), manages).await
    }
}

impl Handle<EventPage> for Backend {
    async fn handle(&self, who: &Caller, op: EventPage) -> Result<Vec<Event>> {
        let watch = watcher::watch(self, op.cluster).await?;
        let nats = self.nats(op.cluster).await?;
        let scope = scope::of(self, who, op.cluster, &nats).await?;
        let limit = op.limit.min(EVENT_PAGE) as usize;
        Ok(watch.state().events(op.before, limit, &scope))
    }
}

impl Handle<ScopeGet> for Backend {
    async fn handle(&self, who: &Caller, op: ScopeGet) -> Result<Option<String>> {
        let nats = self.nats(op.cluster).await?;
        let scope = scope::of(self, who, op.cluster, &nats).await?;
        Ok(scope.only().map(str::to_owned))
    }
}

pub(crate) async fn listen_rates(backend: &Backend, cluster: ClusterId, tap: Tap) -> Result<()> {
    let watch = watcher::watch(backend, cluster).await?;
    if let Some(note) = watch.state().note.clone() {
        return Err(ApiError::Unavailable(note));
    }
    let mut rates = watch.rates.subscribe();
    // Only the watcher keeps it, so that its end is noticed.
    drop(watch);
    tap.send(LiveEvent::Started);
    loop {
        let event = match rates.recv().await {
            Ok(sample) => LiveEvent::Rates(sample),
            Err(RecvError::Lagged(count)) => LiveEvent::Dropped { count },
            // The cluster was forgotten.
            Err(RecvError::Closed) => return Ok(()),
        };
        if !tap.send(event) {
            return Ok(());
        }
    }
}

pub(crate) async fn listen_events(
    backend: &Backend,
    who: &Caller,
    cluster: ClusterId,
    tap: Tap,
) -> Result<()> {
    let watch = watcher::watch(backend, cluster).await?;
    let nats = backend.nats(cluster).await?;
    let mut scope = scope::of(backend, who, cluster, &nats).await?;
    drop(nats);
    let mut checked = Instant::now();
    let mut events = watch.events.subscribe();
    drop(watch);
    tap.send(LiveEvent::Started);
    loop {
        let event = events.recv().await;
        // Rights can change while somebody listens.
        if checked.elapsed() >= RECHECK {
            let nats = backend.nats(cluster).await?;
            scope = scope::of(backend, who, cluster, &nats).await?;
            checked = Instant::now();
        }
        let event = match event {
            Ok(kept) if kept.seen_by(&scope) => LiveEvent::Event(kept.event),
            Ok(_) => continue,
            Err(RecvError::Lagged(count)) => LiveEvent::Dropped { count },
            // The cluster was forgotten.
            Err(RecvError::Closed) => return Ok(()),
        };
        if !tap.send(event) {
            return Ok(());
        }
    }
}
