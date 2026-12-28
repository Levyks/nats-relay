//! Groups of users, and what users and groups may do on a cluster.

use crate::schema::{
    ClusterAccessRow, Member, UserGroup, cluster_access, members, user_groups, users,
};
use crate::{Backend, Result, now};
use queria_sqlite::prelude::*;
use relay_api::access::*;
use relay_api::{ApiError, Caller, Code, Handle, Rights};
use std::collections::HashMap;

/// Groups of one installation.
const MOST: i64 = 1000;

fn no_such_group() -> ApiError {
    ApiError::NotFound(Code::NoGroup.say())
}

fn by_name<T>(list: &mut [T], name: impl Fn(&T) -> &str) {
    list.sort_by_key(|one| name(one).to_lowercase());
}

impl Handle<GroupList> for Backend {
    #[queries]
    async fn handle(&self, _: &Caller, _: GroupList) -> Result<Vec<Group>> {
        let (groups, all) = self
            .store
            .run(|db| {
                Ok((
                    user_groups().everything().to_vec(db)?,
                    members().everything().to_vec(db)?,
                ))
            })
            .await?;
        let mut inside: HashMap<i64, Vec<UserId>> = HashMap::new();
        for member in all {
            let group = inside.entry(member.group_id).or_default();
            group.push(UserId(member.user_id));
        }
        let mut list: Vec<Group> = groups
            .into_iter()
            .map(|row| Group {
                id: GroupId(row.id),
                name: row.name,
                members: inside.remove(&row.id).unwrap_or_default(),
            })
            .collect();
        by_name(&mut list, |group| &group.name);
        Ok(list)
    }
}

impl Handle<GroupSave> for Backend {
    #[queries]
    async fn handle(&self, _: &Caller, op: GroupSave) -> Result<Group> {
        let name = super::access::valid_name(&op.name)?;
        let mut wanted = op.members;
        wanted.sort_unstable();
        wanted.dedup();
        let old = op.id.map(|GroupId(id)| id);
        let created_ms = now().0;
        self.store
            .run(move |db| {
                db.write(|tx| {
                    let taken = user_groups().filter(|g| g.name == name).optional(tx)?;
                    if taken.is_some_and(|g| Some(g.id) != old) {
                        return Ok(Err(ApiError::Conflict(Code::GroupNameTaken.say())));
                    }
                    let id = match old {
                        Some(id) => {
                            if !user_groups().filter(|g| g.id == id).exists(tx)? {
                                return Ok(Err(no_such_group()));
                            }
                            user_groups()
                                .filter(|g| g.id == id)
                                .update(tx, |g| [g.name.set(name.clone())])?;
                            id
                        }
                        None => {
                            if user_groups().everything().count(tx)? >= MOST {
                                let error = ApiError::Invalid("There are too many groups.".into());
                                return Ok(Err(error));
                            }
                            insert!(UserGroup {
                                name: name.clone(),
                                created_ms
                            })
                            .id(tx)?
                        }
                    };
                    members().filter(|m| m.group_id == id).delete(tx)?;
                    let mut inside = Vec::new();
                    for UserId(user_id) in wanted.iter().copied() {
                        // Somebody may have been deleted while the group was edited.
                        if users().filter(|u| u.id == user_id).exists(tx)? {
                            insert!(Member {
                                group_id: id,
                                user_id
                            })
                            .run(tx)?;
                            inside.push(UserId(user_id));
                        }
                    }
                    Ok(Ok(Group {
                        id: GroupId(id),
                        name: name.clone(),
                        members: inside,
                    }))
                })
            })
            .await?
    }
}

impl Handle<GroupDelete> for Backend {
    #[queries]
    async fn handle(&self, _: &Caller, op: GroupDelete) -> Result<()> {
        let GroupId(id) = op.id;
        self.store
            .run(move |db| {
                if !user_groups().filter(|g| g.id == id).exists(db)? {
                    return Ok(Err(no_such_group()));
                }
                // Who was in it and what it might do go with the row.
                user_groups().filter(|g| g.id == id).delete(db)?;
                Ok(Ok(()))
            })
            .await?
    }
}

impl Handle<AccessList> for Backend {
    #[queries]
    async fn handle(&self, who: &Caller, op: AccessList) -> Result<Vec<Access>> {
        let cluster = op.cluster;
        let id = cluster.0;
        let given = self
            .store
            .run(move |db| cluster_access().filter(|a| a.cluster_id == id).to_vec(db))
            .await?;
        // In the order of the names: groups first, then users.
        let names = self.handle(who, AccessNames { cluster }).await?;
        Ok(names
            .into_iter()
            .filter_map(|(holder, name)| {
                let row = given.iter().find(|row| match holder {
                    Holder::User(UserId(id)) => row.user_id == Some(id),
                    Holder::Group(GroupId(id)) => row.group_id == Some(id),
                })?;
                Some(Access {
                    holder,
                    name,
                    rights: Rights::from_text(&row.rights),
                })
            })
            .collect())
    }
}

impl Handle<AccessNames> for Backend {
    #[queries]
    async fn handle(&self, _: &Caller, _: AccessNames) -> Result<Vec<(Holder, String)>> {
        let (groups, people) = self
            .store
            .run(|db| {
                Ok((
                    user_groups().everything().to_vec(db)?,
                    users().everything().to_vec(db)?,
                ))
            })
            .await?;
        let mut groups: Vec<_> = groups
            .into_iter()
            .map(|g| (Holder::Group(GroupId(g.id)), g.name))
            .collect();
        let mut people: Vec<_> = people
            .into_iter()
            .map(|u| (Holder::User(UserId(u.id)), u.name))
            .collect();
        by_name(&mut groups, |(_, name)| name);
        by_name(&mut people, |(_, name)| name);
        groups.append(&mut people);
        Ok(groups)
    }
}

impl Handle<AccessSet> for Backend {
    #[queries]
    async fn handle(&self, _: &Caller, op: AccessSet) -> Result<()> {
        let cluster_id = op.cluster.0;
        let (user_id, group_id) = match op.holder {
            Holder::User(UserId(id)) => (Some(id), None),
            Holder::Group(GroupId(id)) => (None, Some(id)),
        };
        let rights = op.rights.map(Rights::complete).filter(|r| !r.is_empty());
        self.store
            .run(move |db| {
                db.write(|tx| {
                    if let Some(id) = user_id {
                        if !users().filter(|u| u.id == id).exists(tx)? {
                            return Ok(Err(ApiError::NotFound(Code::NoUser.say())));
                        }
                        cluster_access()
                            .filter(|a| a.cluster_id == cluster_id && a.user_id == id)
                            .delete(tx)?;
                    }
                    if let Some(id) = group_id {
                        if !user_groups().filter(|g| g.id == id).exists(tx)? {
                            return Ok(Err(no_such_group()));
                        }
                        cluster_access()
                            .filter(|a| a.cluster_id == cluster_id && a.group_id == id)
                            .delete(tx)?;
                    }
                    if let Some(rights) = rights {
                        insert!(ClusterAccessRow {
                            cluster_id,
                            user_id,
                            group_id,
                            rights: rights.text()
                        })
                        .run(tx)?;
                    }
                    Ok(Ok(()))
                })
            })
            .await?
    }
}
