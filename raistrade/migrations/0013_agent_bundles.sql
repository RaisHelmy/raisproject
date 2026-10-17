-- Phase 4/5: signed strategy bundles per agent; portfolio, engine and metrics reported by the agent.
CREATE TABLE IF NOT EXISTS agent_bundles (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  agent_id INTEGER NOT NULL,
  version INTEGER NOT NULL,
  rules TEXT NOT NULL,
  payload TEXT NOT NULL,
  sig TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  UNIQUE (agent_id, version)
);
ALTER TABLE agents ADD COLUMN portfolio TEXT;
ALTER TABLE agents ADD COLUMN engine TEXT;
ALTER TABLE agents ADD COLUMN metrics TEXT;
