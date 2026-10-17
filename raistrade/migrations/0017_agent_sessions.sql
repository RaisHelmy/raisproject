-- Sessions bound to an OpenD agent trade the moomoo PAPER account: robots decide on real moomoo bars
-- (uploaded by the agent) and send their orders through it.
ALTER TABLE sessions ADD COLUMN agent_id INTEGER;
ALTER TABLE orders ADD COLUMN agent_id INTEGER;
CREATE TABLE IF NOT EXISTS agent_candles (
  agent_id INTEGER NOT NULL, code TEXT NOT NULL, ktype TEXT NOT NULL, candles TEXT NOT NULL, updated_at INTEGER NOT NULL,
  PRIMARY KEY (agent_id, code, ktype)
);
