//! Between the form and the JSON of NATS, both ways.
//!
//! Reading turns every limit of -1 or 0 into `None`. Writing changes only the fields
//! whose meaning differs from what is there, so that an untouched setting keeps even
//! the way it was written.

use super::api::{rfc3339, time};
use crate::Result;
use relay_api::jetstream::*;
use serde_json::{Map, Value, json};

const MS: u64 = 1_000_000;

fn limit(value: &Value) -> Option<u64> {
    value.as_i64().filter(|n| *n > 0).map(|n| n as u64)
}

fn signed_limit(value: &Value) -> Option<i64> {
    value.as_i64().filter(|n| *n > 0)
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn texts(value: &Value) -> Vec<String> {
    let all = value.as_array().into_iter().flatten();
    all.filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

pub(super) fn millis(value: &Value) -> u64 {
    value.as_u64().unwrap_or(0) / MS
}

fn nanos(ms: u64) -> u64 {
    ms.saturating_mul(MS).min(i64::MAX as u64)
}

fn unlimited(value: Option<u64>) -> Value {
    value.map_or_else(|| json!(-1), |n| json!(n.min(i64::MAX as u64)))
}

pub(super) fn stream(config: &Value) -> StreamConfig {
    StreamConfig {
        name: text(&config["name"]),
        description: text(&config["description"]),
        subjects: texts(&config["subjects"]),
        retention: match config["retention"].as_str() {
            Some("interest") => Retention::Interest,
            Some("workqueue") => Retention::WorkQueue,
            _ => Retention::Limits,
        },
        storage: match config["storage"].as_str() {
            Some("memory") => Storage::Memory,
            _ => Storage::File,
        },
        discard: match config["discard"].as_str() {
            Some("new") => Discard::New,
            _ => Discard::Old,
        },
        replicas: config["num_replicas"].as_u64().unwrap_or(1) as u32,
        max_age_ms: limit(&config["max_age"]).map(|ns| ns / MS),
        max_bytes: limit(&config["max_bytes"]),
        max_messages: limit(&config["max_msgs"]),
        max_messages_per_subject: limit(&config["max_msgs_per_subject"]),
        max_message_size: limit(&config["max_msg_size"]).map(|n| n.min(u64::from(u32::MAX)) as u32),
        duplicate_window_ms: millis(&config["duplicate_window"]),
        allow_direct: config["allow_direct"].as_bool().unwrap_or(false),
        allow_rollup: config["allow_rollup_hdrs"].as_bool().unwrap_or(false),
        deny_delete: config["deny_delete"].as_bool().unwrap_or(false),
        deny_purge: config["deny_purge"].as_bool().unwrap_or(false),
    }
}

/// Writes into `raw` what differs between `old`, which is what `raw` says, and `new`.
fn merge_stream(raw: &mut Map<String, Value>, old: Option<&StreamConfig>, new: &StreamConfig) {
    macro_rules! write {
        ($field:ident, $key:literal, $value:expr) => {
            if old.is_none_or(|old| old.$field != new.$field) {
                raw.insert($key.into(), $value);
            }
        };
    }
    write!(name, "name", json!(new.name));
    write!(description, "description", json!(new.description));
    write!(subjects, "subjects", json!(new.subjects));
    write!(
        retention,
        "retention",
        json!(match new.retention {
            Retention::Limits => "limits",
            Retention::Interest => "interest",
            Retention::WorkQueue => "workqueue",
        })
    );
    write!(
        storage,
        "storage",
        json!(match new.storage {
            Storage::File => "file",
            Storage::Memory => "memory",
        })
    );
    write!(
        discard,
        "discard",
        json!(match new.discard {
            Discard::Old => "old",
            Discard::New => "new",
        })
    );
    write!(replicas, "num_replicas", json!(new.replicas.max(1)));
    // NATS says "no age limit" with 0, and the others with -1.
    write!(
        max_age_ms,
        "max_age",
        json!(new.max_age_ms.map_or(0, nanos))
    );
    write!(max_bytes, "max_bytes", unlimited(new.max_bytes));
    write!(max_messages, "max_msgs", unlimited(new.max_messages));
    write!(
        max_messages_per_subject,
        "max_msgs_per_subject",
        unlimited(new.max_messages_per_subject)
    );
    write!(
        max_message_size,
        "max_msg_size",
        unlimited(new.max_message_size.map(u64::from))
    );
    write!(
        duplicate_window_ms,
        "duplicate_window",
        json!(nanos(new.duplicate_window_ms))
    );
    write!(allow_direct, "allow_direct", json!(new.allow_direct));
    write!(allow_rollup, "allow_rollup_hdrs", json!(new.allow_rollup));
    write!(deny_delete, "deny_delete", json!(new.deny_delete));
    write!(deny_purge, "deny_purge", json!(new.deny_purge));
}

pub(super) fn new_stream(config: &StreamConfig) -> Value {
    let mut raw = Map::new();
    merge_stream(&mut raw, None, config);
    raw.insert("max_consumers".into(), json!(-1));
    if config.description.is_empty() {
        raw.remove("description");
    }
    // Zero lets the server choose a window that fits the age limit.
    if config.duplicate_window_ms == 0 {
        raw.remove("duplicate_window");
    }
    Value::Object(raw)
}

/// `current`, the whole configuration as NATS gave it, with the changes of the form.
pub(super) fn changed_stream(mut current: Value, config: &StreamConfig) -> Value {
    let old = stream(&current);
    if let Some(raw) = current.as_object_mut() {
        merge_stream(raw, Some(&old), config);
    }
    current
}

pub(super) fn consumer(config: &Value) -> ConsumerConfig {
    let name = text(&config["name"]);
    let durable = text(&config["durable_name"]);
    let mut filters = texts(&config["filter_subjects"]);
    if filters.is_empty() {
        filters.extend(
            config["filter_subject"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        );
    }
    let some = |value: &Value| value.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    ConsumerConfig {
        name: if durable.is_empty() { name } else { durable },
        description: text(&config["description"]),
        filters,
        ack: match config["ack_policy"].as_str() {
            Some("all") => AckPolicy::All,
            Some("none") => AckPolicy::None,
            _ => AckPolicy::Explicit,
        },
        ack_wait_ms: millis(&config["ack_wait"]),
        deliver: match config["deliver_policy"].as_str() {
            Some("last") => DeliverPolicy::Last,
            Some("new") => DeliverPolicy::New,
            Some("last_per_subject") => DeliverPolicy::LastPerSubject,
            Some("by_start_sequence") => DeliverPolicy::Sequence {
                seq: config["opt_start_seq"].as_u64().unwrap_or(1),
            },
            Some("by_start_time") => DeliverPolicy::Time {
                at: time(&config["opt_start_time"]).unwrap_or_default(),
            },
            _ => DeliverPolicy::All,
        },
        max_ack_pending: signed_limit(&config["max_ack_pending"]),
        max_deliver: signed_limit(&config["max_deliver"]),
        push_to: some(&config["deliver_subject"]),
        queue: some(&config["deliver_group"]),
        inactive_after_ms: limit(&config["inactive_threshold"]).map(|ns| ns / MS),
        replicas: config["num_replicas"].as_u64().unwrap_or(0) as u32,
    }
}

fn merge_consumer(
    raw: &mut Map<String, Value>,
    old: Option<&ConsumerConfig>,
    new: &ConsumerConfig,
) -> Result<()> {
    macro_rules! changed {
        ($field:ident) => {
            old.is_none_or(|old| old.$field != new.$field)
        };
    }
    // An absent key means the server's default, which is what an empty field says.
    let set = |raw: &mut Map<String, Value>, key: &str, value: Option<Value>| match value {
        Some(value) => {
            raw.insert(key.into(), value);
        }
        None => {
            raw.remove(key);
        }
    };
    if changed!(description) {
        let value = (!new.description.is_empty()).then(|| json!(new.description));
        set(raw, "description", value);
    }
    if changed!(filters) {
        raw.remove("filter_subject");
        raw.remove("filter_subjects");
        match &new.filters[..] {
            [] => {}
            [one] => set(raw, "filter_subject", Some(json!(one))),
            many => set(raw, "filter_subjects", Some(json!(many))),
        }
    }
    if changed!(ack) {
        let ack = match new.ack {
            AckPolicy::Explicit => "explicit",
            AckPolicy::All => "all",
            AckPolicy::None => "none",
        };
        set(raw, "ack_policy", Some(json!(ack)));
    }
    if changed!(ack_wait_ms) {
        let value = (new.ack_wait_ms > 0).then(|| json!(nanos(new.ack_wait_ms)));
        set(raw, "ack_wait", value);
    }
    if changed!(deliver) {
        raw.remove("opt_start_seq");
        raw.remove("opt_start_time");
        let policy = match new.deliver {
            DeliverPolicy::All => "all",
            DeliverPolicy::Last => "last",
            DeliverPolicy::New => "new",
            DeliverPolicy::LastPerSubject => "last_per_subject",
            DeliverPolicy::Sequence { seq } => {
                set(raw, "opt_start_seq", Some(json!(seq)));
                "by_start_sequence"
            }
            DeliverPolicy::Time { at } => {
                set(raw, "opt_start_time", Some(json!(rfc3339(at)?)));
                "by_start_time"
            }
        };
        set(raw, "deliver_policy", Some(json!(policy)));
    }
    if changed!(max_ack_pending) {
        let value = new.max_ack_pending.filter(|n| *n > 0).unwrap_or(-1);
        set(raw, "max_ack_pending", Some(json!(value)));
    }
    if changed!(max_deliver) {
        let value = new.max_deliver.filter(|n| *n > 0).unwrap_or(-1);
        set(raw, "max_deliver", Some(json!(value)));
    }
    if changed!(push_to) {
        set(
            raw,
            "deliver_subject",
            new.push_to.as_ref().map(|s| json!(s)),
        );
    }
    if changed!(queue) {
        set(raw, "deliver_group", new.queue.as_ref().map(|s| json!(s)));
    }
    if changed!(inactive_after_ms) {
        let value = new.inactive_after_ms.filter(|n| *n > 0);
        set(raw, "inactive_threshold", value.map(|ms| json!(nanos(ms))));
    }
    if changed!(replicas) {
        set(raw, "num_replicas", Some(json!(new.replicas)));
    }
    Ok(())
}

pub(super) fn new_consumer(config: &ConsumerConfig) -> Result<Value> {
    let mut raw = Map::new();
    merge_consumer(&mut raw, None, config)?;
    if !config.name.is_empty() {
        raw.insert("name".into(), json!(config.name));
        raw.insert("durable_name".into(), json!(config.name));
    }
    Ok(Value::Object(raw))
}

pub(super) fn changed_consumer(mut current: Value, config: &ConsumerConfig) -> Result<Value> {
    let old = consumer(&current);
    if let Some(raw) = current.as_object_mut() {
        merge_consumer(raw, Some(&old), config)?;
    }
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_stream() -> Value {
        json!({
            "name": "orders", "subjects": ["orders.>"], "retention": "limits",
            "storage": "file", "discard": "old", "num_replicas": 3, "max_age": 0,
            "max_bytes": -1, "max_msgs": 0, "max_msgs_per_subject": -1, "max_msg_size": -1,
            "duplicate_window": 120_000_000_000_u64, "allow_direct": true,
            "compression": "s2", "metadata": {"owner": "shop"},
            "consumer_limits": {"max_ack_pending": 5}, "something_new": [1, 2]
        })
    }

    #[test]
    fn a_stream_round_trip_keeps_what_the_form_does_not_know() {
        let form = stream(&raw_stream());
        assert_eq!(changed_stream(raw_stream(), &form), raw_stream());

        let mut form = form;
        form.max_age_ms = Some(1000);
        form.max_bytes = Some(10);
        let sent = changed_stream(raw_stream(), &form);
        assert_eq!(sent["max_age"], 1_000_000_000_u64);
        assert_eq!(sent["max_bytes"], 10);
        assert_eq!(sent["max_msgs"], 0, "untouched, even how it was written");
        for key in [
            "compression",
            "metadata",
            "consumer_limits",
            "something_new",
        ] {
            assert_eq!(sent[key], raw_stream()[key], "{key}");
        }
    }

    #[test]
    fn limits_of_minus_one_and_zero_are_none_and_back() {
        let form = stream(&raw_stream());
        assert_eq!(
            (form.max_age_ms, form.max_bytes, form.max_messages),
            (None, None, None)
        );
        assert_eq!(form.max_messages_per_subject, None);
        assert_eq!(form.max_message_size, None);
        let new = new_stream(&form);
        assert_eq!(new["max_age"], 0);
        for key in [
            "max_bytes",
            "max_msgs",
            "max_msgs_per_subject",
            "max_msg_size",
        ] {
            assert_eq!(new[key], -1, "{key}");
        }
    }

    #[test]
    fn a_consumer_round_trip_keeps_what_the_form_does_not_know() {
        let raw = json!({
            "durable_name": "billing", "name": "billing", "ack_policy": "explicit",
            "ack_wait": 30_000_000_000_u64, "deliver_policy": "by_start_time",
            "opt_start_time": "2026-01-01T00:00:00.000000001Z", "max_ack_pending": 1000,
            "max_deliver": -1, "filter_subject": "orders.new", "num_replicas": 0,
            "replay_policy": "instant", "backoff": [1, 2], "metadata": {"a": "b"}
        });
        let form = consumer(&raw);
        assert_eq!(form.max_deliver, None);
        assert_eq!(changed_consumer(raw.clone(), &form).unwrap(), raw);

        let mut form = form;
        form.filters = vec!["orders.a".into(), "orders.b".into()];
        form.max_ack_pending = None;
        let sent = changed_consumer(raw.clone(), &form).unwrap();
        assert_eq!(sent.get("filter_subject"), None);
        assert_eq!(sent["filter_subjects"], json!(["orders.a", "orders.b"]));
        assert_eq!(sent["max_ack_pending"], -1);
        assert_eq!(sent["backoff"], raw["backoff"]);
        assert_eq!(sent["opt_start_time"], raw["opt_start_time"]);
    }
}
