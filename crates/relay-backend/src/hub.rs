//! The connections to NATS, one for each cluster, made when first needed.

use crate::schema::{Cluster, clusters};
use crate::{Backend, Result, now};
use async_nats::rustls::pki_types::CertificateDer;
use async_nats::rustls::pki_types::pem::PemObject as _;
use async_nats::{Client, ConnectOptions, Event, jetstream, rustls};
use queria_sqlite::prelude::queries;
use relay_api::Code;
use relay_api::clusters::{Auth, ClusterConfig, Link, Secret};
use relay_api::{ApiError, ClusterId, Time};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{OnceCell, broadcast, watch};

/// How long to wait for a connection, and for most answers.
pub(crate) const PATIENCE: Duration = Duration::from_secs(5);

/// A cluster in use.
pub(crate) struct Nats {
    pub client: Client,
    pub js: jetstream::Context,
    /// With the system account, if there is one.
    pub system: Option<Client>,
    /// Without secrets.
    pub config: ClusterConfig,
    link: Arc<Mutex<Link>>,
    /// The last thing the server refused this connection for lack of permission.
    pub refused: watch::Receiver<String>,
}

impl Nats {
    pub fn link(&self) -> Link {
        let mut link = self.link.lock().unwrap();
        // After a reconnect the name of the server is not known until asked for.
        if let Link::Connected {
            server, version, ..
        } = &mut *link
            && server.is_empty()
        {
            let info = self.client.server_info();
            *server = info.server_name;
            *version = info.version;
        }
        link.clone()
    }

    /// Ends the subscriptions and the connections, for one that is let go of.
    pub async fn close(&self) {
        let _ = self.client.drain().await;
        if let Some(system) = &self.system {
            let _ = system.drain().await;
        }
    }
}

type Slot = Arc<OnceCell<Arc<Nats>>>;

pub(crate) struct Hub {
    slots: Mutex<HashMap<ClusterId, Slot>>,
    /// Why the last attempt to connect failed, and since when.
    failed: Mutex<HashMap<ClusterId, (Time, String)>>,
    /// The clusters that were let go of, for those who listen to them.
    changed: broadcast::Sender<ClusterId>,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            slots: Mutex::default(),
            failed: Mutex::default(),
            changed: broadcast::channel(64).0,
        }
    }
}

impl Hub {
    fn slot(&self, id: ClusterId) -> Slot {
        self.slots.lock().unwrap().entry(id).or_default().clone()
    }

    /// Tells which clusters were changed or forgotten from now on.
    pub fn changes(&self) -> broadcast::Receiver<ClusterId> {
        self.changed.subscribe()
    }

    /// Lets go of a connection, after its configuration changed. The next question
    /// connects anew.
    pub fn forget(&self, id: ClusterId) {
        let slot = self.slots.lock().unwrap().remove(&id);
        self.failed.lock().unwrap().remove(&id);
        if let Some(nats) = slot.and_then(|slot| slot.get().cloned()) {
            tokio::spawn(async move { nats.close().await });
        }
        // Nobody may be listening.
        let _ = self.changed.send(id);
    }

    /// The state of the connection, without making one.
    pub fn link(&self, id: ClusterId) -> Link {
        let slot = self.slots.lock().unwrap().get(&id).cloned();
        let failed = self.failed.lock().unwrap().get(&id).cloned();
        match (slot.as_ref().map(|slot| slot.get()), failed) {
            (Some(Some(nats)), _) => nats.link(),
            (_, Some((since, error))) => Link::Lost { since, error },
            (None, None) => Link::Idle,
            (Some(None), None) => Link::Connecting,
        }
    }
}

/// The name under which the secrets of a cluster are sealed.
fn place(id: ClusterId) -> String {
    format!("cluster/{}", id.0)
}

/// `config` apart: what may be shown, and the secrets.
pub(crate) fn part(mut config: ClusterConfig) -> (ClusterConfig, [Vec<Secret>; 2]) {
    let secrets = [&mut config.auth, &mut config.system]
        .map(|auth| secrets_of(auth).into_iter().map(std::mem::take).collect());
    (config, secrets)
}

fn secrets_of(auth: &mut Auth) -> Vec<&mut Secret> {
    match auth {
        Auth::None => Vec::new(),
        Auth::Password { password, .. } => vec![password],
        Auth::Token { token } => vec![token],
        Auth::Credentials { file } => vec![file],
        Auth::NKey { seed } => vec![seed],
    }
}

/// Puts `stored` back in the places that say `Kept`.
pub(crate) fn join(config: &mut ClusterConfig, stored: [Vec<Secret>; 2]) {
    for (auth, stored) in [&mut config.auth, &mut config.system]
        .into_iter()
        .zip(stored)
    {
        for (secret, stored) in secrets_of(auth).into_iter().zip(stored) {
            if *secret == Secret::Kept {
                *secret = stored;
            }
        }
    }
}

impl Backend {
    /// The secrets of a cluster, ready to be stored.
    pub(crate) fn seal(&self, id: ClusterId, secrets: &[Vec<Secret>; 2]) -> Result<Vec<u8>> {
        let text =
            serde_json::to_vec(secrets).map_err(|error| ApiError::Internal(error.to_string()))?;
        self.vault.seal(&place(id), &text)
    }

    /// The configuration of a cluster with its secrets. For the backend only.
    pub(crate) fn whole_config(&self, row: &Cluster) -> Result<ClusterConfig> {
        let broken = |error: serde_json::Error| ApiError::Internal(error.to_string());
        let mut config: ClusterConfig = serde_json::from_str(&row.config).map_err(broken)?;
        if let Some(sealed) = &row.secrets {
            let text = self.vault.open(&place(ClusterId(row.id)), sealed)?;
            join(&mut config, serde_json::from_slice(&text).map_err(broken)?);
        }
        Ok(config)
    }

    #[queries]
    pub(crate) async fn cluster_row(&self, id: ClusterId) -> Result<Cluster> {
        self.store
            .run(move |db| clusters().filter(|c| c.id == id.0).optional(db))
            .await?
            .ok_or_else(|| ApiError::NotFound(Code::NoCluster.say()))
    }

    /// The connection to a cluster, made now if there is none. Many may ask at once.
    pub(crate) async fn nats(&self, id: ClusterId) -> Result<Arc<Nats>> {
        let slot = self.hub.slot(id);
        let made = slot.get_or_try_init(|| async {
            let row = self.cluster_row(id).await?;
            let config = self.whole_config(&row)?;
            let connected = self.connect(id, config).await;
            let mut failed = self.hub.failed.lock().unwrap();
            match &connected {
                Ok(_) => drop(failed.remove(&id)),
                Err(error) => {
                    let since = failed.get(&id).map_or_else(now, |(since, _)| *since);
                    failed.insert(id, (since, error.to_string()));
                }
            }
            drop(failed);
            Ok::<_, ApiError>(Arc::new(connected?))
        });
        made.await.cloned()
    }

    /// Connects with a configuration that has its secrets.
    pub(crate) async fn connect(&self, id: ClusterId, config: ClusterConfig) -> Result<Nats> {
        let link = Arc::new(Mutex::new(Link::Connecting));
        let (refuse, refused) = watch::channel(String::new());
        let client = dial(&config, &config.auth, link.clone(), refuse).await?;
        let system = match &config.system {
            Auth::None => None,
            auth => match dial(
                &config,
                auth,
                Arc::new(Mutex::new(Link::Connecting)),
                watch::channel(String::new()).0,
            )
            .await
            {
                Ok(client) => Some(client),
                Err(error) => {
                    tracing::warn!(cluster = id.0, %error, "the system account");
                    None
                }
            },
        };
        let info = client.server_info();
        *link.lock().unwrap() = Link::Connected {
            server: info.server_name,
            version: info.version,
            rtt_us: None,
        };
        let mut js = match &config.js_domain {
            Some(domain) => jetstream::with_domain(client.clone(), domain),
            None => jetstream::new(client.clone()),
        };
        js.set_timeout(PATIENCE);
        let (config, _) = part(config);
        Ok(Nats {
            client,
            js,
            system,
            config,
            link,
            refused,
        })
    }
}

async fn dial(
    config: &ClusterConfig,
    auth: &Auth,
    link: Arc<Mutex<Link>>,
    refused: watch::Sender<String>,
) -> Result<Client> {
    let invalid = |what: &str| ApiError::Invalid(what.to_owned());
    let secret = |secret: &Secret| match secret {
        Secret::New(text) => Ok(text.clone()),
        Secret::Kept => Err(invalid(
            "The stored secret of this cluster is missing. Enter it again.",
        )),
    };
    let mut options = match auth {
        Auth::None => ConnectOptions::new(),
        Auth::Password { user, password } => {
            ConnectOptions::with_user_and_password(user.clone(), secret(password)?)
        }
        Auth::Token { token } => ConnectOptions::with_token(secret(token)?),
        Auth::NKey { seed } => ConnectOptions::with_nkey(secret(seed)?),
        Auth::Credentials { file } => ConnectOptions::with_credentials(&secret(file)?)
            .map_err(|_| invalid("This is not the text of a .creds file."))?,
    };
    options = options
        .name("Relay")
        .connection_timeout(PATIENCE)
        .request_timeout(Some(PATIENCE))
        .event_callback(move |event| {
            let link = link.clone();
            let refused = refused.clone();
            async move { follow(&link, &refused, event) }
        });
    if let Some(pem) = &config.tls_ca {
        options = options.tls_client_config(tls(Some(pem))?);
    }
    let urls: Vec<async_nats::ServerAddr> = config
        .urls
        .iter()
        .map(|url| url.trim().parse())
        .collect::<Result<_, _>>()
        .map_err(|_| invalid(&Code::AddressForm.say()))?;
    if urls.is_empty() {
        return Err(invalid(&Code::EnterAddress.say()));
    }
    // The client waits for each address in turn; nobody waits longer than this.
    let dialled = tokio::time::timeout(PATIENCE * 2, options.connect(urls)).await;
    match dialled {
        Ok(Ok(client)) => Ok(client),
        Ok(Err(error)) => Err(ApiError::Offline(Code::CannotConnect.with(&[&error]))),
        Err(_) => Err(ApiError::Offline(Code::ConnectTimeout.say())),
    }
}

/// Trusts the authorities of the system, and those in `pem`.
// rustls deprecates its ring provider, which is the one that async-nats is built with.
#[allow(deprecated)]
pub fn tls(pem: Option<&str>) -> Result<rustls::ClientConfig> {
    let invalid = || ApiError::Invalid("These are not certificates in PEM form.".into());
    let own: Vec<CertificateDer<'_>> =
        CertificateDer::pem_slice_iter(pem.unwrap_or_default().as_bytes())
            .collect::<Result<_, _>>()
            .map_err(|_| invalid())?;
    if pem.is_some() && own.is_empty() {
        return Err(invalid());
    }
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    for certificate in own {
        roots.add(certificate).map_err(|_| invalid())?;
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| ApiError::Internal(error.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

fn follow(link: &Mutex<Link>, refused: &watch::Sender<String>, event: Event) {
    let mut link = link.lock().unwrap();
    match event {
        Event::Connected => {
            if let Link::Lost { .. } = *link {
                // The name of the server is asked for again by the next status.
                *link = Link::Connected {
                    server: String::new(),
                    version: String::new(),
                    rtt_us: None,
                };
            }
        }
        Event::Disconnected | Event::Closed => {
            if !matches!(*link, Link::Lost { .. }) {
                *link = Link::Lost {
                    since: now(),
                    error: Code::ConnectionLost.say(),
                };
            }
        }
        Event::ServerError(error) if error.to_string().contains("Permissions Violation") => {
            tracing::debug!(%error, "nats");
            refused.send_replace(error.to_string());
        }
        other => tracing::debug!(%other, "nats"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ClusterConfig {
        ClusterConfig {
            name: "prod".into(),
            auth: Auth::Password {
                user: "ann".into(),
                password: Secret::New("hunter2".into()),
            },
            system: Auth::Token {
                token: Secret::New("t0ken".into()),
            },
            ..ClusterConfig::default()
        }
    }

    #[test]
    fn secrets_come_out_and_go_back_in() {
        let (shown, secrets) = part(config());
        let text = serde_json::to_string(&shown).unwrap();
        assert!(
            !text.contains("hunter2") && !text.contains("t0ken"),
            "{text}"
        );
        let mut again = shown;
        join(&mut again, secrets);
        assert_eq!(again, config());
    }

    #[test]
    fn a_new_secret_wins_over_the_stored_one() {
        let (_, stored) = part(config());
        let mut changed = config();
        changed.auth = Auth::Password {
            user: "ann".into(),
            password: Secret::New("better".into()),
        };
        join(&mut changed, stored);
        let Auth::Password { password, .. } = changed.auth else {
            panic!()
        };
        assert_eq!(password, Secret::New("better".into()));
    }
}
