-- Step 6: the name the user gave a session.

ALTER TABLE sessions ADD COLUMN name TEXT;                     -- NULL: shown by its first line
