// Written by `queria generate` from the database's schema. Changes here are lost.

use queria_sqlite::prelude::*;

#[table("audit")]
#[derive(Clone, Debug, PartialEq)]
pub struct AuditRow {
    #[key]
    #[default]
    pub id: i64,
    pub at_ms: i64,
    pub user_name: String,
    pub cluster_name: String,
    pub action: String,
    pub target: String,
    pub error: Option<String>,
    pub token: Option<String>,
    #[default]
    pub room: i64,
}

#[table("cluster_access")]
#[derive(Clone, Debug, PartialEq)]
pub struct ClusterAccessRow {
    #[key]
    #[default]
    pub id: i64,
    #[belongs_to(Cluster)]
    pub cluster_id: i64,
    #[belongs_to(User)]
    pub user_id: Option<i64>,
    #[belongs_to(UserGroup)]
    pub group_id: Option<i64>,
    pub rights: String,
}

#[table("clusters")]
#[derive(Clone, Debug, PartialEq)]
pub struct Cluster {
    #[key]
    #[default]
    pub id: i64,
    pub name: String,
    pub config: String,
    pub secrets: Option<Vec<u8>>,
    #[default]
    pub production: bool,
    #[default]
    pub read_only: bool,
    pub created_ms: i64,
}

#[table("drafts")]
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    #[key]
    #[default]
    pub id: i64,
    #[belongs_to(Cluster)]
    pub cluster_id: i64,
    #[belongs_to(User)]
    pub owner_id: Option<i64>,
    pub name: String,
    pub body: String,
    #[default]
    pub request: bool,
    #[default]
    pub shared: bool,
    pub changed_ms: i64,
}

#[table("members")]
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    #[key]
    #[belongs_to(UserGroup)]
    pub group_id: i64,
    #[key]
    #[belongs_to(User)]
    pub user_id: i64,
}

#[table("preferences")]
#[derive(Clone, Debug, PartialEq)]
pub struct Preference {
    #[key]
    #[default]
    pub id: i64,
    #[belongs_to(User)]
    pub user_id: Option<i64>,
    pub theme: Option<String>,
    pub language: Option<String>,
}

#[table("profiles")]
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    #[key]
    #[default]
    pub id: i64,
    #[belongs_to(Cluster)]
    pub cluster_id: i64,
    pub name: String,
    #[default]
    pub enabled: bool,
    pub body: String,
}

#[table("schemas")]
#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    #[key]
    #[belongs_to(Cluster)]
    pub cluster_id: i64,
    #[key]
    pub path: String,
    pub source: String,
    pub changed_ms: i64,
}

#[table("sessions")]
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    #[key]
    pub token_hash: String,
    #[belongs_to(User)]
    pub user_id: i64,
    pub created_ms: i64,
    pub seen_ms: i64,
}

#[table("token_access")]
#[derive(Clone, Debug, PartialEq)]
pub struct TokenAccessRow {
    #[key]
    #[belongs_to(Token)]
    pub token_id: i64,
    #[key]
    #[belongs_to(Cluster)]
    pub cluster_id: i64,
    pub rights: String,
}

#[table("tokens")]
#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    #[key]
    #[default]
    pub id: i64,
    #[belongs_to(User)]
    pub user_id: i64,
    pub name: String,
    pub token_hash: String,
    pub created_ms: i64,
    pub expires_ms: i64,
    pub used_ms: Option<i64>,
}

#[table("user_groups")]
#[derive(Clone, Debug, PartialEq)]
pub struct UserGroup {
    #[key]
    #[default]
    pub id: i64,
    pub name: String,
    pub created_ms: i64,
}

#[table("users")]
#[derive(Clone, Debug, PartialEq)]
pub struct User {
    #[key]
    #[default]
    pub id: i64,
    pub name: String,
    pub password: String,
    #[default]
    pub admin: bool,
    #[default]
    pub can_add_clusters: bool,
    #[default]
    pub disabled: bool,
    pub created_ms: i64,
    #[default]
    pub ldap: bool,
}

/// Every table above, for `check_schema`.
pub const TABLES: &[&queria_sqlite::TableInfo] = &[
    AuditRow::TABLE,
    ClusterAccessRow::TABLE,
    Cluster::TABLE,
    Draft::TABLE,
    Member::TABLE,
    Preference::TABLE,
    Profile::TABLE,
    Schema::TABLE,
    Session::TABLE,
    TokenAccessRow::TABLE,
    Token::TABLE,
    UserGroup::TABLE,
    User::TABLE,
];

/// The files in the migrations folder, for `migrate`.
pub const MIGRATIONS: &[queria_sqlite::Migration<'static>] = queria_sqlite::migrations![
    "../migrations/V1__first.sql",
    "../migrations/V2__preferences.sql",
    "../migrations/V3__ldap.sql",
    "../migrations/V4__groups.sql",
    "../migrations/V5__tokens.sql",
    "../migrations/V6__audit.sql",
];
