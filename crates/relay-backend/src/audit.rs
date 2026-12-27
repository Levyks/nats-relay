//! Writes down what people changed. It happens in one place for every question, so
//! that no area can forget it.

use crate::schema::{AuditRow, clusters};
use crate::{Backend, now};
use queria_sqlite::prelude::*;
use relay_api::{ApiError, Caller};
use serde_json::Value;

/// Changes that are the user's own affair, and are not written down.
const PRIVATE: &[&str] = &["DraftSave", "DraftDelete", "CallImport", "CallsClear"];

/// Questions that change something, by the verbs in their names.
pub(crate) fn is_noted(name: &str) -> bool {
    const VERBS: &[&str] = &[
        "Save", "Set", "Delete", "Create", "Update", "Purge", "Pause", "Put", "Add", "Change",
        "Forget", "Publish", "Request", "Restore",
    ];
    !PRIVATE.contains(&name) && VERBS.iter().any(|verb| name.contains(verb))
}

/// What was changed, from the fields that name things. Bodies, values and secrets
/// are never written down.
fn target(body: &Value) -> String {
    const NAMES: &[&str] = &[
        "stream", "consumer", "bucket", "key", "seq", "subject", "path", "name", "id", "user",
        "level", "revision",
    ];
    let mut parts = Vec::new();
    for holder in [
        Some(body),
        body.get("config"),
        body.get("draft"),
        body.get("profile"),
    ] {
        for name in NAMES {
            match holder.and_then(|h| h.get(name)) {
                Some(Value::String(text)) if !text.is_empty() => parts.push(text.clone()),
                Some(Value::Number(number)) => parts.push(format!("{name} {number}")),
                _ => {}
            }
        }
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
    let user_name = match backend.standing(who).await {
        Ok(None) => "local".to_owned(),
        Ok(Some(standing)) => standing.name,
        // Nobody is signed in: there is no person to write down.
        Err(_) => return,
    };
    let body: Value = serde_json::from_str(body).unwrap_or_default();
    let (action, target) = (name.to_owned(), target(&body));
    let error = error.map(ToString::to_string);
    let at_ms = now().0;
    let written = backend.store.run(move |db| {
        insert!(AuditRow {
            at_ms,
            user_name,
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
