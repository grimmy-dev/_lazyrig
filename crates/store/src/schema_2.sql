-- Step 2: one row per finished tool call. Its output is not kept.

CREATE TABLE tools (
  id       INTEGER PRIMARY KEY,
  session  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  conv     INTEGER NOT NULL,
  name     TEXT NOT NULL,
  status   TEXT NOT NULL,                                      -- success, error
  at       INTEGER NOT NULL,                                   -- when it ended
  duration INTEGER NOT NULL,                                   -- ms
  bytes    INTEGER NOT NULL,                                   -- size of its output
  args     TEXT NOT NULL                                       -- the model's JSON, cut when very long
) STRICT;
CREATE INDEX tools_session ON tools(session);
