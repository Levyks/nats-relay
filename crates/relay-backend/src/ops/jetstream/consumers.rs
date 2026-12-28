//! Consumers.

use super::api::{self, ask};
use super::{config, streams};
use crate::hub::Nats;
use crate::read::indent;
use crate::{Backend, Result};
use futures_util::{StreamExt, TryStreamExt, stream};
use relay_api::Code;
use relay_api::jetstream::*;
use relay_api::messages::takes;
use relay_api::{ApiError, Caller, ClusterId, Handle, Right, Rights};
use serde_json::{Value, json};

/// How many streams are asked for their consumers at once.
const AT_ONCE: usize = 8;

fn from_info(info: &Value) -> Consumer {
    let config = config::consumer(&info["config"]);
    let number = |key: &str| info[key].as_u64().unwrap_or(0);
    let paused = info["paused"].as_bool().unwrap_or(false);
    let mut config = config;
    // One that NATS named has the name only beside the configuration.
    if config.name.is_empty() {
        config.name = info["name"].as_str().unwrap_or_default().to_owned();
    }
    Consumer {
        stream: info["stream_name"].as_str().unwrap_or_default().to_owned(),
        created: api::time(&info["created"]).unwrap_or_default(),
        pending: number("num_pending"),
        ack_pending: number("num_ack_pending"),
        redelivered: number("num_redelivered"),
        waiting: number("num_waiting"),
        delivered_seq: info["delivered"]["stream_seq"].as_u64().unwrap_or(0),
        ack_floor_seq: info["ack_floor"]["stream_seq"].as_u64().unwrap_or(0),
        last_delivered: api::time(&info["delivered"]["last_active"]),
        last_ack: api::time(&info["ack_floor"]["last_active"]),
        push_bound: info["push_bound"].as_bool().unwrap_or(false),
        paused_until: api::time(&info["config"]["pause_until"]).filter(|_| paused),
        replicas: streams::replicas(&info["cluster"]),
        config,
    }
}

fn subject(verb: &str, stream: &str, consumer: &str) -> Result<String> {
    let stream = api::name("stream", stream)?;
    let consumer = api::name("consumer", consumer)?;
    Ok(format!("CONSUMER.{verb}.{stream}.{consumer}"))
}

async fn info(nats: &Nats, stream: &str, consumer: &str) -> Result<Value> {
    ask(nats, &subject("INFO", stream, consumer)?, &json!({})).await
}

async fn of_stream(nats: &Nats, stream: &str) -> Result<ConsumerPage> {
    let stream = api::name("stream", stream)?;
    let (all, more) = api::pages(nats, &format!("CONSUMER.LIST.{stream}"), "consumers").await?;
    let rows = all.iter().map(from_info).collect();
    Ok(ConsumerPage { rows, more })
}

fn check(config: &ConsumerConfig) -> Result<()> {
    if !config.name.is_empty() {
        api::name("consumer", &config.name)?;
    }
    for filter in &config.filters {
        api::subject(filter)?;
    }
    for subject in [&config.push_to, &config.queue].into_iter().flatten() {
        api::subject(subject)?;
    }
    Ok(())
}

impl Handle<ConsumerList> for Backend {
    async fn handle(&self, _: &Caller, op: ConsumerList) -> Result<ConsumerPage> {
        let nats = self.js(op.cluster).await?;
        if let Some(stream) = &op.stream {
            return of_stream(&nats, stream).await;
        }
        let (streams, mut more) = api::pages(&nats, "STREAM.LIST", "streams").await?;
        let names: Vec<String> = streams
            .iter()
            .filter(|s| s["state"]["consumer_count"].as_u64() != Some(0))
            .filter_map(|s| s["config"]["name"].as_str().map(str::to_owned))
            .collect();
        let nats = &nats;
        let lists = stream::iter(names)
            .map(|name| async move {
                match of_stream(nats, &name).await {
                    // Deleted since the streams were listed.
                    Err(ApiError::NotFound(_)) => Ok(ConsumerPage::default()),
                    other => other,
                }
            })
            .buffered(AT_ONCE);
        let mut rows = Vec::new();
        let mut lists = std::pin::pin!(lists);
        while let Some(list) = lists.try_next().await? {
            more |= list.more;
            rows.extend(list.rows);
            if rows.len() >= api::MOST_LISTED {
                // Full: whatever another stream still has is left out.
                more |= rows.len() > api::MOST_LISTED || lists.try_next().await?.is_some();
                rows.truncate(api::MOST_LISTED);
                break;
            }
        }
        Ok(ConsumerPage { rows, more })
    }
}

impl Handle<ConsumerGet> for Backend {
    async fn handle(&self, _: &Caller, op: ConsumerGet) -> Result<Consumer> {
        let nats = self.js(op.cluster).await?;
        Ok(from_info(&info(&nats, &op.stream, &op.consumer).await?))
    }
}

impl Handle<ConsumerRaw> for Backend {
    async fn handle(&self, _: &Caller, op: ConsumerRaw) -> Result<String> {
        let nats = self.js(op.cluster).await?;
        let subject = subject("INFO", &op.stream, &op.consumer)?;
        let bytes = api::raw(&nats, &subject, &json!({})).await?;
        api::read(&bytes)?;
        Ok(indent(&String::from_utf8_lossy(&bytes)))
    }
}

impl Backend {
    /// A push consumer has NATS publish what is stored on a subject of its choice, so it
    /// takes the same rights as publishing there.
    async fn may_push(
        &self,
        who: &Caller,
        cluster: ClusterId,
        config: &ConsumerConfig,
    ) -> Result<()> {
        let Some(subject) = config.push_to.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let rights = takes(subject, &[]).and(Rights::of(&[Right::Publish]));
        self.allow_all(who, rights, cluster).await
    }
}

impl Handle<ConsumerCreate> for Backend {
    async fn handle(&self, who: &Caller, op: ConsumerCreate) -> Result<()> {
        check(&op.config)?;
        self.may_push(who, op.cluster, &op.config).await?;
        let stream = api::name("stream", &op.stream)?;
        let nats = self.js(op.cluster).await?;
        let raw = config::new_consumer(&op.config)?;
        let subject = if op.config.name.is_empty() {
            format!("CONSUMER.CREATE.{stream}")
        } else {
            // Servers before 2.10 take no notice of "create" and would change one.
            if info(&nats, stream, &op.config.name).await.is_ok() {
                return Err(ApiError::Conflict(
                    Code::ConsumerExists.with(&[&op.config.name]),
                ));
            }
            subject("CREATE", stream, &op.config.name)?
        };
        let request = json!({ "stream_name": stream, "config": raw, "action": "create" });
        ask(&nats, &subject, &request).await?;
        Ok(())
    }
}

impl Handle<ConsumerUpdate> for Backend {
    async fn handle(&self, who: &Caller, op: ConsumerUpdate) -> Result<()> {
        check(&op.config)?;
        self.may_push(who, op.cluster, &op.config).await?;
        let nats = self.js(op.cluster).await?;
        let mut current = info(&nats, &op.stream, &op.config.name).await?;
        let raw = config::changed_consumer(current["config"].take(), &op.config)?;
        let subject = subject("CREATE", &op.stream, &op.config.name)?;
        let request = json!({ "stream_name": op.stream, "config": raw, "action": "update" });
        ask(&nats, &subject, &request).await?;
        Ok(())
    }
}

impl Handle<ConsumerDelete> for Backend {
    async fn handle(&self, _: &Caller, op: ConsumerDelete) -> Result<()> {
        let nats = self.js(op.cluster).await?;
        let subject = subject("DELETE", &op.stream, &op.consumer)?;
        ask(&nats, &subject, &json!({})).await?;
        Ok(())
    }
}

impl Handle<ConsumerPause> for Backend {
    async fn handle(&self, _: &Caller, op: ConsumerPause) -> Result<()> {
        let nats = self.js(op.cluster).await?;
        let version = nats.client.server_info().version;
        if !api::at_least(&version, 2, 11) {
            return Err(ApiError::Unavailable(format!(
                "Pausing a consumer needs NATS 2.11 or later. This server is {version}."
            )));
        }
        let request = match op.until {
            Some(until) => json!({ "pause_until": api::rfc3339(until)? }),
            None => json!({}),
        };
        let subject = subject("PAUSE", &op.stream, &op.consumer)?;
        ask(&nats, &subject, &request).await?;
        Ok(())
    }
}
