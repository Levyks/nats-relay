-- Users whose password an LDAP directory checks. Their own `password` is empty, which
-- no password matches.
ALTER TABLE users ADD COLUMN ldap BOOLEAN NOT NULL DEFAULT 0;
