-- Command protocol: every command has an expiry; SENT commands are never re-sent. Agents report safety state.
ALTER TABLE agent_commands ADD COLUMN expires_at INTEGER;
ALTER TABLE agents ADD COLUMN safety TEXT;
UPDATE agent_commands SET status='EXPIRED' WHERE status IN ('QUEUED','SENT');
