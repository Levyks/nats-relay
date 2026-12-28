//! Writes down what people changed. It happens in one place for every question, so
//! that no area can forget it.

use crate::schema::{AuditRow, clusters};
use crate::{Backend, now};
use queria_sqlite::prelude::*;
use relay_api::{ApiError, Caller};
use serde_json::Value;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often the same failed sign-in, or the same reading by a token, is written down.
const AGAIN: Duration = Duration::from_secs(60);
/// How many of them are remembered for that.
const REMEMBERED: usize = 10_000;
/// The characters of a name that somebody typed to sign in.
const NAME: usize = 64;

/// When each of some things last happened, to write down not every time.
#[derive(Default)]
pub(crate) struct Seen(Mutex<HashMap<String, Instant>>);

impl Seen {
    /// Whether this is to be written down. A full table takes no more, so that a flood
    /// of new names fills neither it nor the log.
    fn first(&self, key: String, now: Instant) -> bool {
        let mut seen = self.0.lock().unwrap();
        if seen.get(&key).is_some_and(|at| now - *at < AGAIN) {
            return false;
        }
        if seen.len() >= REMEMBERED {
            seen.retain(|_, at| now - *at < AGAIN);
            if seen.len() >= REMEMBERED {
                return false;
            }
        }
        seen.insert(key, now);
        true
    }
}

/// Changes that are the user's own affair, and are not written down.
const PRIVATE: &[&str] = &[
    "DraftSave",
    "DraftDelete",
    "CallImport",
    "CallsClear",
    "PreferencesSet",
];

/// Questions that change something, by the verbs in their names.
pub(crate) fn is_noted(name: &str) -> bool {
    const VERBS: &[&str] = &[
        "Save", "Set", "Delete", "Create", "Update", "Purge", "Pause", "Put", "Add", "Change",
        "Forget", "Publish", "Request", "Restore",
    ];
    // Only of a question that there is: a name is whatever a request says.
    relay_api::is_op(name)
        && !PRIVATE.contains(&name)
        && VERBS.iter().any(|verb| name.contains(verb))
}

/// Whether a program reads contents, which is written down as well: who gave it the token
/// may want to know what left Relay. Once a minute for each stream and key.
pub(crate) fn is_read_by_token(backend: &Backend, who: &Caller, name: &str, body: &str) -> bool {
    const READS: &[&str] = &["MessageList", "MessageGet", "KeyHistory"];
    let Caller::Token(token, _) = who else {
        return false;
    };
    if !READS.contains(&name) {
        return false;
    }
    let mut body: Value = serde_json::from_str(body).unwrap_or_default();
    let cluster = body.get("cluster").and_then(Value::as_i64);
    if let Some(body) = body.as_object_mut() {
        body.remove("seq");
    }
    let key = format!("{} {name} {cluster:?} {}", token.0, target(&body));
    backend.reads.first(key, Instant::now())
}

/// What was changed, from the fields that name things. Bodies, values and secrets
/// are never written down.
fn target(body: &Value) -> String {
    const NAMES: &[&str] = &[
        "stream", "consumer", "bucket", "key", "seq", "subject", "path", "name", "id", "user",
        "group", "revision",
    ];
    let mut parts = Vec::new();
    for holder in [
        Some(body),
        body.get("config"),
        body.get("draft"),
        body.get("profile"),
        body.get("holder"),
    ] {
        for name in NAMES {
            match holder.and_then(|h| h.get(name)) {
                Some(Value::String(text)) if !text.is_empty() => parts.push(text.clone()),
                Some(Value::Number(number)) => parts.push(format!("{name} {number}")),
                _ => {}
            }
        }
    }
    if let Some(Value::Array(rights)) = body.get("rights") {
        let names: Vec<_> = rights.iter().filter_map(Value::as_str).collect();
        parts.push(names.join(" "));
    }
    let text = parts.join(" / ");
    text.chars().take(300).collect()
}

/// The name of the cluster a question is about, or nothing.
#[queries]
pub(crate) async fn cluster_name(backend: &Backend, body: &str) -> String {
    let body: Value = serde_json::from_str(body).unwrap_or_default();
    let Some(cluster) = body.get("cluster").and_then(Value::as_i64) else {
        return String::new();
    };
    let found = backend.store.run(move |db| {
        clusters()
            .filter(|c| c.id == cluster)
            .select(|c| c.name)
            .optional(db)
    });
    found.await.ok().flatten().unwrap_or_default()
}

#[queries]
pub(crate) async fn note(
    backend: &Backend,
    who: &Caller,
    name: &str,
    cluster_name: String,
    body: &str,
    error: Option<&ApiError>,
) {
    let user = match backend.standing(who).await {
        Ok(None) => ("local".to_owned(), None),
        Ok(Some(standing)) => (standing.name, standing.token),
        // Nobody is signed in: there is no person to write down.
        Err(_) => return,
    };
    let body: Value = serde_json::from_str(body).unwrap_or_default();
    let (action, target) = (name.to_owned(), target(&body));
    let error = error.map(ToString::to_string);
    write(backend, user, cluster_name, action, target, error).await;
}

/// Puts one entry in the log. `user` is a name, and that of the token where it is one.
#[queries]
pub(crate) async fn write(
    backend: &Backend,
    (user_name, token): (String, Option<String>),
    cluster_name: String,
    action: String,
    target: String,
    error: Option<String>,
) {
    let at_ms = now().0;
    let written = backend.store.run(move |db| {
        insert!(AuditRow {
            at_ms,
            user_name: user_name.clone(),
            token: token.clone(),
            cluster_name: cluster_name.clone(),
            action: action.clone(),
            target: target.clone(),
            error: error.clone()
        })
        .run(db)?;
        Ok(())
    });
    if let Err(error) = written.await {
        tracing::error!(%error, "the audit log");
    }
}

impl Backend {
    /// Writes down that somebody tried to sign in from `address`, and why they could
    /// not. `network` is what failures are counted by, so that one host with many
    /// addresses is one.
    pub async fn note_sign_in(
        &self,
        name: &str,
        address: IpAddr,
        network: IpAddr,
        error: Option<&ApiError>,
    ) {
        let name: String = name.trim().chars().take(NAME).collect();
        if error.is_some()
            && !self
                .failures
                .first(format!("{} {network}", name.to_lowercase()), Instant::now())
        {
            return;
        }
        let error = error.map(ToString::to_string);
        let target = address.to_string();
        write(
            self,
            (name, None),
            String::new(),
            "SignIn".into(),
            target,
            error,
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_are_written_down() {
        let body = serde_json::json!({
            "cluster": 1,
            "bucket": "FLAGS",
            "key": "beta",
            "value": "c2VjcmV0",
            "password": "hunter2",
            "config": { "name": "prod", "auth": { "password": { "new": "hunter2" } } },
            "draft": { "subject": "orders.new", "body": "hunter2" },
        });
        assert_eq!(target(&body), "FLAGS / beta / prod / orders.new");
    }

    #[test]
    fn only_questions_that_there_are_are_noted() {
        assert!(is_noted("StreamPurge"));
        for made_up in ["DeleteEverything", "Set", "", "SignIn"] {
            assert!(!is_noted(made_up), "{made_up}");
        }
    }

    #[test]
    fn a_flood_of_failures_is_written_once_a_minute_for_each() {
        let failures = Seen::default();
        let now = Instant::now();
        assert!(failures.first("ann a".into(), now));
        assert!(!failures.first("ann a".into(), now + AGAIN / 2));
        assert!(failures.first("ann b".into(), now));
        assert!(failures.first("bob a".into(), now));
        assert!(failures.first("ann a".into(), now + AGAIN));
        for i in 0..REMEMBERED + 10 {
            failures.first(format!("name{i}"), now + AGAIN);
        }
        assert!(failures.0.lock().unwrap().len() <= REMEMBERED);
    }

    #[tokio::test]
    #[queries]
    async fn the_log_keeps_the_newest_entries() {
        let (backend, _dir) = crate::tests::backend().await;
        write(
            &backend,
            ("a".into(), None),
            String::new(),
            "A".into(),
            String::new(),
            None,
        )
        .await;
        backend
            .store
            .run(|db| {
                insert!(AuditRow {
                    id: 100_001,
                    at_ms: 0,
                    user_name: "b",
                    token: None,
                    cluster_name: "",
                    action: "B",
                    target: "",
                    error: None
                })
                .run(db)?;
                Ok(())
            })
            .await
            .unwrap();
        let kept = backend
            .store
            .run(|db| {
                crate::schema::audit()
                    .everything()
                    .select(|a| a.action)
                    .to_vec(db)
            })
            .await
            .unwrap();
        assert_eq!(kept, ["B"]);
    }

    #[test]
    fn every_question_that_changes_something_is_noted() {
        use relay_api::{access, clusters, decode, jetstream, kv, messages, monitor};
        let all = [
            access::NAMES,
            clusters::NAMES,
            decode::NAMES,
            jetstream::NAMES,
            kv::NAMES,
            messages::NAMES,
            monitor::NAMES,
        ]
        .concat();
        // Whoever adds a question decides here on which side it is.
        let reads: Vec<_> = all.iter().filter(|name| !is_noted(name)).collect();
        for name in reads {
            let looks = [
                "List", "Get", "Raw", "Page", "Tree", "History", "Names", "Of", "WhoAmI",
            ];
            let known = [
                "ClusterTest",
                "ClusterAbilities",
                "MessageBody",
                "EncodeDraft",
                "KeyBody",
            ]
            .contains(name)
                || [
                    "SchemaSource",
                    "TypeExample",
                    "SubjectResolve",
                    "DecodeBytes",
                    "CallFrames",
                ]
                .contains(name)
                || PRIVATE.contains(name);
            assert!(
                known || looks.iter().any(|l| name.contains(l)),
                "{name}: noted or not?"
            );
        }
    }
}
