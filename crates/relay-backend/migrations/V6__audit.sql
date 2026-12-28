-- Which limit an entry counts for: 0 what was changed, 1 what a program read, 2 signing in.
ALTER TABLE audit ADD COLUMN room INTEGER NOT NULL DEFAULT 0;
UPDATE audit SET room = 2 WHERE action IN ('SignIn', 'SignOut');
CREATE INDEX audit_by_room ON audit (room, id);

-- Each keeps its newest entries, so that much of one pushes out nothing of another. Looked
-- at now and then only, for it takes a walk over all that are kept.
DROP TRIGGER audit_bounded;
CREATE TRIGGER audit_bounded AFTER INSERT ON audit WHEN NEW.id % 100 = 0 BEGIN
    DELETE FROM audit WHERE room = 0 AND id <= (
        SELECT id FROM audit WHERE room = 0 ORDER BY id DESC LIMIT 1 OFFSET 100000);
    DELETE FROM audit WHERE room = 1 AND id <= (
        SELECT id FROM audit WHERE room = 1 ORDER BY id DESC LIMIT 1 OFFSET 50000);
    DELETE FROM audit WHERE room = 2 AND id <= (
        SELECT id FROM audit WHERE room = 2 ORDER BY id DESC LIMIT 1 OFFSET 20000);
END;
