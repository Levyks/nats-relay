//! Signing in, for the server. A session is a random token that only its owner
//! holds: the database keeps its SHA-256.

use crate::schema::{Session, User, sessions, users};
use crate::vault::random;
use crate::{Backend, Result, audit, now};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use queria_sqlite::prelude::*;
use relay_api::Code;
use relay_api::{ApiError, Caller, UserId};
use sha2::{Digest, Sha256};

pub(crate) const DAY: i64 = 24 * 60 * 60 * 1000;
/// A session that is not used for this long is over.
const IDLE: i64 = 30 * DAY;
/// And it is over after this long whatever happens.
const LIFE: i64 = 90 * DAY;
/// How often `seen_ms` is written at most.
const SEEN_EVERY: i64 = 60 * 1000;
/// Sessions of one user that are kept; older ones end.
const MOST: usize = 32;

/// The name of the first user.
const ADMIN: &str = "admin";

pub(crate) fn hash_of(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn over(created_ms: i64, seen_ms: i64, now: i64) -> bool {
    now - seen_ms >= IDLE || now - created_ms >= LIFE
}

#[queries]
impl Backend {
    /// Checks a name and a password and makes a session: the token for the cookie.
    /// The answer to a wrong name and to a wrong password is the same, and takes as
    /// long, but for users of LDAP, where it takes as long as the directory does.
    pub async fn sign_in(&self, name: &str, password: &str) -> Result<String> {
        let wrong = || ApiError::Forbidden(Code::WrongPassword.say());
        let name = name.trim().to_owned();
        let user = self
            .store
            .run(move |db| users().filter(|u| u.name == name).optional(db))
            .await?;
        let right = match &user {
            // A directory says yes to an empty password without checking anything.
            Some(user) if user.ldap && !user.disabled && !password.is_empty() => match &self.ldap {
                Some(ldap) => ldap.check(&user.name, password).await?,
                None => {
                    tracing::warn!(name = %user.name, "signs in with LDAP, which is not set up");
                    false
                }
            },
            _ => {
                let hash = user.as_ref().map(|u| u.password.clone());
                let hash = hash.filter(|hash| !hash.is_empty());
                self.verify_password(password.to_owned(), hash).await?
            }
        };
        match user {
            Some(user) if right && !user.disabled => self.new_session(UserId(user.id)).await,
            _ => Err(wrong()),
        }
    }

    /// A new session of a user who proved who they are.
    pub async fn new_session(&self, user: UserId) -> Result<String> {
        let token = URL_SAFE_NO_PAD.encode(random::<32>()?);
        let (token_hash, user_id, at) = (hash_of(&token), user.0, now().0);
        self.store
            .run(move |db| {
                db.write(|tx| {
                    sessions()
                        .filter(|s| s.seen_ms <= at - IDLE || s.created_ms <= at - LIFE)
                        .delete(tx)?;
                    let mut theirs = sessions().filter(|s| s.user_id == user_id).to_vec(tx)?;
                    theirs.sort_by_key(|s| std::cmp::Reverse(s.seen_ms));
                    for old in theirs.into_iter().skip(MOST - 1) {
                        sessions()
                            .filter(|s| s.token_hash == old.token_hash)
                            .delete(tx)?;
                    }
                    insert!(Session {
                        token_hash: token_hash.clone(),
                        user_id,
                        created_ms: at,
                        seen_ms: at
                    })
                    .run(tx)?;
                    Ok(())
                })
            })
            .await?;
        Ok(token)
    }

    /// Who holds `token`: [`Caller::Nobody`] when the session is over or unknown, or
    /// its user is disabled.
    pub async fn session(&self, token: &str) -> Result<Caller> {
        let token_hash = hash_of(token);
        let at = now().0;
        self.store
            .run(move |db| {
                let Some(session) = sessions()
                    .filter(|s| s.token_hash == token_hash)
                    .optional(db)?
                else {
                    return Ok(Caller::Nobody);
                };
                if over(session.created_ms, session.seen_ms, at) {
                    sessions()
                        .filter(|s| s.token_hash == token_hash)
                        .delete(db)?;
                    return Ok(Caller::Nobody);
                }
                let id = session.user_id;
                let enabled = users().filter(|u| u.id == id && !u.disabled).exists(db)?;
                if !enabled {
                    return Ok(Caller::Nobody);
                }
                if at - session.seen_ms >= SEEN_EVERY {
                    sessions()
                        .filter(|s| s.token_hash == token_hash)
                        .update(db, |s| [s.seen_ms.set(at)])?;
                }
                Ok(Caller::User(UserId(id)))
            })
            .await
    }

    /// Ends one session: signing out.
    pub async fn end_session(&self, token: &str) -> Result<()> {
        let token_hash = hash_of(token);
        self.store
            .run(move |db| {
                sessions()
                    .filter(|s| s.token_hash == token_hash)
                    .delete(db)?;
                Ok(())
            })
            .await
    }

    /// Ends the session of one who signs out, which the audit log keeps.
    pub async fn sign_out(&self, token: &str) -> Result<()> {
        let who = self.session(token).await?;
        let standing = self.standing(&who).await;
        self.end_session(token).await?;
        if let Ok(Some(standing)) = standing {
            let action = "SignOut".into();
            let none = String::new();
            audit::write(
                self,
                (standing.name, None),
                none.clone(),
                action,
                none,
                None,
            )
            .await;
        }
        Ok(())
    }

    /// Ends every session of a user.
    pub async fn end_sessions(&self, user: UserId) -> Result<()> {
        let id = user.0;
        self.store
            .run(move |db| {
                sessions().filter(|s| s.user_id == id).delete(db)?;
                Ok(())
            })
            .await
    }

    /// Makes the first user when there is none: `admin`, with `password` or else a
    /// random one, which is returned to be shown this once. Once there are users it
    /// does nothing, whatever `password` says.
    pub async fn ensure_admin(&self, password: Option<String>) -> Result<Option<String>> {
        let some = self
            .store
            .run(|db| users().filter(|u| u.id > 0).exists(db))
            .await?;
        if some {
            return Ok(None);
        }
        let password = password.filter(|p| !p.is_empty());
        let (password, made) = match password {
            Some(password) => (password, false),
            None => (URL_SAFE_NO_PAD.encode(random::<15>()?), true),
        };
        let hash = self.hash_password(password.clone()).await?;
        let created_ms = now().0;
        let added = self
            .store
            .run(move |db| {
                db.write(|tx| {
                    if users().filter(|u| u.id > 0).exists(tx)? {
                        return Ok(false);
                    }
                    insert!(User {
                        name: ADMIN,
                        password: hash.clone(),
                        admin: true,
                        can_add_clusters: true,
                        created_ms
                    })
                    .run(tx)?;
                    Ok(true)
                })
            })
            .await?;
        if added {
            // Not a person: the server makes it at its first start.
            let action = "FirstAdmin".into();
            audit::write(
                self,
                ("server".into(), None),
                String::new(),
                action,
                ADMIN.into(),
                None,
            )
            .await;
        }
        Ok((added && made).then_some(password))
    }
}

#[cfg(test)]
#[queries]
mod tests {
    use super::*;
    use crate::Config;

    async fn backend() -> (Backend, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let backend = Backend::open(Config {
            data_dir,
            key: Some([1; 32]),
            ldap: None,
        })
        .await
        .unwrap();
        backend
            .ensure_admin(Some("correct horse".into()))
            .await
            .unwrap();
        (backend, dir)
    }

    async fn age(backend: &Backend, created: i64, seen: i64) {
        let at = now().0;
        backend
            .store
            .run(move |db| {
                sessions().everything().update(db, |s| {
                    [s.created_ms.set(at - created), s.seen_ms.set(at - seen)]
                })?;
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_session_ends_when_idle_too_long_and_when_too_old() {
        let (backend, _dir) = backend().await;
        for (created, seen, lives) in [
            (DAY, DAY, true),
            (IDLE, IDLE - DAY, true),
            (IDLE, IDLE + 1, false),
            (LIFE - DAY, 0, true),
            (LIFE + 1, 0, false),
        ] {
            let token = backend.sign_in("admin", "correct horse").await.unwrap();
            age(&backend, created, seen).await;
            let who = backend.session(&token).await.unwrap();
            assert_eq!(who != Caller::Nobody, lives, "{created} {seen}");
        }
    }

    #[tokio::test]
    async fn use_is_written_at_most_once_a_minute() {
        let (backend, _dir) = backend().await;
        let token = backend.sign_in("Admin", "correct horse").await.unwrap();
        for (ago, written) in [(SEEN_EVERY / 2, false), (SEEN_EVERY * 2, true)] {
            age(&backend, DAY, ago).await;
            backend.session(&token).await.unwrap();
            let seen = backend
                .store
                .run(|db| sessions().everything().select(|s| s.seen_ms).one(db))
                .await
                .unwrap();
            assert_eq!(now().0 - seen < SEEN_EVERY / 2, written, "{ago}");
        }
    }

    #[tokio::test]
    async fn the_database_holds_no_token_and_no_password() {
        let (backend, _dir) = backend().await;
        let token = backend.sign_in("admin", "correct horse").await.unwrap();
        let (hash, password) = backend
            .store
            .run(|db| {
                Ok((
                    sessions().everything().select(|s| s.token_hash).one(db)?,
                    users().everything().select(|u| u.password).one(db)?,
                ))
            })
            .await
            .unwrap();
        assert_ne!(hash, token);
        assert!(password.starts_with("$argon2id$"), "{password}");
        assert!(!password.contains("correct horse"));
    }

    #[tokio::test]
    async fn a_wrong_name_and_a_wrong_password_are_answered_alike() {
        let (backend, _dir) = backend().await;
        let unknown = backend.sign_in("nobody", "correct horse").await;
        let wrong = backend.sign_in("admin", "battery staple").await;
        assert_eq!(unknown.unwrap_err(), wrong.unwrap_err());
    }

    #[tokio::test]
    async fn the_password_of_the_environment_counts_only_once() {
        let (backend, _dir) = backend().await;
        backend
            .ensure_admin(Some("another password".into()))
            .await
            .unwrap();
        assert!(backend.sign_in("admin", "another password").await.is_err());
        assert!(backend.sign_in("admin", "correct horse").await.is_ok());
    }

    #[tokio::test]
    async fn without_a_password_one_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Backend::open(Config {
            data_dir: dir.path().to_owned(),
            key: None,
            ldap: None,
        })
        .await
        .unwrap();
        let made = backend.ensure_admin(None).await.unwrap().unwrap();
        assert!(backend.sign_in("admin", &made).await.is_ok());
        assert_eq!(backend.ensure_admin(None).await.unwrap(), None);
        assert!(backend.sign_in("admin", "").await.is_err());
        let admins = backend
            .store
            .run(|db| users().filter(|u| u.admin).count(db))
            .await
            .unwrap();
        assert_eq!(admins, 1);
    }
}
