-- Which account of the agent RaisTrade shows: 'paper' (default) or 'real' (read-only view).
ALTER TABLE agents ADD COLUMN account_mode TEXT NOT NULL DEFAULT 'paper';
