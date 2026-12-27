//! Encrypts the secrets of clusters, so that a copy of the database alone gives
//! nobody access to NATS.

use crate::Result;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use relay_api::ApiError;
use std::io::Write as _;
use std::path::Path;

pub(crate) struct Vault(XChaCha20Poly1305);

const NONCE: usize = 24;

impl Vault {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(XChaCha20Poly1305::new(key.into()))
    }

    /// The key in `path`, or a new one that is written there.
    pub fn from_file(path: &Path) -> Result<Self> {
        let failed = |error: std::io::Error| {
            ApiError::Internal(format!("the key file {}: {error}", path.display()))
        };
        match std::fs::read(path) {
            Ok(bytes) => {
                let key = <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| {
                    ApiError::Internal(format!("{} is not a key of Relay", path.display()))
                })?;
                Ok(Self::new(&key))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let key: [u8; 32] = random()?;
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
                let mut file = options.open(path).map_err(failed)?;
                file.write_all(&key)
                    .and_then(|()| file.sync_all())
                    .map_err(failed)?;
                Ok(Self::new(&key))
            }
            Err(error) => Err(failed(error)),
        }
    }

    /// `place` ties the result to where it is kept: it opens nowhere else.
    pub fn seal(&self, place: &str, secret: &[u8]) -> Result<Vec<u8>> {
        let nonce: [u8; NONCE] = random()?;
        let payload = Payload {
            msg: secret,
            aad: place.as_bytes(),
        };
        let sealed = self
            .0
            .encrypt(XNonce::from_slice(&nonce), payload)
            .map_err(|_| ApiError::Internal("a secret could not be encrypted".into()))?;
        Ok([&nonce[..], &sealed].concat())
    }

    pub fn open(&self, place: &str, sealed: &[u8]) -> Result<Vec<u8>> {
        let failed = || {
            ApiError::Internal(
                "The stored secrets cannot be read with this key. Enter them again.".into(),
            )
        };
        let (nonce, sealed) = sealed.split_at_checked(NONCE).ok_or_else(failed)?;
        let payload = Payload {
            msg: sealed,
            aad: place.as_bytes(),
        };
        self.0
            .decrypt(XNonce::from_slice(nonce), payload)
            .map_err(|_| failed())
    }
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes)
        .map_err(|error| ApiError::Internal(format!("no random numbers: {error}")))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_opens_only_in_its_place_and_with_its_key() {
        let vault = Vault::new(&[7; 32]);
        let sealed = vault.seal("cluster/1", b"hunter2").unwrap();
        assert!(!sealed.windows(7).any(|w| w == b"hunter2"));
        assert_eq!(vault.open("cluster/1", &sealed).unwrap(), b"hunter2");
        assert!(vault.open("cluster/2", &sealed).is_err());
        assert!(Vault::new(&[8; 32]).open("cluster/1", &sealed).is_err());
        assert!(vault.open("cluster/1", b"short").is_err());
    }

    #[test]
    fn the_key_file_is_made_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("relay.key");
        let sealed = Vault::from_file(&path).unwrap().seal("a", b"x").unwrap();
        assert_eq!(
            Vault::from_file(&path).unwrap().open("a", &sealed).unwrap(),
            b"x"
        );
        std::fs::write(&path, b"broken").unwrap();
        assert!(
            Vault::from_file(&path).is_err(),
            "a damaged key is not replaced"
        );
    }
}
