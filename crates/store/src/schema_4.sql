-- Step 4: which kept output belongs to a tool call. The text is a file in the session's folder.

ALTER TABLE tools ADD COLUMN output TEXT;                      -- its id, t0000000
