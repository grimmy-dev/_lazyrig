-- Step 5: the model's step list for the work at hand.

ALTER TABLE sessions ADD COLUMN todo TEXT;                     -- JSON: [[done, text], ...], in order
