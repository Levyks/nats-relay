//! Relay's work, the same for the desktop and the server.
//!
//! [`Backend::call`] takes a question by name and as JSON, checks who asks, and
//! answers in JSON. [`Backend::listen`] does the same for what goes on by itself.
//! Each area answers its questions in a file of `ops`.

mod audit;
mod encode;
mod gate;
mod hub;
mod live;
mod ops;
mod password;
mod read;
pub mod schema;
mod sessions;
mod store;
mod vault;

pub use hub::tls;
pub use live::{Listener, Tap};
pub use store::Store;

use hub::Hub;
use relay_api::access::TOKEN_QUESTIONS;
use relay_api::{ApiError, Caller, Code, Listen};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use vault::Vault;

pub type Result<T, E = ApiError> = std::result::Result<T, E>;

/// Where and how a backend runs.
pub struct Config {
    /// Holds the database and, unless `key` is given, the key of the secrets.
    pub data_dir: PathBuf,
    /// 32 bytes that encrypt the secrets of clusters.
    pub key: Option<[u8; 32]>,
    /// Checks the passwords of the users who sign in with LDAP.
    pub ldap: Option<Box<dyn PasswordCheck>>,
}

/// Somebody else who knows passwords. Who the users are and what they may do stays
/// Relay's affair.
pub trait PasswordCheck: Send + Sync {
    /// Whether this is the password of the user of this name, or an error when that
    /// cannot be told now.
    fn check<'a>(
        &'a self,
        name: &'a str,
        password: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<bool>> + Send + 'a>>;
}

/// A copy refers to the same backend.
#[derive(Clone)]
pub struct Backend(Arc<Inner>);

#[doc(hidden)]
pub struct Inner {
    pub(crate) store: Store,
    pub(crate) vault: Vault,
    pub(crate) hub: Hub,
    pub(crate) monitors: ops::monitor::Monitors,
    pub(crate) decode: ops::decode::State,
    pub(crate) watches: ops::messages::Watches,
    pub(crate) failures: audit::Seen,
    pub(crate) reads: audit::Seen,
    /// Bounds the password hashes at work.
    pub(crate) hashing: Arc<tokio::sync::Semaphore>,
    ldap: Option<Box<dyn PasswordCheck>>,
    #[cfg(feature = "testing")]
    idle: std::sync::atomic::AtomicBool,
}

impl std::ops::Deref for Backend {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl Backend {
    /// Opens the database, making it if it is not there. Must run within tokio.
    pub async fn open(config: Config) -> Result<Self> {
        std::fs::create_dir_all(&config.data_dir).map_err(|error| {
            ApiError::Internal(format!(
                "cannot make {}: {error}",
                config.data_dir.display()
            ))
        })?;
        let vault = match config.key {
            Some(key) => Vault::new(&key),
            None => Vault::from_file(&config.data_dir.join("relay.key"))?,
        };
        let store = Store::open(config.data_dir.join("relay.db")).await?;
        Ok(Self(Arc::new(Inner {
            store,
            vault,
            hub: Hub::default(),
            monitors: Default::default(),
            decode: Default::default(),
            watches: Default::default(),
            failures: Default::default(),
            reads: Default::default(),
            hashing: Arc::new(tokio::sync::Semaphore::new(password::AT_ONCE)),
            ldap: config.ldap,
            #[cfg(feature = "testing")]
            idle: Default::default(),
        })))
    }

    /// Answers the question `name`. `who` is what the transport found out, and never
    /// anything a request says about itself.
    pub async fn call(&self, who: &Caller, name: &str, body: &str) -> Result<String> {
        if matches!(who, Caller::Token(..)) && !TOKEN_QUESTIONS.contains(&name) {
            return Err(ApiError::Forbidden(Code::NotForTokens.say()));
        }
        if !audit::is_noted(name) && !audit::is_read_by_token(self, who, name, body) {
            return relay_api::dispatch(self, who, name, body).await;
        }
        // Read before: the cluster may be gone afterwards.
        let cluster = audit::cluster_name(self, body).await;
        let answer = relay_api::dispatch(self, who, name, body).await;
        audit::note(self, who, name, cluster, body, answer.as_ref().err()).await;
        answer
    }

    /// Starts to listen. It ends when the [`Listener`] is dropped.
    pub async fn listen(&self, who: &Caller, what: Listen) -> Result<Listener> {
        use relay_api::Gate as _;
        if matches!(who, Caller::Token(..)) {
            return Err(ApiError::Forbidden(Code::NotForTokens.say()));
        }
        self.allow(who, what.needs(), Some(what.cluster())).await?;
        live::start(self, who, what).await
    }

    /// From now on a listener only starts and then runs until it is ended from
    /// outside, so that a test can see what ends it.
    #[cfg(feature = "testing")]
    pub fn hold_listeners(&self) {
        self.idle.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether `who` may still do what `needs` says. A transport asks again from time
    /// to time while somebody listens, for rights can be taken away.
    pub async fn may_listen(&self, who: &Caller, what: &Listen) -> bool {
        use relay_api::Gate as _;
        self.allow(who, what.needs(), Some(what.cluster()))
            .await
            .is_ok()
    }

    /// The database, for the transport's own needs, such as sessions.
    pub fn store(&self) -> &Store {
        &self.0.store
    }
}

/// Milliseconds since 1970.
pub(crate) fn now() -> relay_api::Time {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    relay_api::Time(since.as_millis() as i64)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A backend of its own, with an empty database.
    pub(crate) async fn backend() -> (Backend, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let key = Some([1; 32]);
        let backend = Backend::open(Config {
            data_dir,
            key,
            ldap: None,
        })
        .await
        .unwrap();
        (backend, dir)
    }
}
