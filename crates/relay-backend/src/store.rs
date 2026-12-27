//! The database. SQLite calls block, so they run beside the async work.

use crate::Result;
use crate::schema::{MIGRATIONS, TABLES};
use queria_sqlite::Db;
use relay_api::ApiError;
use std::path::PathBuf;

/// A copy refers to the same database.
#[derive(Clone)]
pub struct Store(Db);

impl Store {
    pub(crate) async fn open(path: PathBuf) -> Result<Self> {
        let db = blocking(move || {
            let db = Db::open(path)?;
            db.migrate(MIGRATIONS)?;
            db.check_schema(TABLES)?;
            Ok(db)
        })
        .await?;
        Ok(Self(db))
    }

    /// Runs `work` with the database, off the async threads.
    pub async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Db) -> queria_sqlite::Result<T> + Send + 'static,
    ) -> Result<T> {
        let db = self.0.clone();
        blocking(move || work(&db)).await
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> queria_sqlite::Result<T> + Send + 'static,
) -> Result<T> {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => {
            tracing::error!(%error, "database");
            Err(ApiError::Internal(
                "Relay's database failed. See its log.".into(),
            ))
        }
        Err(error) => Err(ApiError::Internal(error.to_string())),
    }
}
