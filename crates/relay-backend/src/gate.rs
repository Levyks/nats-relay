//! Who may do what. Every question and every listener passes here.

use crate::schema::{clusters, grants, users};
use crate::{Backend, Result};
use queria_sqlite::prelude::queries;
use relay_api::{ApiError, Caller, ClusterId, Gate, Level, Needs, UserId};

/// What the database says about a user.
pub(crate) struct Standing {
    pub name: String,
    pub admin: bool,
    pub can_add_clusters: bool,
}

pub(crate) fn level_name(level: Level) -> &'static str {
    match level {
        Level::View => "view",
        Level::Publish => "publish",
        Level::Manage => "manage",
    }
}

pub(crate) fn level_of(name: &str) -> Option<Level> {
    match name {
        "view" => Some(Level::View),
        "publish" => Some(Level::Publish),
        "manage" => Some(Level::Manage),
        _ => None,
    }
}

#[queries]
impl Backend {
    /// `None` for the person at the desktop. Read anew each time, so that a change
    /// of rights holds at once.
    pub(crate) async fn standing(&self, who: &Caller) -> Result<Option<Standing>> {
        let id = match who {
            Caller::Local => return Ok(None),
            Caller::Nobody => return Err(ApiError::SignedOut),
            Caller::User(UserId(id)) => *id,
        };
        let user = self
            .store
            .run(move |db| users().filter(|u| u.id == id && !u.disabled).optional(db))
            .await?
            .ok_or(ApiError::SignedOut)?;
        Ok(Some(Standing {
            name: user.name,
            admin: user.admin,
            can_add_clusters: user.admin || user.can_add_clusters,
        }))
    }

    /// The caller's level on a cluster, and whether it is read-only. A cluster that
    /// the caller has no access to is said not to exist.
    pub(crate) async fn level(&self, who: &Caller, cluster: ClusterId) -> Result<(Level, bool)> {
        let standing = self.standing(who).await?;
        let user = match who {
            Caller::User(UserId(id)) => *id,
            _ => 0,
        };
        let ClusterId(id) = cluster;
        let (read_only, grant) = self
            .store
            .run(move |db| {
                let read_only = clusters()
                    .filter(|c| c.id == id)
                    .select(|c| c.read_only)
                    .optional(db)?;
                let grant = grants()
                    .filter(|g| g.cluster_id == id && g.user_id == user)
                    .select(|g| g.level)
                    .optional(db)?;
                Ok((read_only, grant))
            })
            .await?;
        let unknown = || ApiError::NotFound("There is no such cluster.".into());
        let read_only = read_only.ok_or_else(unknown)?;
        let level = match standing {
            None => Level::Manage,
            Some(standing) if standing.admin => Level::Manage,
            Some(_) => grant.as_deref().and_then(level_of).ok_or_else(unknown)?,
        };
        Ok((level, read_only))
    }
}

impl Gate for Backend {
    async fn allow(&self, who: &Caller, needs: Needs, cluster: Option<ClusterId>) -> Result<()> {
        let least = match needs {
            Needs::Anyone => return Ok(()),
            Needs::SignedIn => return self.standing(who).await.map(drop),
            Needs::Admin => {
                return match self.standing(who).await? {
                    Some(standing) if !standing.admin => Err(ApiError::Forbidden(
                        "Only an administrator may do this.".into(),
                    )),
                    _ => Ok(()),
                };
            }
            Needs::View => Level::View,
            Needs::Publish => Level::Publish,
            Needs::Manage | Needs::Configure => Level::Manage,
        };
        let cluster =
            cluster.ok_or_else(|| ApiError::Internal("the question names no cluster".into()))?;
        let (level, read_only) = self.level(who, cluster).await?;
        if level < least {
            return Err(ApiError::Forbidden(match least {
                Level::Publish => "You may only look at this cluster.".into(),
                _ => "You may not manage this cluster.".into(),
            }));
        }
        if read_only && matches!(needs, Needs::Publish | Needs::Manage) {
            return Err(ApiError::Forbidden(
                "This cluster is read-only in Relay. Its settings can change that.".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
#[queries]
mod tests {
    use super::*;
    use crate::Config;
    use crate::schema::{Cluster, Grant, User};
    use queria_sqlite::prelude::*;

    async fn backend() -> (Backend, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let backend = Backend::open(Config {
            data_dir,
            key: Some([1; 32]),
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

    async fn grant(backend: &Backend, cluster: i64, level: Level) {
        let level = level_name(level);
        backend
            .store
            .run(move |db| {
                grants()
                    .filter(|g| g.cluster_id == cluster && g.user_id == 2)
                    .delete(db)?;
                insert!(Grant {
                    user_id: 2,
                    cluster_id: cluster,
                    level
                })
                .run(db)?;
                Ok(())
            })
            .await
            .unwrap();
    }

    const ALL: [Needs; 4] = [Needs::View, Needs::Publish, Needs::Manage, Needs::Configure];

    async fn allowed(backend: &Backend, who: &Caller, cluster: i64) -> Vec<bool> {
        let mut out = Vec::new();
        for needs in ALL {
            out.push(
                backend
                    .allow(who, needs, Some(ClusterId(cluster)))
                    .await
                    .is_ok(),
            );
        }
        out
    }

    #[tokio::test]
    async fn a_level_includes_the_ones_before_it_and_nothing_else() {
        let (backend, _dir) = backend().await;
        let ann = Caller::User(UserId(2));
        // Without a grant the cluster does not even exist.
        let error = backend
            .allow(&ann, Needs::View, Some(ClusterId(1)))
            .await
            .unwrap_err();
        let none = backend
            .allow(&ann, Needs::View, Some(ClusterId(99)))
            .await
            .unwrap_err();
        assert_eq!(error, none);
        for (level, expected) in [
            (Level::View, [true, false, false, false]),
            (Level::Publish, [true, true, false, false]),
            (Level::Manage, [true, true, true, true]),
        ] {
            grant(&backend, 1, level).await;
            assert_eq!(allowed(&backend, &ann, 1).await, expected, "{level:?}");
        }
        assert_eq!(
            allowed(&backend, &ann, 2).await,
            [false; 4],
            "a grant is for one cluster"
        );
        assert!(backend.allow(&ann, Needs::Admin, None).await.is_err());
    }

    #[tokio::test]
    async fn read_only_holds_for_everybody() {
        let (backend, _dir) = backend().await;
        for who in [Caller::Local, Caller::User(UserId(1))] {
            assert_eq!(allowed(&backend, &who, 1).await, [true; 4]);
            assert_eq!(allowed(&backend, &who, 2).await, [true, false, false, true]);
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
            for needs in [Needs::SignedIn, Needs::Admin, Needs::View] {
                let answer = backend.allow(&who, needs, Some(ClusterId(1))).await;
                assert_eq!(answer, Err(ApiError::SignedOut), "{who:?} {needs:?}");
            }
        }
    }
}
