//! Argon2id, off the async threads and only a few at a time, for each one takes
//! memory and anybody may ask for one by signing in.

use crate::vault::random;
use crate::{Backend, Result};
use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use relay_api::ApiError;
use std::sync::LazyLock;

/// Hashes at once. Each takes about 19 MiB.
pub(crate) const AT_ONCE: usize = 4;

const SHORTEST: usize = 8;
const LONGEST: usize = 1024;

/// What a password for an unknown name is checked against, so that the answer
/// takes as long as for a known one.
static NOBODY: LazyLock<String> = LazyLock::new(|| hash_now("nobody has this password"));

fn hash_now(password: &str) -> String {
    let salt = SaltString::encode_b64(b"relay-fixed-salt").expect("16 bytes are a salt");
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .expect("the defaults hash")
        .to_string()
}

pub(crate) fn check_new(password: &str) -> Result<()> {
    if password.chars().count() < SHORTEST {
        return Err(ApiError::Invalid(format!(
            "A password needs at least {SHORTEST} characters."
        )));
    }
    if password.len() > LONGEST {
        return Err(ApiError::Invalid("This password is too long.".into()));
    }
    Ok(())
}

impl Backend {
    async fn work<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T> {
        let permit = self
            .hashing
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| ApiError::Internal("hashing has stopped".into()))?;
        tokio::task::spawn_blocking(move || {
            let out = work();
            drop(permit);
            out
        })
        .await
        .map_err(|error| ApiError::Internal(error.to_string()))
    }

    pub(crate) async fn hash_password(&self, password: String) -> Result<String> {
        check_new(&password)?;
        let salt: [u8; 16] = random()?;
        self.work(move || {
            let salt = SaltString::encode_b64(&salt).ok()?;
            let hash = Argon2::default().hash_password(password.as_bytes(), &salt);
            Some(hash.ok()?.to_string())
        })
        .await?
        .ok_or_else(|| ApiError::Internal("the password could not be hashed".into()))
    }

    /// Whether `password` is the one of `hash`. Without a hash it takes as long and
    /// is `false`.
    pub(crate) async fn verify_password(
        &self,
        password: String,
        hash: Option<String>,
    ) -> Result<bool> {
        if password.len() > LONGEST {
            return Ok(false);
        }
        self.work(move || {
            let known = hash.is_some();
            let hash = hash.unwrap_or_else(|| NOBODY.clone());
            let right = PasswordHash::new(&hash).is_ok_and(|hash| {
                Argon2::default()
                    .verify_password(password.as_bytes(), &hash)
                    .is_ok()
            });
            right && known
        })
        .await
    }
}
