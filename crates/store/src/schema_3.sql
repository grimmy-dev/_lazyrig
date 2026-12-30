-- Step 3: one summary that stands for the oldest turns of a session.

ALTER TABLE sessions ADD COLUMN archive_fold TEXT;             -- JSON: first, upto, turns, text
