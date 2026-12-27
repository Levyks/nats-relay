//! Users, who may use a cluster, and the audit log.

use crate::gate::{level_name, level_of};
use crate::schema::{
    AuditRow, Grant, Preference, User as Row, audit, grants, preferences, sessions, users,
};
use crate::{Backend, Result, now};
use queria_sqlite::prelude::*;
use relay_api::access::*;
use relay_api::{ApiError, Caller, Handle, Time};

/// Entries of the audit log that one question can bring.
const PAGE: u32 = 500;

fn user(row: &Row) -> User {
    User {
        id: UserId(row.id),
        name: row.name.clone(),
        admin: row.admin,
        can_add_clusters: row.can_add_clusters,
        disabled: row.disabled,
        created: Time(row.created_ms),
    }
}

fn no_such_user() -> ApiError {
    ApiError::NotFound("There is no such user.".into())
}

fn last_admin() -> ApiError {
    ApiError::Invalid(
        "This is the last administrator who can sign in. Make another one first.".into(),
    )
}

impl Handle<WhoAmI> for Backend {
    #[queries]
    async fn handle(&self, who: &Caller, _: WhoAmI) -> Result<Me> {
        let standing = self.standing(who).await?;
        let user = match (standing.as_ref(), who) {
            (Some(_), Caller::User(UserId(id))) => {
                let id = *id;
                let row = self
                    .store
                    .run(move |db| users().filter(|u| u.id == id).optional(db))
                    .await?;
                Some(user(&row.ok_or(ApiError::SignedOut)?))
            }
            _ => None,
        };
        Ok(Me {
            user,
            can_add_clusters: standing.is_none_or(|s| s.can_add_clusters),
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
        Caller::User(UserId(id)) => Ok(Some(*id)),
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
        if !self.verify_password(op.current, old).await? {
            return Err(ApiError::Forbidden(
                "The current password is not right.".into(),
            ));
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

fn valid_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(ApiError::Invalid(
            "A user needs a name of up to 64 characters.".into(),
        ));
    }
    Ok(name.to_owned())
}

impl Handle<UserSave> for Backend {
    #[queries]
    async fn handle(&self, who: &Caller, op: UserSave) -> Result<User> {
        let name = valid_name(&op.name)?;
        let hash = match op.password {
            Some(password) => Some(self.hash_password(password).await?),
            None if op.id.is_none() => {
                return Err(ApiError::Invalid("A new user needs a password.".into()));
            }
            None => None,
        };
        let me = match who {
            Caller::User(id) => Some(*id),
            _ => None,
        };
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
                        return Ok(Err(ApiError::Conflict(
                            "Another user has this name.".into(),
                        )));
                    }
                    let id = match id {
                        None => insert!(Row {
                            name: name.clone(),
                            password: hash.clone().unwrap_or_default(),
                            admin,
                            can_add_clusters,
                            disabled,
                            created_ms
                        })
                        .id(tx)?,
                        Some(UserId(id)) => {
                            let Some(old) = users().filter(|u| u.id == id).optional(tx)? else {
                                return Ok(Err(no_such_user()));
                            };
                            if disabled && me == Some(UserId(id)) {
                                return Ok(Err(ApiError::Invalid(
                                    "You cannot disable yourself.".into(),
                                )));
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
                                ]
                            })?;
                            if hash.is_some() || disabled {
                                sessions().filter(|s| s.user_id == id).delete(tx)?;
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
        if *who == Caller::User(op.id) {
            return Err(ApiError::Invalid("You cannot delete yourself.".into()));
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

impl Handle<GrantList> for Backend {
    #[queries]
    async fn handle(&self, _: &Caller, op: GrantList) -> Result<Vec<(User, Level)>> {
        let cluster = op.cluster.0;
        let (granted, all) = self
            .store
            .run(move |db| {
                Ok((
                    grants().filter(|g| g.cluster_id == cluster).to_vec(db)?,
                    users().filter(|u| u.id > 0).to_vec(db)?,
                ))
            })
            .await?;
        let mut list: Vec<(User, Level)> = all
            .iter()
            .filter_map(|row| {
                let grant = granted.iter().find(|g| g.user_id == row.id)?;
                Some((user(row), level_of(&grant.level)?))
            })
            .collect();
        list.sort_by_key(|(user, _)| user.name.to_lowercase());
        Ok(list)
    }
}

impl Handle<UserNames> for Backend {
    #[queries]
    async fn handle(&self, _: &Caller, _: UserNames) -> Result<Vec<(UserId, String)>> {
        let rows = self
            .store
            .run(|db| users().filter(|u| !u.disabled).to_vec(db))
            .await?;
        let mut names: Vec<_> = rows.into_iter().map(|u| (UserId(u.id), u.name)).collect();
        names.sort_by_key(|(_, name)| name.to_lowercase());
        Ok(names)
    }
}

impl Handle<GrantSet> for Backend {
    #[queries]
    async fn handle(&self, _: &Caller, op: GrantSet) -> Result<()> {
        let (cluster_id, user_id) = (op.cluster.0, op.user.0);
        let level = op.level.map(level_name);
        self.store
            .run(move |db| {
                db.write(|tx| {
                    if !users().filter(|u| u.id == user_id).exists(tx)? {
                        return Ok(Err(no_such_user()));
                    }
                    grants()
                        .filter(|g| g.cluster_id == cluster_id && g.user_id == user_id)
                        .delete(tx)?;
                    if let Some(level) = level {
                        insert!(Grant {
                            user_id,
                            cluster_id,
                            level
                        })
                        .run(tx)?;
                    }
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
        let rows: Vec<AuditRow> = self
            .store
            .run(move |db| {
                audit()
                    .filter(|a| a.id < before)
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
                cluster: row.cluster_name,
                action: row.action,
                target: row.target,
                error: row.error,
            })
            .collect())
    }
}
