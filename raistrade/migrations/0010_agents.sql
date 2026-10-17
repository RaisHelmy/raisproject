-- moomoo OpenD agents running on the user's hosts, and the jobs RaisTrade queues for them.
CREATE TABLE agents (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL,
  token_hash TEXT NOT NULL,
  token_hint TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  last_seen INTEGER,
  version TEXT,
  host TEXT,
  opend TEXT,
  last_checks TEXT,
  last_checks_at INTEGER
);
CREATE TABLE agent_commands (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  agent_id INTEGER NOT NULL,
  kind TEXT NOT NULL,
  status TEXT NOT NULL,              -- QUEUED | SENT | DONE | ERROR
  result TEXT,
  created_at INTEGER NOT NULL,
  sent_at INTEGER,
  done_at INTEGER
);
CREATE INDEX idx_agent_cmd ON agent_commands(agent_id, status);
