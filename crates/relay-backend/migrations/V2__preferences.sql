-- What a person chose for the screens.
CREATE TABLE preferences (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    -- NULL on the desktop, where it is the computer's.
    user_id INTEGER REFERENCES users (id) ON DELETE CASCADE,
    theme TEXT CHECK (theme IN ('system', 'light', 'dark')),
    language TEXT CHECK (language IN ('en', 'pt-BR'))
);
CREATE UNIQUE INDEX preferences_by_user ON preferences (user_id);

-- The log keeps the newest 100,000 entries. Ids count up and are never used again.
CREATE TRIGGER audit_bounded AFTER INSERT ON audit BEGIN
    DELETE FROM audit WHERE id <= NEW.id - 100000;
END;
