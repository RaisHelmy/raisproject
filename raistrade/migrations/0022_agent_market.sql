-- Which market an agent instance trades (its moomoo paper account): 'US' or 'HK'. One agent per market,
-- so US and HK paper accounts trade side by side with their own sessions.
ALTER TABLE agents ADD COLUMN market TEXT NOT NULL DEFAULT 'US';
