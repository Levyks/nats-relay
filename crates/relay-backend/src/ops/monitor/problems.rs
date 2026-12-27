//! What needs attention, found in what was read. No guesses: each rule is a fact
//! about numbers that are there.

use relay_api::Time;
use relay_api::monitor::{Problem, Server, Severity, Subject, Trouble};
use std::collections::{HashMap, VecDeque};

/// A backlog counts as growing once it was looked at this often over this long,
/// grew every time and is at least this large.
const BACKLOG_SAMPLES: usize = 5;
const BACKLOG_SPAN: i64 = 60_000;
const BACKLOG_AT_LEAST: u64 = 100;
/// The window in which new slow consumers count.
const SLOW_WINDOW: i64 = 300_000;
/// Above this share storage is almost full, and above the second nearly gone.
const STORAGE: (f64, f64) = (0.85, 0.95);

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Replica {
    pub server: String,
    pub current: bool,
    pub offline: bool,
    pub lag: u64,
}

/// The raft group of a stream or a consumer.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Group {
    pub leader: String,
    pub replicas: Vec<Replica>,
    /// Whether NATS says anything about a group at all.
    pub clustered: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct StreamFact {
    pub name: String,
    pub subjects: Vec<String>,
    pub messages: u64,
    pub consumers: u64,
    pub group: Group,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ConsumerFact {
    pub stream: String,
    pub name: String,
    pub filters: Vec<String>,
    pub ack_pending: i64,
    pub max_ack_pending: i64,
    pub pending: u64,
    pub group: Group,
}

/// The pending messages of each consumer over time.
pub(crate) type Backlogs = HashMap<(String, String), VecDeque<(Time, u64)>>;

pub(crate) fn note_backlogs(backlogs: &mut Backlogs, at: Time, consumers: &[ConsumerFact]) {
    let mut next = Backlogs::new();
    for c in consumers {
        let key = (c.stream.clone(), c.name.clone());
        let mut history = backlogs.remove(&key).unwrap_or_default();
        history.push_back((at, c.pending));
        // Keeps a little more than the span, so that it can be met.
        while history.len() > BACKLOG_SAMPLES
            && history
                .get(1)
                .is_some_and(|(t, _)| at.0 - t.0 >= BACKLOG_SPAN)
        {
            history.pop_front();
        }
        next.insert(key, history);
    }
    *backlogs = next;
}

/// The messages a second by which a backlog grew, if it grew the whole time.
fn growth(history: &VecDeque<(Time, u64)>) -> Option<f64> {
    let (first, last) = (history.front()?, history.back()?);
    let span = last.0.0 - first.0.0;
    let grew = history
        .iter()
        .zip(history.iter().skip(1))
        .all(|(a, b)| b.1 > a.1);
    (history.len() >= BACKLOG_SAMPLES && span >= BACKLOG_SPAN && grew && last.1 >= BACKLOG_AT_LEAST)
        .then(|| (last.1 - first.1) as f64 * 1000.0 / span as f64)
}

/// How many slow consumers each server counted, over the window.
#[derive(Debug, Default)]
pub(crate) struct Slow(HashMap<String, VecDeque<(Time, u64)>>);

impl Slow {
    /// New slow consumers in the window, for each server that has some.
    pub fn note(&mut self, at: Time, servers: &[Server]) -> Vec<(String, String, u64)> {
        let mut rose = Vec::new();
        for server in servers {
            let history = self.0.entry(server.id.clone()).or_default();
            if history.back().is_some_and(|b| server.slow_consumers < b.1) {
                history.clear();
            }
            history.push_back((at, server.slow_consumers));
            while history.front().is_some_and(|f| at.0 - f.0.0 > SLOW_WINDOW) {
                history.pop_front();
            }
            // The first value of all is what happened before Relay looked.
            let first = history.front().map_or(server.slow_consumers, |f| f.1);
            if server.slow_consumers > first {
                let count = server.slow_consumers - first;
                rose.push((server.id.clone(), server.name.clone(), count));
            }
        }
        rose
    }
}

#[derive(Debug, Default)]
pub(crate) struct Input<'a> {
    pub servers: &'a [Server],
    /// Id, name and error of servers that did not answer.
    pub unreachable: &'a [(String, String, String)],
    pub slow: &'a [(String, String, u64)],
    pub streams: &'a [StreamFact],
    pub consumers: &'a [ConsumerFact],
    /// Storage and memory of the account, each used and limit.
    pub account: &'a [(u64, u64)],
    pub backlogs: Option<&'a Backlogs>,
}

pub(crate) type Found = (Severity, Subject, Trouble);

fn storage(found: &mut Vec<Found>, about: Subject, used: u64, limit: u64) {
    if limit == 0 {
        return;
    }
    let share = used as f64 / limit as f64;
    if share > STORAGE.0 {
        let severity = if share > STORAGE.1 {
            Severity::Danger
        } else {
            Severity::Warning
        };
        found.push((severity, about, Trouble::StorageAlmostFull { used, limit }));
    }
}

fn group(found: &mut Vec<Found>, about: Subject, group: &Group) {
    if !group.clustered {
        return;
    }
    if group.leader.is_empty() {
        found.push((Severity::Danger, about.clone(), Trouble::NoLeader));
    }
    for replica in &group.replicas {
        let server = replica.server.clone();
        if replica.offline {
            let what = Trouble::ReplicaOffline { server };
            found.push((Severity::Danger, about.clone(), what));
        } else if !replica.current && replica.lag > 0 {
            let lag = replica.lag;
            let what = Trouble::ReplicaBehind { server, lag };
            found.push((Severity::Warning, about.clone(), what));
        }
    }
}

pub(crate) fn find(input: &Input) -> Vec<Found> {
    let mut found = Vec::new();
    for (id, name, error) in input.unreachable {
        let about = if id.is_empty() && name.is_empty() {
            Subject::Cluster
        } else {
            Subject::Server {
                id: id.clone(),
                name: name.clone(),
            }
        };
        let what = Trouble::ServerUnreachable {
            error: error.clone(),
        };
        found.push((Severity::Danger, about, what));
    }
    for server in input.servers {
        let about = Subject::Server {
            id: server.id.clone(),
            name: server.name.clone(),
        };
        if let Some(js) = &server.jetstream {
            // One line for each server, about whichever is fuller.
            let share = |used: u64, limit: u64| used as f64 / limit.max(1) as f64;
            if share(js.memory, js.max_memory) > share(js.store, js.max_store) {
                storage(&mut found, about, js.memory, js.max_memory);
            } else {
                storage(&mut found, about, js.store, js.max_store);
            }
        }
    }
    for (used, limit) in input.account {
        storage(&mut found, Subject::Cluster, *used, *limit);
    }
    for (id, name, count) in input.slow {
        let about = Subject::Server {
            id: id.clone(),
            name: name.clone(),
        };
        let what = Trouble::SlowConsumer { count: *count };
        found.push((Severity::Warning, about, what));
    }
    for stream in input.streams {
        let about = Subject::Stream {
            name: stream.name.clone(),
        };
        group(&mut found, about, &stream.group);
    }
    for c in input.consumers {
        let about = Subject::Consumer {
            stream: c.stream.clone(),
            name: c.name.clone(),
        };
        if c.max_ack_pending > 0 && c.ack_pending >= c.max_ack_pending {
            let limit = c.max_ack_pending;
            found.push((Severity::Danger, about.clone(), Trouble::AckLimit { limit }));
        }
        let key = (c.stream.clone(), c.name.clone());
        if let Some(per_second) = input.backlogs.and_then(|b| b.get(&key)).and_then(growth) {
            let what = Trouble::BacklogGrowing {
                pending: c.pending,
                per_second,
            };
            found.push((Severity::Warning, about.clone(), what));
        }
        group(&mut found, about, &c.group);
    }
    found
}

/// What makes two findings the same problem: its subject, its kind and the replica.
fn same(a: &Trouble, b: &Trouble) -> bool {
    use Trouble::*;
    match (a, b) {
        (ReplicaBehind { server: x, .. }, ReplicaBehind { server: y, .. })
        | (ReplicaOffline { server: x }, ReplicaOffline { server: y }) => x == y,
        _ => std::mem::discriminant(a) == std::mem::discriminant(b),
    }
}

/// The problems that are there, each with the time it was first seen.
#[derive(Debug, Default)]
pub(crate) struct Ledger(Vec<Problem>);

impl Ledger {
    /// Takes the newest findings and says which problems began and which ended.
    pub fn update(&mut self, now: Time, found: Vec<Found>) -> (Vec<Problem>, Vec<Problem>) {
        let mut began = Vec::new();
        let mut next: Vec<Problem> = Vec::with_capacity(found.len());
        for (severity, about, what) in found {
            let known = self
                .0
                .iter()
                .position(|p| p.about == about && same(&p.what, &what));
            let since = known.map(|i| self.0.swap_remove(i).since);
            let problem = Problem {
                severity,
                about,
                what,
                since: since.unwrap_or(now),
            };
            if since.is_none() {
                began.push(problem.clone());
            }
            next.push(problem);
        }
        // Worst first, then the oldest.
        next.sort_by(|a, b| b.severity.cmp(&a.severity).then(a.since.cmp(&b.since)));
        (began, std::mem::replace(&mut self.0, next))
    }

    pub fn problems(&self) -> &[Problem] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::monitor::parse;
    use serde_json::json;

    fn consumer(ack: i64, pending: u64) -> ConsumerFact {
        ConsumerFact {
            stream: "ORDERS".into(),
            name: "billing".into(),
            ack_pending: ack,
            max_ack_pending: 1000,
            pending,
            ..Default::default()
        }
    }

    fn kinds(found: &[Found]) -> Vec<&Trouble> {
        found.iter().map(|f| &f.2).collect()
    }

    #[test]
    fn the_ack_limit_is_reached_not_near() {
        let consumers = [consumer(999, 0)];
        let input = Input {
            consumers: &consumers,
            ..Default::default()
        };
        assert!(find(&input).is_empty());
        let consumers = [consumer(1000, 0)];
        let input = Input {
            consumers: &consumers,
            ..Default::default()
        };
        assert_eq!(kinds(&find(&input)), [&Trouble::AckLimit { limit: 1000 }]);
    }

    #[test]
    fn a_backlog_has_to_grow_the_whole_time() {
        let grow = |values: &[u64]| {
            let mut backlogs = Backlogs::new();
            for (i, v) in values.iter().enumerate() {
                note_backlogs(&mut backlogs, Time(i as i64 * 15_000), &[consumer(0, *v)]);
            }
            let consumers = [consumer(0, *values.last().unwrap())];
            let input = Input {
                consumers: &consumers,
                backlogs: Some(&backlogs),
                ..Default::default()
            };
            find(&input)
        };
        let found = grow(&[100, 200, 300, 400, 700]);
        assert_eq!(
            kinds(&found),
            [&Trouble::BacklogGrowing {
                pending: 700,
                per_second: 10.0
            }]
        );
        assert!(
            grow(&[100, 200, 150, 400, 700]).is_empty(),
            "it shrank once"
        );
        assert!(grow(&[100, 200, 300, 400]).is_empty(), "too short");
        assert!(grow(&[1, 2, 3, 4, 5]).is_empty(), "too small");
        assert_eq!(
            grow(&[900, 100, 200, 300, 400, 500, 600]).len(),
            1,
            "a new window"
        );
    }

    #[test]
    fn replicas_and_leaders() {
        let replica = |server: &str, current, offline, lag| Replica {
            server: server.into(),
            current,
            offline,
            lag,
        };
        let streams = [StreamFact {
            name: "ORDERS".into(),
            group: Group {
                leader: String::new(),
                clustered: true,
                replicas: vec![
                    replica("n2", false, false, 12),
                    replica("n3", false, true, 90),
                    replica("n4", true, false, 0),
                ],
            },
            ..Default::default()
        }];
        let input = Input {
            streams: &streams,
            ..Default::default()
        };
        assert_eq!(
            kinds(&find(&input)),
            [
                &Trouble::NoLeader,
                &Trouble::ReplicaBehind {
                    server: "n2".into(),
                    lag: 12
                },
                &Trouble::ReplicaOffline {
                    server: "n3".into()
                },
            ]
        );
    }

    #[test]
    fn storage_slow_consumers_and_unreachable_servers() {
        let server = |store: u64, slow: u64| {
            parse::server(
                &json!({"server_id": "A", "server_name": "n1", "slow_consumers": slow,
                "jetstream": {"config": {"max_storage": 100, "max_memory": 100},
                              "stats": {"storage": store}}}),
            )
        };
        let mut slow = Slow::default();
        assert!(slow.note(Time(0), &[server(0, 5)]).is_empty(), "old ones");
        let rose = slow.note(Time(2000), &[server(0, 7)]);
        assert_eq!(rose[0].2, 2);
        assert!(
            slow.note(Time(400_000), &[server(0, 7)]).is_empty(),
            "long ago"
        );

        let servers = [server(86, 7)];
        let unreachable = [("B".to_owned(), "n2".to_owned(), "no answer".to_owned())];
        let input = Input {
            servers: &servers,
            unreachable: &unreachable,
            slow: &rose,
            account: &[(10, 0), (96, 100)],
            ..Default::default()
        };
        let found = find(&input);
        assert_eq!(found.len(), 4);
        assert_eq!(found[1].0, Severity::Warning);
        assert_eq!(found[2].0, Severity::Danger);
        let servers = [server(85, 0)];
        let input = Input {
            servers: &servers,
            ..Default::default()
        };
        assert!(find(&input).is_empty(), "85% is not above 85%");
    }

    #[test]
    fn since_lasts_as_long_as_the_problem() {
        let found = |lag| {
            let what = Trouble::ReplicaBehind {
                server: "n2".into(),
                lag,
            };
            vec![(Severity::Warning, Subject::Cluster, what)]
        };
        let mut ledger = Ledger::default();
        let (began, ended) = ledger.update(Time(10), found(5));
        assert_eq!((began.len(), ended.len()), (1, 0));
        let (began, ended) = ledger.update(Time(20), found(9));
        assert_eq!((began.len(), ended.len()), (0, 0));
        assert_eq!(ledger.problems()[0].since, Time(10));
        let (_, ended) = ledger.update(Time(30), Vec::new());
        assert_eq!(ended.len(), 1);
        let (began, _) = ledger.update(Time(40), found(1));
        assert_eq!(began[0].since, Time(40));
    }
}
