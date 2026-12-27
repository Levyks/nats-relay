//! What JetStream tells any client of the account, asked page by page with limits.

use super::parse::{flag, list, number, signed, text};
use super::problems::{ConsumerFact, Group, Replica, StreamFact};
use crate::Result;
use crate::hub::Nats;
use futures_util::{StreamExt, stream};
use relay_api::ApiError;
use relay_api::Code;
use serde_json::{Value, json};

const STREAMS: usize = 2_000;
const CONSUMERS: usize = 10_000;
/// Half a minute, in the nanoseconds that NATS counts in.
const SILENT: u64 = 30_000_000_000;

#[derive(Debug, Default)]
pub(crate) struct Account {
    pub streams: u32,
    pub consumers: u32,
    /// Storage and memory, each used and limit; a limit of zero is none.
    pub limits: [(u64, u64); 2],
}

#[derive(Debug, Default)]
pub(crate) struct Listing {
    pub account: Account,
    pub streams: Vec<StreamFact>,
    pub consumers: Vec<ConsumerFact>,
    /// Whether all streams, and all consumers, are in the two lists.
    pub all_streams: bool,
    pub all_consumers: bool,
}

async fn request(nats: &Nats, what: &str, body: Value) -> Result<Value> {
    let prefix = match &nats.config.js_domain {
        Some(domain) => format!("$JS.{domain}.API"),
        None => "$JS.API".into(),
    };
    let payload = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let answer = nats
        .client
        .request(format!("{prefix}.{what}"), payload.into())
        .await
        .map_err(|error| match error.kind() {
            async_nats::client::RequestErrorKind::NoResponders => {
                ApiError::Unavailable(Code::NoJetStreamAccount.say())
            }
            _ => ApiError::Nats(error.to_string()),
        })?;
    let value: Value = serde_json::from_slice(&answer.payload)
        .map_err(|_| ApiError::Nats("JetStream did not answer with JSON.".into()))?;
    match value.get("error") {
        Some(error) => Err(ApiError::Nats(text(error, "description"))),
        None => Ok(value),
    }
}

/// A server that was stopped is often not called offline: the leader only says
/// that the replica is not current and when it last heard of it, if ever.
fn silent(replica: &Value) -> bool {
    let heard = replica.get("active").and_then(Value::as_u64);
    !flag(replica, "current") && heard.is_some_and(|ns| ns == 0 || ns > SILENT)
}

fn group(v: &Value) -> Group {
    let Some(cluster) = v.get("cluster") else {
        return Group::default();
    };
    let replicas = list(cluster, "replicas").iter().map(|r| Replica {
        server: text(r, "name"),
        current: flag(r, "current"),
        offline: flag(r, "offline") || silent(r),
        lag: number(r, "lag"),
    });
    let replicas: Vec<_> = replicas.collect();
    let leader = text(cluster, "leader");
    // A single server says only the name of its cluster, or nothing.
    let size = v.get("config").map_or(0, |c| number(c, "num_replicas"));
    let clustered = !replicas.is_empty() || !leader.is_empty() || size > 1;
    Group {
        leader,
        replicas,
        clustered,
    }
}

pub(crate) fn stream_fact(v: &Value) -> StreamFact {
    let config = v.get("config").unwrap_or(&Value::Null);
    let state = v.get("state").unwrap_or(&Value::Null);
    let subjects = list(config, "subjects").iter().filter_map(Value::as_str);
    StreamFact {
        name: text(config, "name"),
        subjects: subjects.map(str::to_owned).collect(),
        messages: number(state, "messages"),
        consumers: number(state, "consumer_count"),
        group: group(v),
    }
}

pub(crate) fn consumer_fact(v: &Value) -> ConsumerFact {
    let config = v.get("config").unwrap_or(&Value::Null);
    let many = list(config, "filter_subjects").iter();
    let mut filters: Vec<String> = many.filter_map(Value::as_str).map(str::to_owned).collect();
    let one = text(config, "filter_subject");
    if !one.is_empty() {
        filters.push(one);
    }
    ConsumerFact {
        stream: text(v, "stream_name"),
        name: text(v, "name"),
        filters,
        ack_pending: signed(v, "num_ack_pending"),
        max_ack_pending: signed(config, "max_ack_pending"),
        pending: number(v, "num_pending"),
        group: group(v),
    }
}

pub(crate) async fn account(nats: &Nats) -> Result<Account> {
    let info = request(nats, "INFO", Value::Null).await?;
    let limits = info.get("limits").unwrap_or(&Value::Null);
    // A limit of -1 is none.
    let limit = |key: &str| signed(limits, key).max(0) as u64;
    Ok(Account {
        streams: number(&info, "streams") as u32,
        consumers: number(&info, "consumers") as u32,
        limits: [
            (number(&info, "storage"), limit("max_storage")),
            (number(&info, "memory"), limit("max_memory")),
        ],
    })
}

/// Every page of a list, up to `limit` entries, and whether that was all of them.
async fn pages(nats: &Nats, what: &str, key: &str, limit: usize) -> Result<(Vec<Value>, bool)> {
    let mut all = Vec::new();
    loop {
        let page = request(nats, what, json!({"offset": all.len()})).await?;
        let rows = list(&page, key);
        all.extend_from_slice(rows);
        let done = rows.is_empty() || all.len() as u64 >= number(&page, "total");
        if done || all.len() >= limit {
            let complete = done && all.len() <= limit;
            all.truncate(limit);
            return Ok((all, complete));
        }
    }
}

pub(crate) async fn streams(nats: &Nats) -> Result<(Vec<StreamFact>, bool)> {
    let (rows, all) = pages(nats, "STREAM.LIST", "streams", STREAMS).await?;
    Ok((rows.iter().map(stream_fact).collect(), all))
}

pub(crate) async fn listing(nats: &Nats) -> Result<Listing> {
    let account = account(nats).await?;
    let (streams, all_streams) = streams(nats).await?;
    let with_consumers: Vec<String> = streams
        .iter()
        .filter(|s| s.consumers > 0)
        .map(|s| s.name.clone())
        .collect();
    let mut lists = stream::iter(with_consumers)
        .map(|name| async move {
            let what = format!("CONSUMER.LIST.{name}");
            pages(nats, &what, "consumers", CONSUMERS).await
        })
        .buffer_unordered(8);
    let mut consumers = Vec::new();
    let mut all_consumers = all_streams;
    while let Some(result) = lists.next().await {
        match result {
            Ok((rows, all)) => {
                consumers.extend(rows.iter().map(consumer_fact));
                all_consumers &= all;
            }
            // A stream may go away between the two questions.
            Err(_) => all_consumers = false,
        }
        if consumers.len() >= CONSUMERS {
            all_consumers = false;
            break;
        }
    }
    consumers.truncate(CONSUMERS);
    Ok(Listing {
        account,
        streams,
        consumers,
        all_streams,
        all_consumers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_replica_as_2_15_says_it() {
        let stream = stream_fact(&json!({"cluster": {"leader": "n1", "replicas": [
            {"name": "n0", "current": true, "active": 54797700},
            {"name": "n2", "current": false, "active": 0, "lag": 4},
            {"name": "n3", "current": false, "active": 1000000, "lag": 4}]}}));
        let offline: Vec<bool> = stream.group.replicas.iter().map(|r| r.offline).collect();
        assert_eq!(offline, [false, true, false]);
    }

    #[test]
    fn a_stream_and_a_consumer() {
        let stream = stream_fact(&json!({
            "config": {"name": "ORDERS", "subjects": ["orders.>"], "num_replicas": 3},
            "state": {"messages": 42, "consumer_count": 1},
            "cluster": {"name": "c", "leader": "n1",
                        "replicas": [{"name": "n2", "current": false, "lag": 3}]}
        }));
        assert!(stream.group.clustered);
        assert_eq!(stream.group.replicas[0].lag, 3);
        let alone = stream_fact(&json!({"config": {"name": "A", "num_replicas": 1},
                                        "cluster": {"name": "c"}}));
        assert!(!alone.group.clustered);
        let lost = stream_fact(&json!({"config": {"num_replicas": 3}, "cluster": {}}));
        assert!(lost.group.clustered && lost.group.leader.is_empty());

        let consumer = consumer_fact(&json!({
            "stream_name": "ORDERS", "name": "billing", "num_ack_pending": 5,
            "num_pending": 7, "config": {"filter_subject": "orders.new", "max_ack_pending": -1}
        }));
        assert_eq!(consumer.filters, ["orders.new"]);
        assert_eq!((consumer.ack_pending, consumer.max_ack_pending), (5, -1));
        let many = consumer_fact(&json!({"config": {"filter_subjects": ["a", "b"]}}));
        assert_eq!(many.filters, ["a", "b"]);
    }
}
