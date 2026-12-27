//! The clusters Relay knows: who sees them, how they are reached, and what their
//! credentials allow.

use crate::gate::{level_name, level_of};
use crate::hub::{Nats, PATIENCE, part};
use crate::schema::{Cluster as Row, Grant, clusters, grants};
use crate::{Backend, Result, now};
use queria_sqlite::prelude::*;
use relay_api::clusters::*;
use relay_api::{ApiError, Caller, Handle, Level, UserId};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// Clusters that one installation keeps.
const MOST: i64 = 500;
const ADDRESSES: usize = 16;
const SECRET: usize = 64 * 1024;
const CA: usize = 256 * 1024;

fn invalid(text: &str) -> ApiError {
    ApiError::Invalid(text.into())
}

fn unknown() -> ApiError {
    ApiError::NotFound("There is no such cluster.".into())
}

/// An address must not carry a password: it is stored and shown as it is.
fn has_user(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?', '#'])
        .next()
        .unwrap_or(rest)
        .contains('@')
}

fn trimmed(urls: &[String]) -> Vec<String> {
    urls.iter()
        .map(|url| url.trim().to_owned())
        .filter(|url| !url.is_empty())
        .collect()
}

/// Cleans what was entered and refuses what makes no sense.
fn checked(mut config: ClusterConfig) -> Result<ClusterConfig> {
    config.name = config.name.trim().to_owned();
    if config.name.is_empty() || config.name.chars().count() > 80 {
        return Err(invalid("A cluster needs a name of up to 80 characters."));
    }
    config.urls = trimmed(&config.urls);
    config.monitoring = trimmed(&config.monitoring);
    config.js_domain = config
        .js_domain
        .map(|d| d.trim().to_owned())
        .filter(|d| !d.is_empty());
    config.tls_ca = config.tls_ca.filter(|ca| !ca.trim().is_empty());
    if config.urls.is_empty() {
        return Err(invalid("Enter at least one address."));
    }
    if config.urls.len() > ADDRESSES || config.monitoring.len() > ADDRESSES {
        return Err(invalid("There are too many addresses."));
    }
    let all = config.urls.iter().chain(&config.monitoring);
    if all.clone().any(|url| url.len() > 500 || has_user(url)) {
        return Err(invalid(
            "An address must not contain a user or a password. Enter them under Authentication.",
        ));
    }
    if config
        .urls
        .iter()
        .any(|url| url.parse::<async_nats::ServerAddr>().is_err())
    {
        return Err(invalid("An address looks like nats://host:4222."));
    }
    if config
        .monitoring
        .iter()
        .any(|url| !url.starts_with("http://") && !url.starts_with("https://"))
    {
        return Err(invalid("A monitoring address looks like http://host:8222."));
    }
    if config.tls_ca.as_ref().is_some_and(|ca| ca.len() > CA) {
        return Err(invalid("These certificates are too large."));
    }
    for auth in [&config.auth, &config.system] {
        let (user, secret) = match auth {
            Auth::None => continue,
            Auth::Password { user, password } => (Some(user), password),
            Auth::Token { token } => (None, token),
            Auth::Credentials { file } => (None, file),
            Auth::NKey { seed } => (None, seed),
        };
        if user.is_some_and(|user| user.is_empty() || user.len() > 500) {
            return Err(invalid("Enter the user name."));
        }
        if let Secret::New(text) = secret
            && (text.is_empty() || text.len() > SECRET)
        {
            return Err(invalid("Enter the secret. It was empty or far too long."));
        }
    }
    Ok(config)
}

fn kept(auth: &Auth) -> bool {
    matches!(
        auth,
        Auth::Password {
            password: Secret::Kept,
            ..
        } | Auth::Token {
            token: Secret::Kept
        } | Auth::Credentials { file: Secret::Kept }
            | Auth::NKey { seed: Secret::Kept }
    )
}

impl Backend {
    /// Fills what `config` keeps with what is stored for `row`. It is refused when
    /// the secret would go somewhere it did not go before, or be used as another
    /// kind of secret.
    fn with_stored(&self, mut config: ClusterConfig, row: &Row) -> Result<ClusterConfig> {
        if !kept(&config.auth) && !kept(&config.system) {
            return Ok(config);
        }
        let stored: ClusterConfig = serde_json::from_str(&row.config)
            .map_err(|error| ApiError::Internal(error.to_string()))?;
        let same_places = {
            let sorted = |urls: &[String]| {
                let mut urls = trimmed(urls);
                urls.sort();
                urls.dedup();
                urls
            };
            sorted(&stored.urls) == sorted(&config.urls) && stored.tls_ca == config.tls_ca
        };
        let same_kind = [
            (&config.auth, &stored.auth),
            (&config.system, &stored.system),
        ]
        .iter()
        .all(|(new, old)| {
            !kept(new) || std::mem::discriminant(*new) == std::mem::discriminant(*old)
        });
        if !same_places {
            return Err(invalid(
                "The addresses or the TLS settings changed. Enter the secrets again.",
            ));
        }
        if !same_kind {
            return Err(invalid("The kind of sign-in changed. Enter the secret."));
        }
        let whole = self.whole_config(row)?;
        let (_, secrets) = part(whole);
        crate::hub::join(&mut config, secrets);
        Ok(config)
    }

    /// What the connection turned out to allow.
    async fn abilities(&self, nats: &Nats) -> Abilities {
        let mut notes = Vec::new();
        let jetstream = match nats.js.query_account().await {
            Ok(_) => true,
            Err(error) => {
                notes.push(format!("JetStream is not available: {error}"));
                false
            }
        };
        let system = match (&nats.config.system, &nats.system) {
            (Auth::None, _) => {
                notes.push(
                    "No system account: figures of the whole cluster are not available.".into(),
                );
                false
            }
            (_, None) => {
                notes.push("The system account could not connect.".into());
                false
            }
            (_, Some(client)) => {
                let ping = client.request("$SYS.REQ.SERVER.PING", "".into());
                match tokio::time::timeout(PATIENCE, ping).await {
                    Ok(Ok(_)) => true,
                    _ => {
                        notes.push(
                            "The system account got no answer. Is it really the system account?"
                                .into(),
                        );
                        false
                    }
                }
            }
        };
        let monitoring = if nats.config.monitoring.is_empty() {
            notes.push("No monitoring addresses.".into());
            false
        } else {
            let mut answered = false;
            for url in &nats.config.monitoring {
                match probe(url).await {
                    Ok(()) => answered = true,
                    Err(why) => notes.push(format!("{url}: {why}")),
                }
            }
            answered
        };
        Abilities {
            jetstream,
            system,
            monitoring,
            notes,
        }
    }
}

/// Whether a monitoring address answers `/varz`.
async fn probe(url: &str) -> Result<(), &'static str> {
    let Some(rest) = url.strip_prefix("http://") else {
        return Err("an https address is not tried here");
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let address = match host.rsplit_once(':') {
        Some((_, port)) if port.parse::<u16>().is_ok() => host.to_owned(),
        _ => format!("{host}:80"),
    };
    let path = match path.trim_end_matches('/') {
        "" => "/varz".to_owned(),
        under => format!("/{under}/varz"),
    };
    if path.contains(char::is_whitespace) || host.contains(char::is_whitespace) {
        return Err("this is not an address");
    }
    let ask = async {
        let mut stream = tokio::net::TcpStream::connect(address).await.ok()?;
        let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut head = [0; 12];
        stream.read_exact(&mut head).await.ok()?;
        Some(head)
    };
    match tokio::time::timeout(PATIENCE, ask).await {
        Ok(Some(head)) if head.ends_with(b" 200") => Ok(()),
        Ok(Some(_)) => Err("it did not answer /varz"),
        _ => Err("no answer"),
    }
}

fn shown(row: &Row, level: Level, link: Link) -> Cluster {
    Cluster {
        id: ClusterId(row.id),
        name: row.name.clone(),
        production: row.production,
        read_only: row.read_only,
        level,
        link,
    }
}

impl Handle<ClusterList> for Backend {
    #[queries]
    async fn handle(&self, who: &Caller, _: ClusterList) -> Result<Vec<Cluster>> {
        let standing = self.standing(who).await?;
        let limited = match (&standing, who) {
            (Some(standing), Caller::User(UserId(id))) if !standing.admin => Some(*id),
            _ => None,
        };
        let (rows, granted) = self
            .store
            .run(move |db| {
                let rows = clusters().filter(|c| c.id > 0).to_vec(db)?;
                let granted = match limited {
                    Some(user) => Some(grants().filter(|g| g.user_id == user).to_vec(db)?),
                    None => None,
                };
                Ok((rows, granted))
            })
            .await?;
        let mut list: Vec<Cluster> = rows
            .iter()
            .filter_map(|row| {
                let level = match &granted {
                    None => Level::Manage,
                    Some(granted) => {
                        level_of(&granted.iter().find(|g| g.cluster_id == row.id)?.level)?
                    }
                };
                Some(shown(row, level, self.hub.link(ClusterId(row.id))))
            })
            .collect();
        list.sort_by_key(|c| c.name.to_lowercase());
        Ok(list)
    }
}

impl Handle<ClusterGet> for Backend {
    async fn handle(&self, who: &Caller, op: ClusterGet) -> Result<Cluster> {
        let (level, _) = self.level(who, op.cluster).await?;
        let row = self.cluster_row(op.cluster).await?;
        Ok(shown(&row, level, self.hub.link(op.cluster)))
    }
}

impl Handle<ClusterConfigGet> for Backend {
    async fn handle(&self, _: &Caller, op: ClusterConfigGet) -> Result<ClusterConfig> {
        let row = self.cluster_row(op.cluster).await?;
        let config: ClusterConfig = serde_json::from_str(&row.config)
            .map_err(|error| ApiError::Internal(error.to_string()))?;
        // The stored text holds none, and this makes sure of it.
        Ok(part(config).0)
    }
}

fn taken() -> ApiError {
    ApiError::Conflict("Another cluster has this name.".into())
}

impl Handle<ClusterAdd> for Backend {
    #[queries]
    async fn handle(&self, who: &Caller, op: ClusterAdd) -> Result<ClusterId> {
        if let Some(standing) = self.standing(who).await?
            && !standing.can_add_clusters
        {
            return Err(ApiError::Forbidden("You may not add clusters.".into()));
        }
        let config = checked(op.config)?;
        if kept(&config.auth) || kept(&config.system) {
            return Err(invalid("Enter the secret."));
        }
        let (shown, secrets) = part(config);
        let text =
            serde_json::to_string(&shown).map_err(|error| ApiError::Internal(error.to_string()))?;
        let creator = match who {
            Caller::User(UserId(id)) => Some(*id),
            _ => None,
        };
        let created_ms = now().0;
        let backend = self.clone();
        self.store
            .run(move |db| {
                db.write(|tx| {
                    let name = shown.name.clone();
                    if clusters().filter(|c| c.name == name).exists(tx)? {
                        return Ok(Err(taken()));
                    }
                    if clusters().filter(|c| c.id > 0).count(tx)? >= MOST {
                        return Ok(Err(invalid("There are too many clusters.")));
                    }
                    let id = insert!(Row {
                        name: shown.name.clone(),
                        config: text.clone(),
                        secrets: None,
                        production: shown.production,
                        read_only: shown.read_only,
                        created_ms
                    })
                    .id(tx)?;
                    // The seal is bound to the id, which exists only now.
                    let sealed = match backend.seal(ClusterId(id), &secrets) {
                        Ok(sealed) => sealed,
                        Err(error) => return Ok(Err(error)),
                    };
                    clusters()
                        .filter(|c| c.id == id)
                        .update(tx, |c| [c.secrets.set(Some(sealed.clone()))])?;
                    if let Some(user_id) = creator {
                        insert!(Grant {
                            user_id,
                            cluster_id: id,
                            level: level_name(Level::Manage)
                        })
                        .run(tx)?;
                    }
                    Ok(Ok(ClusterId(id)))
                })
            })
            .await?
    }
}

impl Handle<ClusterChange> for Backend {
    #[queries]
    async fn handle(&self, _: &Caller, op: ClusterChange) -> Result<()> {
        let row = self.cluster_row(op.cluster).await?;
        let config = self.with_stored(checked(op.config)?, &row)?;
        let (shown, secrets) = part(config);
        let text =
            serde_json::to_string(&shown).map_err(|error| ApiError::Internal(error.to_string()))?;
        let sealed = self.seal(op.cluster, &secrets)?;
        let id = op.cluster.0;
        let old = row.config;
        self.store
            .run(move |db| {
                db.write(|tx| {
                    let name = shown.name.clone();
                    if clusters()
                        .filter(|c| c.name == name && c.id != id)
                        .exists(tx)?
                    {
                        return Ok(Err(taken()));
                    }
                    let Some(now) = clusters().filter(|c| c.id == id).optional(tx)? else {
                        return Ok(Err(unknown()));
                    };
                    // What was kept was compared with `old`.
                    if now.config != old {
                        return Ok(Err(ApiError::Conflict(
                            "Somebody else changed this cluster. Look again.".into(),
                        )));
                    }
                    clusters().filter(|c| c.id == id).update(tx, |c| {
                        [
                            c.name.set(shown.name.clone()),
                            c.config.set(text.clone()),
                            c.secrets.set(Some(sealed.clone())),
                            c.production.set(shown.production),
                            c.read_only.set(shown.read_only),
                        ]
                    })?;
                    Ok(Ok(()))
                })
            })
            .await??;
        self.hub.forget(op.cluster);
        Ok(())
    }
}

impl Handle<ClusterForget> for Backend {
    #[queries]
    async fn handle(&self, _: &Caller, op: ClusterForget) -> Result<()> {
        let id = op.cluster.0;
        // Grants, schemas, profiles and drafts go with the row. NATS is not asked.
        self.store
            .run(move |db| {
                clusters().filter(|c| c.id == id).delete(db)?;
                Ok(())
            })
            .await?;
        self.hub.forget(op.cluster);
        Ok(())
    }
}

impl Handle<ClusterTest> for Backend {
    async fn handle(&self, who: &Caller, op: ClusterTest) -> Result<TestResult> {
        let row = match op.like {
            Some(cluster) => {
                let (level, _) = self.level(who, cluster).await?;
                if level < Level::Manage {
                    return Err(ApiError::Forbidden(
                        "You may not manage this cluster.".into(),
                    ));
                }
                Some(self.cluster_row(cluster).await?)
            }
            None => {
                if let Some(standing) = self.standing(who).await?
                    && !standing.can_add_clusters
                {
                    return Err(ApiError::Forbidden("You may not add clusters.".into()));
                }
                None
            }
        };
        let mut config = checked(op.config)?;
        match &row {
            Some(row) => config = self.with_stored(config, row)?,
            None if kept(&config.auth) || kept(&config.system) => {
                return Err(invalid("Enter the secret."));
            }
            None => {}
        }
        let nats = self.connect(ClusterId(0), config).await?;
        let started = Instant::now();
        // Any account may ask who it is; what it hears does not matter here.
        let ask = nats.client.request("$SYS.REQ.USER.INFO", "".into());
        let answered = tokio::time::timeout(Duration::from_secs(1), ask).await;
        let rtt_us = match answered {
            Ok(_) => u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
            Err(_) => 0,
        };
        let info = nats.client.server_info();
        let abilities = self.abilities(&nats).await;
        nats.close().await;
        Ok(TestResult {
            server: info.server_name,
            version: info.version,
            rtt_us,
            abilities,
        })
    }
}

impl Handle<ClusterAbilities> for Backend {
    async fn handle(&self, _: &Caller, op: ClusterAbilities) -> Result<Abilities> {
        let nats = self.nats(op.cluster).await?;
        Ok(self.abilities(&nats).await)
    }
}
