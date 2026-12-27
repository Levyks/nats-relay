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
mod read;
pub mod schema;
mod store;
mod vault;

pub use live::{Listener, Tap};
pub use store::Store;

use hub::Hub;
use relay_api::{ApiError, Caller, Listen, Needs};
use std::path::PathBuf;
use std::sync::Arc;
use vault::Vault;

pub type Result<T, E = ApiError> = std::result::Result<T, E>;

/// Where and how a backend runs.
pub struct Config {
    /// Holds the database and, unless `key` is given, the key of the secrets.
    pub data_dir: PathBuf,
    /// 32 bytes that encrypt the secrets of clusters.
    pub key: Option<[u8; 32]>,
}

/// A copy refers to the same backend.
#[derive(Clone)]
pub struct Backend(Arc<Inner>);

#[doc(hidden)]
pub struct Inner {
    pub(crate) store: Store,
    pub(crate) vault: Vault,
    pub(crate) hub: Hub,
    pub(crate) watches: ops::messages::Watches,
    pub(crate) data_dir: PathBuf,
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
            watches: Default::default(),
            data_dir: config.data_dir,
        })))
    }

    /// Answers the question `name`. `who` is what the transport found out, and never
    /// anything a request says about itself.
    pub async fn call(&self, who: &Caller, name: &str, body: &str) -> Result<String> {
        let answer = relay_api::dispatch(self, who, name, body).await;
        if audit::is_noted(name) {
            audit::note(self, who, name, body, answer.as_ref().err()).await;
        }
        answer
    }

    /// Starts to listen. It ends when the [`Listener`] is dropped.
    pub async fn listen(&self, who: &Caller, what: Listen) -> Result<Listener> {
        use relay_api::Gate as _;
        self.allow(who, Listen::NEEDS, Some(what.cluster())).await?;
        live::start(self, who, what).await
    }

    /// Whether `who` may still do what `needs` says. A transport asks again from time
    /// to time while somebody listens, for rights can be taken away.
    pub async fn may_listen(&self, who: &Caller, what: &Listen) -> bool {
        use relay_api::Gate as _;
        self.allow(who, Needs::View, Some(what.cluster()))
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
        let backend = Backend::open(Config { data_dir, key }).await.unwrap();
        (backend, dir)
    }
}
