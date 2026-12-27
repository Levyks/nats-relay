-- Everything Relay remembers by itself. What is in NATS stays in NATS.

CREATE TABLE users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
    -- An Argon2 hash.
    password TEXT NOT NULL,
    admin BOOLEAN NOT NULL DEFAULT 0,
    can_add_clusters BOOLEAN NOT NULL DEFAULT 0,
    disabled BOOLEAN NOT NULL DEFAULT 0,
    created_ms BIGINT NOT NULL
);

CREATE TABLE sessions (
    -- SHA-256 of the token in the cookie, so that a copy of this file signs nobody in.
    token_hash TEXT PRIMARY KEY NOT NULL,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_ms BIGINT NOT NULL,
    seen_ms BIGINT NOT NULL
);
CREATE INDEX sessions_by_user ON sessions (user_id);

CREATE TABLE clusters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
    -- A `ClusterConfig` without its secrets, as JSON.
    config TEXT NOT NULL,
    -- The secrets, encrypted with the key of this installation.
    secrets BLOB,
    production BOOLEAN NOT NULL DEFAULT 0,
    read_only BOOLEAN NOT NULL DEFAULT 0,
    created_ms BIGINT NOT NULL
);

CREATE TABLE grants (
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    cluster_id INTEGER NOT NULL REFERENCES clusters (id) ON DELETE CASCADE,
    level TEXT NOT NULL CHECK (level IN ('view', 'publish', 'manage')),
    PRIMARY KEY (user_id, cluster_id)
);
CREATE INDEX grants_by_cluster ON grants (cluster_id);

CREATE TABLE schemas (
    cluster_id INTEGER NOT NULL REFERENCES clusters (id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    source TEXT NOT NULL,
    changed_ms BIGINT NOT NULL,
    PRIMARY KEY (cluster_id, path)
);

CREATE TABLE profiles (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    cluster_id INTEGER NOT NULL REFERENCES clusters (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT 1,
    -- `calls` and `mappings` of a `Profile`, as JSON.
    body TEXT NOT NULL
);
CREATE INDEX profiles_by_cluster ON profiles (cluster_id);

CREATE TABLE drafts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    cluster_id INTEGER NOT NULL REFERENCES clusters (id) ON DELETE CASCADE,
    -- NULL on the desktop.
    owner_id INTEGER REFERENCES users (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    -- A `Draft`, as JSON.
    body TEXT NOT NULL,
    request BOOLEAN NOT NULL DEFAULT 0,
    shared BOOLEAN NOT NULL DEFAULT 0,
    changed_ms BIGINT NOT NULL
);
CREATE INDEX drafts_by_cluster ON drafts (cluster_id);

-- What people did through Relay. Names, not references: it outlives them.
CREATE TABLE audit (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms BIGINT NOT NULL,
    user_name TEXT NOT NULL,
    cluster_name TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT NOT NULL,
    error TEXT
);
