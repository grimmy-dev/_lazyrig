-- Step 7: the skills that are loaded in a session.

ALTER TABLE sessions ADD COLUMN skills TEXT;                   -- JSON: [[name, text], ...], in load order
