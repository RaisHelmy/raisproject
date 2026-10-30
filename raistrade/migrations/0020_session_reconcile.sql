-- moomoo paper reconciliation: an open issue pauses the session's robots until the user approves,
-- and the approved outside positions (bought in the moomoo app or by the agent bundle) become the baseline.
ALTER TABLE sessions ADD COLUMN issue TEXT;
ALTER TABLE sessions ADD COLUMN baseline TEXT;
-- Paper sessions have no binary account (their start was wrongly copied from the demo accounts).
UPDATE sessions SET start_binary = 0, end_binary = CASE WHEN end_binary IS NULL THEN NULL ELSE 0 END WHERE agent_id IS NOT NULL;
