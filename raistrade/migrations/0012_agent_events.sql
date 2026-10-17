-- Agent event buffer replay (phase 3): fills, order updates, OpenD state, degraded-mode actions.
CREATE TABLE IF NOT EXISTS agent_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  agent_id INTEGER NOT NULL,
  epoch TEXT NOT NULL,
  seq INTEGER NOT NULL,
  at INTEGER NOT NULL,
  kind TEXT NOT NULL,
  data TEXT,
  received_at INTEGER NOT NULL,
  UNIQUE (agent_id, epoch, seq)
);
CREATE INDEX IF NOT EXISTS idx_agent_events_agent ON agent_events (agent_id, id);
ALTER TABLE agents ADD COLUMN event_epoch TEXT;
ALTER TABLE agents ADD COLUMN event_seq INTEGER NOT NULL DEFAULT 0;
