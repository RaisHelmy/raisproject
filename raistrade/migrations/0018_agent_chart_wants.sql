-- Charts open on the moomoo paper ticket: the agent streams real moomoo bars for them while someone is watching.
CREATE TABLE IF NOT EXISTS agent_chart_wants (
  agent_id INTEGER NOT NULL, code TEXT NOT NULL, ktype TEXT NOT NULL, until INTEGER NOT NULL,
  PRIMARY KEY (agent_id, code, ktype)
);
