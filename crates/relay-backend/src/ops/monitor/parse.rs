//! What the monitoring endpoints say, read leniently: a field that a version does
//! not send is zero or empty, never an error.

use relay_api::Time;
use relay_api::monitor::{Connection, Server, ServerStorage, Subscription};
use serde_json::Value;

/// How many subscriptions of one connection are kept.
pub(crate) const SUBSCRIPTIONS: usize = 1000;

pub(crate) fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn number(v: &Value, key: &str) -> u64 {
    let v = v.get(key);
    v.and_then(Value::as_u64)
        .or_else(|| v.and_then(Value::as_f64).map(|f| f.max(0.0) as u64))
        .unwrap_or(0)
}

pub(crate) fn signed(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(Value::as_i64).unwrap_or(0)
}

pub(crate) fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub(crate) fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// An RFC 3339 time, or zero.
pub(crate) fn time(v: &Value, key: &str) -> Time {
    let text = v.get(key).and_then(Value::as_str).unwrap_or_default();
    let parsed = text.parse::<jiff::Timestamp>();
    // Go writes a time that was never set as year 1.
    Time(parsed.map_or(0, |t| t.as_millisecond().max(0)))
}

/// A duration as Go writes it, such as `1m2.5s` or `350µs`, in microseconds.
pub(crate) fn duration_us(text: &str) -> Option<u64> {
    let mut rest = text;
    let mut total = 0.0;
    while !rest.is_empty() {
        let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
        let value: f64 = rest[..end].parse().ok()?;
        rest = &rest[end..];
        let unit_end = rest
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(rest.len());
        total += value
            * match &rest[..unit_end] {
                "ns" => 0.001,
                "µs" | "μs" | "us" => 1.0,
                "ms" => 1e3,
                "s" => 1e6,
                "m" => 60e6,
                "h" => 3600e6,
                "d" => 86400e6,
                _ => return None,
            };
        rest = &rest[unit_end..];
    }
    (!text.is_empty()).then_some(total as u64)
}

/// What clients sent or got. Newer servers say it apart from what the servers
/// of a cluster pass to each other, which would count a message twice.
fn traffic(v: &Value, clients: &str, all: &str) -> u64 {
    number(
        v,
        if v.get(clients).is_some() {
            clients
        } else {
            all
        },
    )
}

/// One `/varz`. `meta_leader` comes from `/jsz` and is set by who has both.
pub(crate) fn server(v: &Value) -> Server {
    let jetstream = v.get("jetstream").and_then(|js| {
        let (config, stats) = (js.get("config")?, js.get("stats")?);
        Some(ServerStorage {
            memory: number(stats, "memory"),
            max_memory: number(config, "max_memory"),
            store: number(stats, "storage"),
            max_store: number(config, "max_storage"),
            streams: 0,
            consumers: 0,
        })
    });
    let host = text(v, "host");
    let port = number(v, "port");
    Server {
        id: text(v, "server_id"),
        name: text(v, "server_name"),
        version: text(v, "version"),
        address: if host.is_empty() {
            String::new()
        } else {
            format!("{host}:{port}")
        },
        cpu: v.get("cpu").and_then(Value::as_f64).unwrap_or(0.0),
        cores: number(v, "cores") as u32,
        memory: number(v, "mem"),
        connections: number(v, "connections") as u32,
        subscriptions: number(v, "subscriptions") as u32,
        slow_consumers: number(v, "slow_consumers"),
        in_msgs: traffic(v, "in_client_msgs", "in_msgs"),
        out_msgs: traffic(v, "out_client_msgs", "out_msgs"),
        in_bytes: traffic(v, "in_client_bytes", "in_bytes"),
        out_bytes: traffic(v, "out_client_bytes", "out_bytes"),
        started: time(v, "start"),
        jetstream,
        meta_leader: false,
    }
}

/// What one `/jsz` says about its server and about the metadata group.
#[derive(Debug, Default)]
pub(crate) struct Jsz {
    pub server_id: String,
    pub storage: Option<ServerStorage>,
    pub meta_leader: String,
    /// The servers of the metadata group, as the leader knows them.
    pub meta_peers: Vec<String>,
}

pub(crate) fn jsz(v: &Value) -> Jsz {
    let meta = v.get("meta_cluster");
    let leader = meta.map_or_else(String::new, |m| text(m, "leader"));
    let peers = meta.map_or(Vec::new(), |m| {
        let others = list(m, "replicas").iter().map(|r| text(r, "name"));
        others.filter(|name| !name.is_empty()).collect()
    });
    let storage = v.get("config").filter(|_| !flag(v, "disabled"));
    Jsz {
        server_id: text(v, "server_id"),
        storage: storage.map(|config| ServerStorage {
            memory: number(v, "memory"),
            max_memory: number(config, "max_memory"),
            store: number(v, "storage"),
            max_store: number(config, "max_storage"),
            streams: number(v, "streams") as u32,
            consumers: number(v, "consumers") as u32,
        }),
        meta_leader: leader,
        meta_peers: peers,
    }
}

/// One entry of `/connz`. `server` is the id and name of where it came from.
pub(crate) fn connection(v: &Value, server: (&str, &str)) -> Connection {
    let detail = list(v, "subscriptions_list_detail");
    let subscriptions: Vec<Subscription> = if detail.is_empty() {
        list(v, "subscriptions_list")
            .iter()
            .filter_map(Value::as_str)
            .take(SUBSCRIPTIONS)
            .map(|subject| Subscription {
                subject: subject.to_owned(),
                queue: None,
                delivered: 0,
            })
            .collect()
    } else {
        let all = detail.iter().take(SUBSCRIPTIONS);
        all.map(subscription).collect()
    };
    let tls_version = text(v, "tls_version");
    let closed = v.get("stop").map(|_| (time(v, "stop"), text(v, "reason")));
    Connection {
        server: server.0.to_owned(),
        server_name: server.1.to_owned(),
        cid: number(v, "cid"),
        name: text(v, "name"),
        ip: text(v, "ip"),
        port: number(v, "port") as u16,
        // Monitoring names every account but the global one.
        account: Some(text(v, "account"))
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| super::scope::GLOBAL.to_owned()),
        user: text(v, "authorized_user"),
        lang: text(v, "lang"),
        version: text(v, "version"),
        tls: (!tls_version.is_empty()).then(|| {
            let cipher = text(v, "tls_cipher_suite");
            format!("TLS {tls_version} {cipher}").trim().to_owned()
        }),
        rtt_us: duration_us(&text(v, "rtt")),
        started: time(v, "start"),
        last_activity: time(v, "last_activity"),
        pending_bytes: number(v, "pending_bytes"),
        in_msgs: number(v, "in_msgs"),
        out_msgs: number(v, "out_msgs"),
        in_bytes: number(v, "in_bytes"),
        out_bytes: number(v, "out_bytes"),
        subscription_count: number(v, "subscriptions") as u32,
        subscriptions,
        closed: closed.filter(|(at, _)| at.0 > 0),
    }
}

/// One entry of `subscriptions_list_detail` or of `/subsz`.
pub(crate) fn subscription(v: &Value) -> Subscription {
    let queue = text(v, "qgroup");
    Subscription {
        subject: text(v, "subject"),
        queue: (!queue.is_empty()).then_some(queue),
        delivered: number(v, "msgs"),
    }
}

/// Takes user names and passwords out of addresses in a raw answer.
pub(crate) fn scrub(v: &mut Value) {
    match v {
        Value::String(s) => {
            if let Some(start) = s.find("://").map(|i| i + 3) {
                let authority = s[start..].split('/').next().unwrap_or_default();
                if let Some(at) = authority.rfind('@') {
                    s.replace_range(start..start + at + 1, "");
                }
            }
        }
        Value::Array(all) => all.iter_mut().for_each(scrub),
        Value::Object(map) => map.values_mut().for_each(scrub),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn go_durations() {
        assert_eq!(duration_us("1.5ms"), Some(1500));
        assert_eq!(duration_us("350µs"), Some(350));
        assert_eq!(duration_us("1m2.5s"), Some(62_500_000));
        assert_eq!(duration_us("2h3m"), Some(7_380_000_000));
        assert_eq!(duration_us(""), None);
        assert_eq!(duration_us("soon"), None);
    }

    #[test]
    fn a_server_of_2_9_and_one_of_2_12() {
        // 2.9 has no `server_name` in some setups and no JetStream when it is off.
        let old = server(&json!({
            "server_id": "NA2B", "version": "2.9.25", "host": "0.0.0.0", "port": 4222,
            "cpu": 3, "cores": 8, "mem": 21000000, "connections": 4,
            "subscriptions": 60, "slow_consumers": 0, "in_msgs": 10, "out_msgs": 20,
            "in_bytes": 100, "out_bytes": 200, "start": "2026-01-02T03:04:05.123456789Z"
        }));
        assert_eq!((old.cpu, old.cores, old.connections), (3.0, 8, 4));
        assert_eq!(old.address, "0.0.0.0:4222");
        assert_eq!(old.started.0, 1_767_323_045_123);
        assert!(old.jetstream.is_none() && old.name.is_empty());

        let new = server(&json!({
            "server_id": "NB", "server_name": "n1", "version": "2.12.0", "cpu": 250.5,
            "slow_consumer_stats": {"clients": 1}, "something_new": [1, 2],
            "jetstream": {"config": {"max_memory": 100, "max_storage": 1000},
                          "stats": {"memory": 5, "storage": 870, "api": {"total": 9}},
                          "meta": {"leader": "n2"}}
        }));
        let js = new.jetstream.unwrap();
        assert_eq!((js.store, js.max_store, js.max_memory), (870, 1000, 100));
        assert_eq!(new.cpu, 250.5);
    }

    #[test]
    fn jsz_with_and_without_a_cluster() {
        let one = jsz(
            &json!({"server_id": "A", "config": {"max_storage": 10}, "storage": 4,
                              "streams": 2, "consumers": 3}),
        );
        assert_eq!(one.storage.unwrap().streams, 2);
        let many = jsz(&json!({"server_id": "A", "config": {}, "meta_cluster": {
            "leader": "n1", "cluster_size": 3,
            "replicas": [{"name": "n2", "current": true}, {"name": "n3"}]}}));
        assert_eq!(many.meta_leader, "n1");
        assert_eq!(many.meta_peers, ["n2", "n3"]);
        assert!(
            jsz(&json!({"disabled": true, "config": {}}))
                .storage
                .is_none()
        );
    }

    #[test]
    fn connections_open_and_closed() {
        let open = connection(
            &json!({
                "cid": 7, "ip": "10.0.0.5", "port": 51234, "name": "billing",
                "start": "2026-03-01T10:00:00.5+02:00", "last_activity": "2026-03-01T10:00:01Z",
                "rtt": "1.2ms", "pending_bytes": 0, "in_msgs": 5, "out_msgs": 6,
                "subscriptions": 2, "tls_version": "1.3", "tls_cipher_suite": "TLS_AES_128",
                "subscriptions_list_detail": [
                    {"subject": "orders.*", "qgroup": "workers", "msgs": 4, "cid": 7},
                    {"subject": "_INBOX.x.*", "msgs": 0}]
            }),
            ("A", "n1"),
        );
        assert_eq!(open.rtt_us, Some(1200));
        assert_eq!(open.subscription_count, 2);
        assert_eq!(open.subscriptions[0].queue.as_deref(), Some("workers"));
        assert_eq!(open.tls.as_deref(), Some("TLS 1.3 TLS_AES_128"));
        assert_eq!(open.closed, None);
        let gone = connection(
            &json!({"cid": 8, "stop": "2026-03-01T10:00:00Z", "reason": "Client Closed",
                    "subscriptions_list": ["a.b"]}),
            ("A", "n1"),
        );
        assert_eq!(gone.closed.unwrap().1, "Client Closed");
        assert_eq!(gone.subscriptions[0].subject, "a.b");
    }

    #[test]
    fn a_raw_answer_keeps_no_password() {
        let mut raw =
            json!({"routes": ["nats://ann:pw@10.0.0.1:6222"], "url": "http://x:8222/a@b"});
        scrub(&mut raw);
        assert_eq!(raw["routes"][0], "nats://10.0.0.1:6222");
        assert_eq!(raw["url"], "http://x:8222/a@b");
    }
}
