-- Step 1. Later steps only add. SQLite adds a column at the end of a row, so `messages` has its small
-- columns from the start: a query for them then never reads past `content`.

CREATE TABLE sessions (
  id         TEXT PRIMARY KEY,
  parent     TEXT REFERENCES sessions(id) ON DELETE CASCADE,   -- NULL for a session
  kind       TEXT NOT NULL CHECK (kind IN ('session', 'subsession', 'subagent')),
  status     TEXT NOT NULL,                                    -- active, closed, cancelled, error
  provider   TEXT NOT NULL,
  model      TEXT NOT NULL,
  created_at INTEGER NOT NULL,                                 -- all times: ms since 1970
  updated_at INTEGER NOT NULL,
  ended_at   INTEGER
) STRICT;
CREATE INDEX sessions_list     ON sessions(kind, updated_at);
CREATE INDEX sessions_children ON sessions(parent);

CREATE TABLE messages (
  id          INTEGER PRIMARY KEY,
  session     TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  conv        INTEGER NOT NULL,                                -- counts up per session, from 0
  role        TEXT NOT NULL,                                   -- user, assistant, handoff
  at          INTEGER NOT NULL,
  duration    INTEGER,                                         -- assistant only, ms
  steer_at    INTEGER,
  provider    TEXT,                                            -- this and the counts: assistant only
  model       TEXT,
  input       INTEGER,
  output      INTEGER,
  cache_read  INTEGER,
  cache_write INTEGER,
  handoff     INTEGER REFERENCES messages(id) ON DELETE SET NULL,
  span        TEXT,                                            -- JSON
  digest      TEXT,
  tools       TEXT,                                            -- JSON
  content     TEXT NOT NULL
) STRICT;
-- Holds the row id too, so it gives one session's lines in order, from any line on.
CREATE INDEX messages_session ON messages(session);
CREATE INDEX messages_handoff ON messages(handoff) WHERE handoff IS NOT NULL;
