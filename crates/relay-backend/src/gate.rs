//! Who may do what. Every question and every listener passes here.

use crate::schema::{cluster_access, clusters, members, token_access, tokens, users};
use crate::{Backend, Result, now};
use queria_sqlite::Db;
use queria_sqlite::prelude::*;
use relay_api::Code;
use relay_api::access::TOKEN_RIGHTS;
use relay_api::{ApiError, Caller, ClusterId, Gate, Needs, Rights, TokenId, UserId};
use std::collections::HashMap;

/// What the database says about a user.
pub(crate) struct Standing {
    pub name: String,
    /// Never with a token, whoever it belongs to.
    pub admin: bool,
    pub can_add_clusters: bool,
    /// The name of the token.
    pub token: Option<String>,
    limit: Limit,
}

/// Whose access counts, where it is not everything.
#[derive(Clone, Copy)]
pub(crate) struct Limit {
    /// `None` for an administrator.
    user: Option<i64>,
    token: Option<i64>,
}

#[queries]
impl Backend {
    /// `None` for the person at the desktop. Read anew each time, so that a change
    /// of rights holds at once.
    pub(crate) async fn standing(&self, who: &Caller) -> Result<Option<Standing>> {
        let (id, token) = match who {
            Caller::Local => return Ok(None),
            Caller::Nobody => return Err(ApiError::SignedOut),
            Caller::User(UserId(id)) => (*id, None),
            Caller::Token(TokenId(token), UserId(id)) => (*id, Some(*token)),
        };
        let at = now().0;
        let (user, named) = self
            .store
            .run(move |db| {
                let user = users().filter(|u| u.id == id && !u.disabled).optional(db)?;
                let named = match token {
                    Some(token) => tokens()
                        .filter(|t| t.id == token && t.user_id == id && t.expires_ms > at)
                        .select(|t| t.name)
                        .optional(db)?,
                    None => None,
                };
                Ok((user, named))
            })
            .await?;
        let user = user.ok_or(ApiError::SignedOut)?;
        if token.is_some() && named.is_none() {
            return Err(ApiError::SignedOut);
        }
        let person = token.is_none();
        Ok(Some(Standing {
            name: user.name,
            admin: person && user.admin,
            can_add_clusters: person && (user.admin || user.can_add_clusters),
            token: named,
            limit: Limit {
                user: (!user.admin).then_some(id),
                token,
            },
        }))
    }

    /// Whether the caller has every one of these.
    pub(crate) async fn allow_all(
        &self,
        who: &Caller,
        rights: Rights,
        cluster: ClusterId,
    ) -> Result<()> {
        for right in rights.iter() {
            self.allow(who, Needs::On(right), Some(cluster)).await?;
        }
        Ok(())
    }

    /// What the caller may do on a cluster, and whether it is read-only. A cluster that
    /// the caller has no access to is said not to exist.
    pub(crate) async fn rights(&self, who: &Caller, cluster: ClusterId) -> Result<(Rights, bool)> {
        let standing = self.standing(who).await?;
        let limit = standing.map(|s| s.limit);
        let ClusterId(id) = cluster;
        let (read_only, given) = self
            .store
            .run(move |db| {
                let read_only = clusters()
                    .filter(|c| c.id == id)
                    .select(|c| c.read_only)
                    .optional(db)?;
                let given = match limit {
                    Some(limit) => given(db, limit)?.on(id),
                    None => Rights::ALL,
                };
                Ok((read_only, given))
            })
            .await?;
        match read_only {
            Some(read_only) if !given.is_empty() => Ok((given, read_only)),
            _ => Err(ApiError::NotFound(Code::NoCluster.say())),
        }
    }
}

impl Standing {
    pub(crate) fn limit(&self) -> Limit {
        self.limit
    }
}

/// The rights on each cluster. `None` is no limit of that kind.
pub(crate) struct Given {
    user: Option<HashMap<i64, Rights>>,
    token: Option<HashMap<i64, Rights>>,
}

impl Given {
    /// What both the user and the token have.
    pub(crate) fn on(&self, cluster: i64) -> Rights {
        let of = |all: &Option<HashMap<i64, Rights>>| match all {
            Some(all) => all.get(&cluster).copied().unwrap_or_default(),
            None => Rights::ALL,
        };
        of(&self.user).both(of(&self.token))
    }
}

#[queries]
pub(crate) fn given(db: &Db, limit: Limit) -> queria_sqlite::Result<Given> {
    let user = limit.user.map(|id| of_user(db, id)).transpose()?;
    let token = match limit.token {
        Some(id) => {
            let rows = token_access().filter(|a| a.token_id == id).to_vec(db)?;
            let rights = |text: &str| Rights::from_text(text).both(TOKEN_RIGHTS).complete();
            Some(
                rows.iter()
                    .map(|row| (row.cluster_id, rights(&row.rights)))
                    .collect(),
            )
        }
        None => None,
    };
    Ok(Given { user, token })
}

/// What a user may do on each cluster: their own rights and those of all their groups.
#[queries]
fn of_user(db: &Db, user: i64) -> queria_sqlite::Result<HashMap<i64, Rights>> {
    let mut rows = cluster_access().filter(|a| a.user_id == user).to_vec(db)?;
    let groups = members()
        .filter(|m| m.user_id == user)
        .select(|m| m.group_id)
        .to_vec(db)?;
    for group in groups {
        rows.extend(
            cluster_access()
                .filter(|a| a.group_id == group)
                .to_vec(db)?,
        );
    }
    let mut all: HashMap<i64, Rights> = HashMap::new();
    for row in rows {
        let rights = all.entry(row.cluster_id).or_default();
        *rights = rights.and(Rights::from_text(&row.rights)).complete();
    }
    Ok(all)
}

impl Gate for Backend {
    async fn allow(&self, who: &Caller, needs: Needs, cluster: Option<ClusterId>) -> Result<()> {
        let right = match needs {
            Needs::Anyone => return Ok(()),
            Needs::SignedIn => return self.standing(who).await.map(drop),
            Needs::Admin => {
                return match self.standing(who).await? {
                    Some(standing) if !standing.admin => {
                        Err(ApiError::Forbidden(Code::AdminOnly.say()))
                    }
                    _ => Ok(()),
                };
            }
            Needs::On(right) => right,
        };
        let cluster =
            cluster.ok_or_else(|| ApiError::Internal("the question names no cluster".into()))?;
        let (rights, read_only) = self.rights(who, cluster).await?;
        if !rights.has(right) {
            return Err(ApiError::Forbidden(Code::NoRight.say()));
        }
        if read_only && right.changes_nats() {
            return Err(ApiError::Forbidden(Code::ReadOnly.say()));
        }
        Ok(())
    }
}

#[cfg(test)]
#[queries]
mod tests {
    use super::*;
    use crate::Config;
    use crate::schema::{Cluster, ClusterAccessRow, Member, User, UserGroup};
    use relay_api::Right;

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
            .store
            .run(|db| {
                for (id, name, admin, disabled) in [
                    (1, "root", true, false),
                    (2, "ann", false, false),
                    (3, "gone", true, true),
                ] {
                    insert!(User {
                        id,
                        name,
                        password: "",
                        admin,
                        disabled,
                        created_ms: 0
                    })
                    .run(db)?;
                }
                for (id, name, read_only) in [(1, "open", false), (2, "sealed", true)] {
                    insert!(Cluster {
                        id,
                        name,
                        config: "{}",
                        read_only,
                        created_ms: 0
                    })
                    .run(db)?;
                }
                Ok(())
            })
            .await
            .unwrap();
        (backend, dir)
    }

    /// Gives rights to user 2 (`group` 0) or to a group.
    async fn give(backend: &Backend, cluster_id: i64, group: i64, rights: Rights) {
        let user_id = (group == 0).then_some(2);
        let group_id = (group != 0).then_some(group);
        backend
            .store
            .run(move |db| {
                match group_id {
                    Some(id) => cluster_access().filter(|a| a.group_id == id).delete(db)?,
                    None => cluster_access().filter(|a| a.user_id == 2).delete(db)?,
                };
                insert!(ClusterAccessRow {
                    cluster_id,
                    user_id,
                    group_id,
                    rights: rights.text()
                })
                .run(db)?;
                Ok(())
            })
            .await
            .unwrap();
    }

    /// The rights that the gate lets through.
    async fn allowed(backend: &Backend, who: &Caller, cluster: i64) -> Rights {
        let mut out = Vec::new();
        for right in Right::ALL {
            let cluster = Some(ClusterId(cluster));
            if backend.allow(who, Needs::On(right), cluster).await.is_ok() {
                out.push(right);
            }
        }
        out.into()
    }

    #[tokio::test]
    async fn each_right_allows_itself_and_nothing_else() {
        let (backend, _dir) = backend().await;
        let ann = Caller::User(UserId(2));
        // Without any the cluster does not even exist.
        let look = Needs::On(Right::View);
        let error = backend.allow(&ann, look, Some(ClusterId(1))).await;
        let none = backend.allow(&ann, look, Some(ClusterId(99))).await;
        assert!(error.is_err());
        assert_eq!(error, none);
        for right in Right::ALL {
            let rights = Rights::of(&[right]);
            give(&backend, 1, 0, rights).await;
            assert_eq!(
                allowed(&backend, &ann, 1).await,
                rights.complete(),
                "{right:?}"
            );
            let elsewhere = allowed(&backend, &ann, 2).await;
            assert_eq!(elsewhere, Rights::NONE, "it is for one cluster");
        }
        assert!(backend.allow(&ann, Needs::Admin, None).await.is_err());
    }

    #[tokio::test]
    async fn the_rights_of_all_groups_come_together_with_their_own() {
        let (backend, _dir) = backend().await;
        let ann = Caller::User(UserId(2));
        let groups = |inside: &'static [i64]| {
            backend.store.run(move |db| {
                members().filter(|m| m.user_id == 2).delete(db)?;
                for group_id in inside.iter().copied() {
                    insert!(Member {
                        group_id,
                        user_id: 2
                    })
                    .run(db)?;
                }
                Ok(())
            })
        };
        backend
            .store
            .run(|db| {
                for (id, name) in [(1, "readers"), (2, "operators")] {
                    insert!(UserGroup {
                        id,
                        name,
                        created_ms: 0
                    })
                    .run(db)?;
                }
                Ok(())
            })
            .await
            .unwrap();
        give(&backend, 1, 1, Rights::READ).await;
        give(&backend, 1, 2, Rights::of(&[Right::View, Right::Consumers])).await;
        assert_eq!(allowed(&backend, &ann, 1).await, Rights::NONE);
        groups(&[1]).await.unwrap();
        assert_eq!(allowed(&backend, &ann, 1).await, Rights::READ);
        groups(&[1, 2]).await.unwrap();
        let both = Rights::READ.and(Rights::of(&[Right::Consumers]));
        assert_eq!(allowed(&backend, &ann, 1).await, both);
        give(&backend, 1, 0, Rights::of(&[Right::Keys])).await;
        let all = both.and(Rights::of(&[Right::Keys]));
        assert_eq!(allowed(&backend, &ann, 1).await, all);
        // Out of the groups, their own stay.
        groups(&[]).await.unwrap();
        let own = Rights::of(&[Right::View, Right::Keys]);
        assert_eq!(allowed(&backend, &ann, 1).await, own);
    }

    #[tokio::test]
    async fn read_only_holds_for_everybody() {
        let (backend, _dir) = backend().await;
        let harmless = Rights::of(&[Right::View, Right::Read, Right::Configure]);
        for who in [Caller::Local, Caller::User(UserId(1))] {
            assert_eq!(allowed(&backend, &who, 1).await, Rights::ALL);
            assert_eq!(allowed(&backend, &who, 2).await, harmless);
            assert!(backend.allow(&who, Needs::Admin, None).await.is_ok());
        }
    }

    #[tokio::test]
    async fn nobody_and_the_disabled_are_signed_out() {
        let (backend, _dir) = backend().await;
        for who in [
            Caller::Nobody,
            Caller::User(UserId(3)),
            Caller::User(UserId(42)),
        ] {
            for needs in [Needs::SignedIn, Needs::Admin, Needs::On(Right::View)] {
                let answer = backend.allow(&who, needs, Some(ClusterId(1))).await;
                assert_eq!(answer, Err(ApiError::SignedOut), "{who:?} {needs:?}");
            }
        }
    }
}
