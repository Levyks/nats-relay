-- What programs show instead of a session. A token has rights of its own, and counts
-- for no more than its user may do.
CREATE TABLE tokens (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    -- SHA-256 of the token, so that a copy of this file lets nobody in.
    token_hash TEXT NOT NULL UNIQUE,
    created_ms BIGINT NOT NULL,
    expires_ms BIGINT NOT NULL,
    used_ms BIGINT
);
CREATE INDEX tokens_by_user ON tokens (user_id);

CREATE TABLE token_access (
    token_id INTEGER NOT NULL REFERENCES tokens (id) ON DELETE CASCADE,
    cluster_id INTEGER NOT NULL REFERENCES clusters (id) ON DELETE CASCADE,
    -- Names of rights, with a space between them.
    rights TEXT NOT NULL,
    PRIMARY KEY (token_id, cluster_id)
);
CREATE INDEX token_access_by_cluster ON token_access (cluster_id);

-- The name of the token, for what a program did.
ALTER TABLE audit ADD COLUMN token TEXT;
