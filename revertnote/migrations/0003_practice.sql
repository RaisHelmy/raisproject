-- Guides the user has marked "I've practised this" (wudu, salah, ghusl).
CREATE TABLE practice (
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  key     TEXT NOT NULL,
  done_at INTEGER NOT NULL,
  PRIMARY KEY (user_id, key)
);
