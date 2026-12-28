//! Access tokens: what programs show instead of signing in.

use crate::gate::given;
use crate::schema::{Token as Row, TokenAccessRow, clusters, token_access, tokens, users};
use crate::sessions::{DAY, hash_of};
use crate::vault::random;
use crate::{Backend, Result, now};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use queria_sqlite::prelude::*;
use relay_api::access::*;
use relay_api::{ApiError, Caller, ClusterId, Code, Handle, Rights, Time};
use std::collections::HashMap;

/// Tells one from other secrets, for people and for programs that look for leaks.
const PREFIX: &str = "relay_";
/// Tokens of one user.
const MOST: usize = 50;
/// How long one that is over stays in the list, so that its owner sees why a program
/// stopped working.
const OVER: i64 = 30 * DAY;
/// How often `used_ms` is written at most.
const USED_EVERY: i64 = 60 * 1000;

/// The person who asks. A token cannot make or delete tokens, and nobody signs in at the
/// desktop.
fn person(who: &Caller) -> Result<UserId> {
    match who {
        Caller::User(id) => Ok(*id),
        Caller::Token(..) => Err(ApiError::Forbidden(Code::NotForTokens.say())),
        Caller::Local => Err(ApiError::Unavailable("Nobody signs in here.".into())),
        Caller::Nobody => Err(ApiError::SignedOut),
    }
}

impl Backend {
    /// Whose token this is: [`Caller::Nobody`] when it is over, deleted or unknown, or its
    /// user is disabled.
    #[queries]
    pub async fn token(&self, secret: &str) -> Result<Caller> {
        if !secret.starts_with(PREFIX) {
            return Ok(Caller::Nobody);
        }
        let token_hash = hash_of(secret);
        let at = now().0;
        self.store
            .run(move |db| {
                let Some(row) = tokens()
                    .filter(|t| t.token_hash == token_hash && t.expires_ms > at)
                    .optional(db)?
                else {
                    return Ok(Caller::Nobody);
                };
                let (id, user) = (row.id, row.user_id);
                if !users().filter(|u| u.id == user && !u.disabled).exists(db)? {
                    return Ok(Caller::Nobody);
                }
                if row.used_ms.is_none_or(|used| at - used >= USED_EVERY) {
                    tokens()
                        .filter(|t| t.id == id)
                        .update(db, |t| [t.used_ms.set(Some(at))])?;
                }
                Ok(Caller::Token(TokenId(id), UserId(user)))
            })
            .await
    }
}

impl Handle<TokenList> for Backend {
    #[queries]
    async fn handle(&self, who: &Caller, op: TokenList) -> Result<Vec<Token>> {
        let UserId(me) = person(who)?;
        let admin = self.standing(who).await?.is_some_and(|s| s.admin);
        if op.everybody && !admin {
            return Err(ApiError::Forbidden(Code::AdminOnly.say()));
        }
        let everybody = op.everybody;
        self.store
            .run(move |db| {
                let mut rows = if everybody {
                    tokens().everything().to_vec(db)?
                } else {
                    tokens().filter(|t| t.user_id == me).to_vec(db)?
                };
                rows.sort_by_key(|row| std::cmp::Reverse(row.id));
                let people: HashMap<i64, String> = users()
                    .everything()
                    .to_vec(db)?
                    .into_iter()
                    .map(|u| (u.id, u.name))
                    .collect();
                let names: HashMap<i64, String> = clusters()
                    .everything()
                    .to_vec(db)?
                    .into_iter()
                    .map(|c| (c.id, c.name))
                    .collect();
                let mut access: HashMap<i64, Vec<(String, Rights)>> = HashMap::new();
                for row in token_access().everything().to_vec(db)? {
                    if let Some(name) = names.get(&row.cluster_id) {
                        let rights = Rights::from_text(&row.rights);
                        let all = access.entry(row.token_id).or_default();
                        all.push((name.clone(), rights));
                    }
                }
                Ok(rows
                    .into_iter()
                    .map(|row| {
                        let mut access = access.remove(&row.id).unwrap_or_default();
                        access.sort_by_key(|(name, _)| name.to_lowercase());
                        Token {
                            id: TokenId(row.id),
                            user: people.get(&row.user_id).cloned().unwrap_or_default(),
                            name: row.name,
                            created: Time(row.created_ms),
                            expires: Time(row.expires_ms),
                            used: row.used_ms.map(Time),
                            access,
                        }
                    })
                    .collect())
            })
            .await
    }
}

impl Handle<TokenCreate> for Backend {
    #[queries]
    async fn handle(&self, who: &Caller, op: TokenCreate) -> Result<String> {
        let UserId(user_id) = person(who)?;
        let name = super::access::named(&op.name, Code::TokenName)?;
        if !(1..=TOKEN_DAYS).contains(&op.days) {
            return Err(ApiError::Invalid(Code::TokenDays.with(&[&TOKEN_DAYS])));
        }
        let limit = self
            .standing(who)
            .await?
            .ok_or(ApiError::SignedOut)?
            .limit();
        let wanted: HashMap<i64, Rights> = op
            .access
            .into_iter()
            .map(|(ClusterId(id), rights)| (id, rights.complete()))
            .filter(|(_, rights)| !rights.is_empty())
            .collect();
        let secret = format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(random::<32>()?));
        let (token_hash, created_ms) = (hash_of(&secret), now().0);
        let expires_ms = created_ms + i64::from(op.days) * DAY;
        self.store
            .run(move |db| {
                // Only to say no early: each use of the token looks again.
                let given = given(db, limit)?;
                db.write(|tx| {
                    tokens()
                        .filter(|t| t.expires_ms < created_ms - OVER)
                        .delete(tx)?;
                    if tokens().filter(|t| t.user_id == user_id).count(tx)? >= MOST as i64 {
                        return Ok(Err(ApiError::Invalid(Code::TokensFull.with(&[&MOST]))));
                    }
                    let there: Vec<i64> = clusters().everything().select(|c| c.id).to_vec(tx)?;
                    let fine = wanted.iter().all(|(id, rights)| {
                        there.contains(id)
                            && TOKEN_RIGHTS.has_all(*rights)
                            && given.on(*id).has_all(*rights)
                    });
                    if wanted.is_empty() || !fine {
                        return Ok(Err(ApiError::Invalid(Code::TokenAccess.say())));
                    }
                    let token_id = insert!(Row {
                        user_id,
                        name: name.clone(),
                        token_hash: token_hash.clone(),
                        created_ms,
                        expires_ms,
                        used_ms: None
                    })
                    .id(tx)?;
                    for (cluster_id, rights) in &wanted {
                        insert!(TokenAccessRow {
                            token_id,
                            cluster_id: *cluster_id,
                            rights: rights.text()
                        })
                        .run(tx)?;
                    }
                    Ok(Ok(()))
                })
            })
            .await??;
        Ok(secret)
    }
}

impl Handle<TokenDelete> for Backend {
    #[queries]
    async fn handle(&self, who: &Caller, op: TokenDelete) -> Result<()> {
        let UserId(me) = person(who)?;
        let admin = self.standing(who).await?.is_some_and(|s| s.admin);
        let TokenId(id) = op.id;
        self.store
            .run(move |db| {
                let owner = tokens()
                    .filter(|t| t.id == id)
                    .select(|t| t.user_id)
                    .optional(db)?;
                // One of somebody else is not there, for who may not see it.
                if !owner.is_some_and(|owner| admin || owner == me) {
                    return Ok(Err(ApiError::NotFound(Code::NoToken.say())));
                }
                tokens().filter(|t| t.id == id).delete(db)?;
                Ok(Ok(()))
            })
            .await?
    }
}
