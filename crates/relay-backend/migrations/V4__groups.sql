CREATE TABLE user_groups (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
    created_ms BIGINT NOT NULL
);

CREATE TABLE members (
    group_id INTEGER NOT NULL REFERENCES user_groups (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    PRIMARY KEY (group_id, user_id)
);
CREATE INDEX members_by_user ON members (user_id);

-- What a user or a group may do on a cluster. A user has their own rights and those of
-- all their groups.
CREATE TABLE cluster_access (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    cluster_id INTEGER NOT NULL REFERENCES clusters (id) ON DELETE CASCADE,
    user_id INTEGER REFERENCES users (id) ON DELETE CASCADE,
    group_id INTEGER REFERENCES user_groups (id) ON DELETE CASCADE,
    -- Names of rights, with a space between them.
    rights TEXT NOT NULL,
    CHECK ((user_id IS NULL) <> (group_id IS NULL))
);
CREATE UNIQUE INDEX cluster_access_of_user ON cluster_access (cluster_id, user_id);
CREATE UNIQUE INDEX cluster_access_of_group ON cluster_access (cluster_id, group_id);
CREATE INDEX cluster_access_by_user ON cluster_access (user_id);
CREATE INDEX cluster_access_by_group ON cluster_access (group_id);

-- The three levels that there were, with exactly what they allowed.
INSERT INTO cluster_access (cluster_id, user_id, rights)
SELECT cluster_id, user_id, CASE level
    WHEN 'manage' THEN 'view read publish keys consumers streams delete configure'
    WHEN 'publish' THEN 'view read publish keys'
    ELSE 'view read'
END FROM grants;
DROP TABLE grants;
