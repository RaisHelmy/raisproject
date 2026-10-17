-- RaisTrade's half of the real-trading permission (the host's half is `raistrade-agent allow-live`).
ALTER TABLE agents ADD COLUMN live_enabled INTEGER NOT NULL DEFAULT 0;
ALTER TABLE agents ADD COLUMN live_changed_at INTEGER;
