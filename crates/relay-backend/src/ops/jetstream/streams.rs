//! Streams.

use super::api::{self, ask};
use super::config;
use crate::hub::Nats;
use crate::read::indent;
use crate::{Backend, Result};
use relay_api::jetstream::*;
use relay_api::{ApiError, Caller, Handle};
use serde_json::{Value, json};

/// The leader and the replicas, empty on a server without a cluster.
pub(super) fn replicas(cluster: &Value) -> Vec<Replica> {
    let leader = cluster["leader"].as_str().unwrap_or_default();
    let peers = cluster["replicas"].as_array();
    if peers.is_none_or(Vec::is_empty) && cluster["name"].as_str().is_none_or(str::is_empty) {
        return Vec::new();
    }
    let mut all = Vec::new();
    if !leader.is_empty() {
        all.push(Replica {
            server: leader.to_owned(),
            leader: true,
            current: true,
            offline: false,
            lag: 0,
            active_ms: None,
        });
    }
    all.extend(peers.into_iter().flatten().map(|peer| Replica {
        server: peer["name"].as_str().unwrap_or_default().to_owned(),
        leader: false,
        current: peer["current"].as_bool().unwrap_or(false),
        offline: peer["offline"].as_bool().unwrap_or(false),
        lag: peer["lag"].as_u64().unwrap_or(0),
        active_ms: peer["active"].as_u64().map(|ns| ns / 1_000_000),
    }));
    all
}

pub(super) fn from_info(info: &Value) -> Stream {
    let config = config::stream(&info["config"]);
    let state = &info["state"];
    let number = |key: &str| state[key].as_u64().unwrap_or(0);
    let messages = number("messages");
    Stream {
        created: api::time(&info["created"]).unwrap_or_default(),
        messages,
        bytes: number("bytes"),
        first_seq: number("first_seq"),
        last_seq: number("last_seq"),
        // An empty stream keeps the time of a message that is gone.
        first_at: api::time(&state["first_ts"]).filter(|_| messages > 0),
        last_at: api::time(&state["last_ts"]),
        deleted: number("num_deleted"),
        subjects_seen: Some(number("num_subjects")),
        consumers: number("consumer_count") as u32,
        replicas: replicas(&info["cluster"]),
        backing: config.name.starts_with("KV_") || config.name.starts_with("OBJ_"),
        mirror: info["config"]["mirror"]["name"].as_str().map(str::to_owned),
        sources: info["config"]["sources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|source| source["name"].as_str().map(str::to_owned))
            .collect(),
        config,
    }
}

pub(super) async fn info(nats: &Nats, stream: &str) -> Result<Value> {
    let stream = api::name("stream", stream)?;
    ask(nats, &format!("STREAM.INFO.{stream}"), &json!({})).await
}

fn check(config: &StreamConfig, mirrors: bool) -> Result<()> {
    api::name("stream", &config.name)?;
    for subject in &config.subjects {
        api::subject(subject)?;
    }
    if config.subjects.is_empty() && !mirrors {
        return Err(ApiError::Invalid(
            "A stream needs at least one subject.".into(),
        ));
    }
    Ok(())
}

impl Handle<StreamList> for Backend {
    async fn handle(&self, _: &Caller, op: StreamList) -> Result<StreamPage> {
        let nats = self.js(op.cluster).await?;
        let (all, more) = api::pages(&nats, "STREAM.LIST", "streams").await?;
        let rows = all.iter().map(from_info).collect();
        Ok(StreamPage { rows, more })
    }
}

impl Handle<StreamGet> for Backend {
    async fn handle(&self, _: &Caller, op: StreamGet) -> Result<Stream> {
        let nats = self.js(op.cluster).await?;
        Ok(from_info(&info(&nats, &op.stream).await?))
    }
}

impl Handle<StreamRaw> for Backend {
    async fn handle(&self, _: &Caller, op: StreamRaw) -> Result<String> {
        let nats = self.js(op.cluster).await?;
        let stream = api::name("stream", &op.stream)?;
        let bytes = api::raw(&nats, &format!("STREAM.INFO.{stream}"), &json!({})).await?;
        api::read(&bytes)?;
        Ok(indent(&String::from_utf8_lossy(&bytes)))
    }
}

impl Handle<StreamCreate> for Backend {
    async fn handle(&self, _: &Caller, op: StreamCreate) -> Result<()> {
        check(&op.config, false)?;
        let nats = self.js(op.cluster).await?;
        // NATS answers "created" also for a stream that is there with the same settings.
        match info(&nats, &op.config.name).await {
            Ok(_) => {
                return Err(ApiError::Conflict(format!(
                    "There is a stream {} already.",
                    op.config.name
                )));
            }
            Err(ApiError::NotFound(_)) => {}
            Err(error) => return Err(error),
        }
        let subject = format!("STREAM.CREATE.{}", op.config.name);
        ask(&nats, &subject, &config::new_stream(&op.config)).await?;
        Ok(())
    }
}

impl Handle<StreamUpdate> for Backend {
    async fn handle(&self, _: &Caller, op: StreamUpdate) -> Result<()> {
        let nats = self.js(op.cluster).await?;
        let mut current = info(&nats, &op.config.name).await?;
        let current = current["config"].take();
        let mirrors = current.get("mirror").is_some() || current.get("sources").is_some();
        check(&op.config, mirrors)?;
        let subject = format!("STREAM.UPDATE.{}", op.config.name);
        ask(
            &nats,
            &subject,
            &config::changed_stream(current, &op.config),
        )
        .await?;
        Ok(())
    }
}

impl Handle<StreamDelete> for Backend {
    async fn handle(&self, _: &Caller, op: StreamDelete) -> Result<()> {
        let nats = self.js(op.cluster).await?;
        let stream = api::name("stream", &op.stream)?;
        ask(&nats, &format!("STREAM.DELETE.{stream}"), &json!({})).await?;
        Ok(())
    }
}

impl Handle<StreamPurge> for Backend {
    async fn handle(&self, _: &Caller, op: StreamPurge) -> Result<u64> {
        if op.before.is_some() && op.keep.is_some() {
            return Err(ApiError::Invalid(
                "Purge before a sequence or keep the last ones, not both.".into(),
            ));
        }
        let mut request = serde_json::Map::new();
        if let Some(subject) = &op.subject {
            request.insert("filter".into(), json!(api::subject(subject)?));
        }
        // To NATS a 0 in either place is absent, which would purge everything.
        match (op.before, op.keep) {
            (Some(0), _) => return Ok(0),
            (Some(before), _) => {
                request.insert("seq".into(), json!(before));
            }
            (_, Some(keep)) if keep > 0 => {
                request.insert("keep".into(), json!(keep));
            }
            _ => {}
        }
        let nats = self.js(op.cluster).await?;
        let stream = api::name("stream", &op.stream)?;
        let subject = format!("STREAM.PURGE.{stream}");
        let answer = ask(&nats, &subject, &Value::Object(request)).await?;
        Ok(answer["purged"].as_u64().unwrap_or(0))
    }
}
