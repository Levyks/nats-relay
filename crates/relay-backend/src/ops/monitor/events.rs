//! Advisories of JetStream and of the servers, in plain words.

use super::parse::{flag, number, text};
use relay_api::monitor::{Severity, Subject};
use serde_json::Value;

/// The longest body kept with an event.
pub(crate) const JSON: usize = 16 * 1024;

/// What Relay listens to with the client of the account.
pub(crate) const ACCOUNT: [&str; 2] = ["$JS.EVENT.ADVISORY.>", "$JS.EVENT.METRIC.>"];
/// And with that of the system account.
pub(crate) const SYSTEM: [&str; 4] = [
    "$SYS.ACCOUNT.*.CONNECT",
    "$SYS.ACCOUNT.*.DISCONNECT",
    "$SYS.SERVER.*.SHUTDOWN",
    "$SYS.SERVER.*.LAMEDUCK",
];

pub(crate) struct Told {
    pub severity: Severity,
    pub about: Subject,
    pub kind: String,
    pub summary: String,
    /// Whose connection it is about. `None` for what concerns the own account or
    /// the whole cluster.
    pub account: Option<String>,
}

/// `None` for what is not worth keeping.
pub(crate) fn tell(subject: &str, v: &Value) -> Option<Told> {
    let kind = match text(v, "type") {
        kind if !kind.is_empty() => kind,
        _ if subject.ends_with(".SHUTDOWN") => "io.nats.server.advisory.v1.shutdown".into(),
        _ if subject.ends_with(".LAMEDUCK") => "io.nats.server.advisory.v1.lame_duck".into(),
        _ => subject.to_owned(),
    };
    let short = kind.rsplit('.').next().unwrap_or_default();
    // Every question to the API makes an audit advisory, Relay's own among them.
    if short == "api_audit" {
        return None;
    }
    let (stream, consumer) = (text(v, "stream"), text(v, "consumer"));
    let about = if !consumer.is_empty() && !stream.is_empty() {
        Subject::Consumer {
            stream: stream.clone(),
            name: consumer.clone(),
        }
    } else if !stream.is_empty() {
        Subject::Stream {
            name: stream.clone(),
        }
    } else {
        Subject::Cluster
    };
    let of = if consumer.is_empty() {
        format!("Stream {stream}")
    } else {
        format!("Consumer {consumer} of {stream}")
    };
    let seq = number(v, "stream_seq");
    use Severity::{Danger, Info, Warning};
    let (severity, about, summary) = match short {
        "max_deliver" => (
            Warning,
            about,
            format!(
                "{of} gave up on message {seq} after {} deliveries.",
                number(v, "deliveries")
            ),
        ),
        "nak" => (Info, about, format!("{of}: message {seq} was refused.")),
        "terminated" => (
            Warning,
            about,
            format!("{of}: delivery of message {seq} was ended for good."),
        ),
        "stream_action" | "consumer_action" => {
            let done = match text(v, "action").as_str() {
                "create" => "was created",
                "delete" => "was deleted",
                "modify" => "was changed",
                _ => "was acted on",
            };
            (Info, about, format!("{of} {done}."))
        }
        "leader_elected" => (
            Info,
            about,
            format!("{of} has a new leader: {}.", text(v, "leader")),
        ),
        "quorum_lost" => (Danger, about, format!("{of} lost its quorum.")),
        "consumer_pause" => {
            let done = if flag(v, "paused") {
                "was paused"
            } else {
                "goes on"
            };
            (Info, about, format!("{of} {done}."))
        }
        "out_of_storage" => (
            Danger,
            about,
            format!("Server {} is out of JetStream storage.", text(v, "server")),
        ),
        "server_out_of_space" => (
            Danger,
            about,
            "A server is out of JetStream storage.".into(),
        ),
        "server_removed" => (
            Warning,
            about,
            format!(
                "Server {} was removed from the JetStream group.",
                text(v, "server")
            ),
        ),
        "snapshot_create" => (Info, about, format!("A backup of {of} started.")),
        "snapshot_complete" => (Info, about, format!("A backup of {of} finished.")),
        "restore_create" => (Info, about, format!("A restore of {of} started.")),
        "restore_complete" => (Info, about, format!("A restore of {of} finished.")),
        "consumer_ack" => (Info, about, format!("{of} acknowledged message {seq}.")),
        "client_connect" | "client_disconnect" => {
            let client = v.get("client").unwrap_or(&Value::Null);
            let server = v.get("server").unwrap_or(&Value::Null);
            let name = text(client, "name");
            let about = Subject::Connection {
                server: text(server, "id"),
                cid: number(client, "id"),
                name: name.clone(),
            };
            let who = if name.is_empty() {
                format!("Connection {}", number(client, "id"))
            } else {
                name
            };
            let on = text(server, "name");
            if short == "client_connect" {
                (Info, about, format!("{who} connected to {on}."))
            } else {
                let reason = text(v, "reason");
                let severity = if reason.contains("Slow Consumer") {
                    Warning
                } else {
                    Info
                };
                (severity, about, format!("{who} left {on}: {reason}."))
            }
        }
        "shutdown" | "lame_duck" => {
            let server = v.get("server").unwrap_or(v);
            let name = text(server, "name");
            let about = Subject::Server {
                id: text(server, "id"),
                name: name.clone(),
            };
            let what = if short == "shutdown" {
                "is shutting down"
            } else {
                "is draining its clients before it stops"
            };
            (Warning, about, format!("Server {name} {what}."))
        }
        _ => (Info, about, format!("{}.", short.replace('_', " "))),
    };
    // The server writes the account into the subject of these.
    let account = matches!(about, Subject::Connection { .. }).then(|| {
        let mut tokens = subject.split('.');
        let from_subject = (tokens.next() == Some("$SYS") && tokens.next() == Some("ACCOUNT"))
            .then(|| tokens.next())
            .flatten();
        // Nothing known is nobody's: only a manager sees it.
        from_subject.unwrap_or_default().to_owned()
    });
    Some(Told {
        account,
        severity,
        about,
        kind,
        summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn advisories_in_words() {
        let told = tell(
            "$JS.EVENT.ADVISORY.CONSUMER.MAX_DELIVERIES.ORDERS.billing",
            &json!({"type": "io.nats.jetstream.advisory.v1.max_deliver", "stream": "ORDERS",
                    "consumer": "billing", "stream_seq": 9, "deliveries": 5}),
        )
        .unwrap();
        assert_eq!(told.severity, Severity::Warning);
        assert_eq!(
            told.summary,
            "Consumer billing of ORDERS gave up on message 9 after 5 deliveries."
        );
        assert!(matches!(told.about, Subject::Consumer { .. }));

        let left = tell(
            "$SYS.ACCOUNT.A.DISCONNECT",
            &json!({"type": "io.nats.server.advisory.v1.client_disconnect",
                    "server": {"id": "NA", "name": "n1"}, "client": {"id": 4, "name": "billing"},
                    "reason": "Slow Consumer (Pending Bytes)"}),
        )
        .unwrap();
        assert_eq!(left.severity, Severity::Warning);
        assert_eq!(left.account.as_deref(), Some("A"));
        assert_eq!(told.account, None);
        assert_eq!(
            left.summary,
            "billing left n1: Slow Consumer (Pending Bytes)."
        );

        let new = tell(
            "x",
            &json!({"type": "io.nats.jetstream.advisory.v1.something_new"}),
        );
        assert_eq!(new.unwrap().summary, "something new.");
        assert!(
            tell(
                "x",
                &json!({"type": "io.nats.jetstream.advisory.v1.api_audit"})
            )
            .is_none()
        );
    }
}
