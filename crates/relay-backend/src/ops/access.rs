//! Users, who may use a cluster, and the audit log.

use crate::schema::{
    AuditRow, Preference, User as Row, audit, preferences, sessions, tokens, users,
};
use crate::{Backend, Result, now};
use queria_sqlite::prelude::*;
use relay_api::Code;
use relay_api::access::*;
use relay_api::audit::AuditNames;
use relay_api::{ApiError, Caller, Handle, Time};

/// Entries of the audit log that one question can bring.
const PAGE: u32 = 500;
/// Names to choose from; somebody who guesses can make up many.
const NAMES: usize = 1000;
/// Words that one search of it can have.
const WORDS: usize = 10;

fn user(row: &Row) -> User {
    User {
        id: UserId(row.id),
        name: row.name.clone(),
        admin: row.admin,
        can_add_clusters: row.can_add_clusters,
        disabled: row.disabled,
        ldap: row.ldap,
        created: Time(row.created_ms),
    }
}

fn no_such_user() -> ApiError {
    ApiError::NotFound(Code::NoUser.say())
}

fn last_admin() -> ApiError {
    ApiError::Invalid(Code::LastAdmin.say())
}

impl Handle<WhoAmI> for Backend {
    #[queries]
    async fn handle(&self, who: &Caller, _: WhoAmI) -> Result<Me> {
        let standing = self.standing(who).await?;
        let user = match who.user() {
            Some(UserId(id)) => {
                let row = self
                    .store
                    .run(move |db| users().filter(|u| u.id == id).optional(db))
                    .await?;
                Some(user(&row.ok_or(ApiError::SignedOut)?))
            }
            None => None,
        };
        Ok(Me {
            user,
            can_add_clusters: standing.is_none_or(|s| s.can_add_clusters),
            ldap: self.ldap.is_some(),
            version: env!("CARGO_PKG_VERSION").into(),
        })
    }
}

fn theme_name(theme: ThemeChoice) -> &'static str {
    match theme {
        ThemeChoice::System => "system",
        ThemeChoice::Light => "light",
        ThemeChoice::Dark => "dark",
    }
}

fn language_name(language: Language) -> &'static str {
    match language {
        Language::English => "en",
        Language::Portuguese => "pt-BR",
    }
}

fn chosen(row: &Preference) -> Preferences {
    Preferences {
        theme: match row.theme.as_deref() {
            Some("system") => Some(ThemeChoice::System),
            Some("light") => Some(ThemeChoice::Light),
            Some("dark") => Some(ThemeChoice::Dark),
            _ => None,
        },
        language: match row.language.as_deref() {
            Some("en") => Some(Language::English),
            Some("pt-BR") => Some(Language::Portuguese),
            _ => None,
        },
    }
}

/// Whose preferences: a user's, or with `None` those of the desktop.
fn owner(who: &Caller) -> Result<Option<i64>> {
    match who {
        Caller::Local => Ok(None),
        Caller::User(UserId(id)) | Caller::Token(_, UserId(id)) => Ok(Some(*id)),
        Caller::Nobody => Err(ApiError::SignedOut),
    }
}

#[queries]
fn kept(db: &queria_sqlite::Db, user: Option<i64>) -> queria_sqlite::Result<Option<Preference>> {
    match user {
        Some(id) => preferences().filter(|p| p.user_id == id).optional(db),
        None => preferences().filter(|p| p.user_id.is_null()).optional(db),
    }
}

impl Handle<PreferencesGet> for Backend {
    async fn handle(&self, who: &Caller, _: PreferencesGet) -> Result<Preferences> {
        let user = owner(who)?;
        let row = self.store.run(move |db| kept(db, user)).await?;
        Ok(row.as_ref().map(chosen).unwrap_or_default())
    }
}

impl Handle<PreferencesSet> for Backend {
    #[queries]
    async fn handle(&self, who: &Caller, op: PreferencesSet) -> Result<()> {
        let user_id = owner(who)?;
        let theme = op.preferences.theme.map(theme_name);
        let language = op.preferences.language.map(language_name);
        self.store
            .run(move |db| {
                db.write(|tx| {
                    let old = match user_id {
                        Some(id) => preferences().filter(|p| p.user_id == id).optional(tx)?,
                        None => preferences().filter(|p| p.user_id.is_null()).optional(tx)?,
                    };
                    let theme = theme
                        .map(str::to_owned)
                        .or_else(|| old.as_ref().and_then(|o| o.theme.clone()));
                    let language = language
                        .map(str::to_owned)
                        .or_else(|| old.as_ref().and_then(|o| o.language.clone()));
                    if let Some(old) = old {
                        preferences().filter(|p| p.id == old.id).delete(tx)?;
                    }
                    insert!(Preference {
                        user_id,
                        theme: theme.clone(),
                        language: language.clone()
                    })
                    .run(tx)?;
                    Ok(())
                })
            })
            .await
    }
}

impl Handle<ChangePassword> for Backend {
    /// Ends every session of the user. The server gives the one who asked a new one.
    #[queries]
    async fn handle(&self, who: &Caller, op: ChangePassword) -> Result<()> {
        let Caller::User(UserId(id)) = *who else {
            return Err(ApiError::Invalid("Nobody signs in here.".into()));
        };
        let old = self
            .store
            .run(move |db| {
                users()
                    .filter(|u| u.id == id)
                    .select(|u| u.password)
                    .optional(db)
            })
            .await?;
        if old.as_deref() == Some("") {
            return Err(ApiError::Invalid(Code::LdapPassword.say()));
        }
        if !self.verify_password(op.current, old).await? {
            return Err(ApiError::Forbidden(Code::CurrentPassword.say()));
        }
        let hash = self.hash_password(op.new).await?;
        self.store
            .run(move |db| {
                db.write(|tx| {
                    users()
                        .filter(|u| u.id == id)
                        .update(tx, |u| [u.password.set(hash.clone())])?;
                    sessions().filter(|s| s.user_id == id).delete(tx)?;
                    Ok(())
                })
            })
            .await
    }
}

impl Handle<UserList> for Backend {
    #[queries]
    async fn handle(&self, _: &Caller, _: UserList) -> Result<Vec<User>> {
        let mut rows = self
            .store
            .run(|db| users().filter(|u| u.id > 0).to_vec(db))
            .await?;
        rows.sort_by_key(|row| row.name.to_lowercase());
        Ok(rows.iter().map(user).collect())
    }
}

pub(crate) fn valid_name(name: &str) -> Result<String> {
    named(name, Code::UserNameLength)
}

pub(crate) fn named(name: &str, wrong: Code) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(ApiError::Invalid(wrong.say()));
    }
    Ok(name.to_owned())
}

impl Handle<UserSave> for Backend {
    #[queries]
    async fn handle(&self, who: &Caller, op: UserSave) -> Result<User> {
        let name = valid_name(&op.name)?;
        let ldap = op.ldap;
        if ldap && self.ldap.is_none() {
            return Err(ApiError::Invalid(Code::LdapOff.say()));
        }
        let hash = match op.password {
            // Empty, which no password matches.
            _ if ldap => Some(String::new()),
            Some(password) => Some(self.hash_password(password).await?),
            None if op.id.is_none() => {
                return Err(ApiError::Invalid(Code::NewUserPassword.say()));
            }
            None => None,
        };
        let me = who.user();
        let (id, admin, disabled) = (op.id, op.admin, op.disabled);
        let can_add_clusters = op.can_add_clusters;
        let created_ms = now().0;
        self.store
            .run(move |db| {
                db.write(|tx| {
                    let lower = name.to_lowercase();
                    let taken = users()
                        .filter(|u| u.name == name)
                        .to_vec(tx)?
                        .iter()
                        .any(|u| u.name.to_lowercase() == lower && Some(UserId(u.id)) != id);
                    if taken {
                        return Ok(Err(ApiError::Conflict(Code::UserNameTaken.say())));
                    }
                    let id = match id {
                        None => insert!(Row {
                            name: name.clone(),
                            password: hash.clone().unwrap_or_default(),
                            admin,
                            can_add_clusters,
                            disabled,
                            ldap,
                            created_ms
                        })
                        .id(tx)?,
                        Some(UserId(id)) => {
                            let Some(old) = users().filter(|u| u.id == id).optional(tx)? else {
                                return Ok(Err(no_such_user()));
                            };
                            if old.ldap && !ldap && hash.is_none() {
                                return Ok(Err(ApiError::Invalid(Code::NewUserPassword.say())));
                            }
                            if disabled && me == Some(UserId(id)) {
                                return Ok(Err(ApiError::Invalid(Code::DisableSelf.say())));
                            }
                            let stops = old.admin && !old.disabled && (!admin || disabled);
                            if stops
                                && !users()
                                    .filter(|u| u.admin && !u.disabled && u.id != id)
                                    .exists(tx)?
                            {
                                return Ok(Err(last_admin()));
                            }
                            users().filter(|u| u.id == id).update(tx, |u| {
                                [
                                    u.name.set(name.clone()),
                                    u.password
                                        .set(hash.clone().unwrap_or_else(|| old.password.clone())),
                                    u.admin.set(admin),
                                    u.can_add_clusters.set(can_add_clusters),
                                    u.disabled.set(disabled),
                                    u.ldap.set(ldap),
                                ]
                            })?;
                            // Saving a user of LDAP again is no new password.
                            let new_password = hash.is_some() && !(old.ldap && ldap);
                            if new_password || disabled {
                                sessions().filter(|s| s.user_id == id).delete(tx)?;
                            }
                            // For good: whoever enables the user again may not know of them.
                            if disabled {
                                tokens().filter(|t| t.user_id == id).delete(tx)?;
                            }
                            id
                        }
                    };
                    Ok(Ok(user(&users().filter(|u| u.id == id).one(tx)?)))
                })
            })
            .await?
    }
}

impl Handle<UserDelete> for Backend {
    #[queries]
    async fn handle(&self, who: &Caller, op: UserDelete) -> Result<()> {
        if who.user() == Some(op.id) {
            return Err(ApiError::Invalid(Code::DeleteSelf.say()));
        }
        let UserId(id) = op.id;
        self.store
            .run(move |db| {
                db.write(|tx| {
                    let Some(old) = users().filter(|u| u.id == id).optional(tx)? else {
                        return Ok(Err(no_such_user()));
                    };
                    if old.admin
                        && !old.disabled
                        && !users()
                            .filter(|u| u.admin && !u.disabled && u.id != id)
                            .exists(tx)?
                    {
                        return Ok(Err(last_admin()));
                    }
                    // Sessions, grants and drafts go with the row.
                    users().filter(|u| u.id == id).delete(tx)?;
                    Ok(Ok(()))
                })
            })
            .await?
    }
}

impl Handle<AuditPage> for Backend {
    #[queries]
    async fn handle(&self, _: &Caller, op: AuditPage) -> Result<Vec<AuditEntry>> {
        let before = op.before.unwrap_or(i64::MAX);
        let limit = op.limit.clamp(1, PAGE);
        let filter = op.filter;
        if filter.search.len() > WORDS {
            return Err(ApiError::Invalid("These are too many words.".into()));
        }
        let rows: Vec<AuditRow> = self
            .store
            .run(move |db| {
                audit()
                    .filter(|a| {
                        let mut all = vec![a.id.lt(before)];
                        for word in &filter.search {
                            let text = || word.text.clone();
                            all.push(Cond::any([
                                a.user_name.contains_ignore_case(text()),
                                a.token.contains_ignore_case(text()),
                                a.cluster_name.contains_ignore_case(text()),
                                a.action.contains_ignore_case(text()),
                                a.target.contains_ignore_case(text()),
                                a.error.contains_ignore_case(text()),
                                a.action.is_in(word.also.clone()),
                            ]));
                        }
                        if let Some(user) = &filter.user {
                            all.push(a.user_name.eq_ignore_case(user.clone()));
                        }
                        if let Some(cluster) = &filter.cluster {
                            all.push(a.cluster_name.eq_ignore_case(cluster.clone()));
                        }
                        if let Some(program) = filter.program {
                            all.push(if program {
                                a.token.is_not_null()
                            } else {
                                a.token.is_null()
                            });
                        }
                        if let Some(kind) = filter.kind {
                            all.push(a.action.is_in(kind.actions().collect::<Vec<_>>()));
                        }
                        if filter.failed {
                            all.push(a.error.is_not_null());
                        }
                        if let Some(Time(from)) = filter.from {
                            all.push(a.at_ms.ge(from));
                        }
                        if let Some(Time(until)) = filter.until {
                            all.push(a.at_ms.lt(until));
                        }
                        Cond::all(all)
                    })
                    .order_by(|a| a.id.desc())
                    .take(u64::from(limit))
                    .to_vec(db)
            })
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| AuditEntry {
                id: row.id,
                at: Time(row.at_ms),
                user: row.user_name,
                token: row.token,
                cluster: row.cluster_name,
                action: row.action,
                target: row.target,
                error: row.error,
            })
            .collect())
    }
}

impl Handle<AuditNamesGet> for Backend {
    #[queries]
    async fn handle(&self, _: &Caller, _: AuditNamesGet) -> Result<AuditNames> {
        self.store
            .run(|db| {
                let users = audit().everything().select(|a| a.user_name).distinct();
                let clusters = audit().everything().select(|a| a.cluster_name).distinct();
                let sorted = |mut names: Vec<String>| {
                    names.retain(|name| !name.is_empty());
                    names.sort_by_key(|name| name.to_lowercase());
                    names.dedup_by_key(|name| name.to_lowercase());
                    names.truncate(NAMES);
                    names
                };
                Ok(AuditNames {
                    users: sorted(users.to_vec(db)?),
                    clusters: sorted(clusters.to_vec(db)?),
                })
            })
            .await
    }
}
