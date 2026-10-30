-- Auto-reconciliation: positions RaisTrade didn't open are adopted by a robot. Guardian robots
-- (exit_only = 1) manage such a position until it is sold and never buy.
ALTER TABLE rules ADD COLUMN exit_only INTEGER NOT NULL DEFAULT 0;
-- Open approval issues are resolved automatically from now on.
UPDATE rules SET status='ACTIVE', stop_reason=NULL WHERE status='PAUSED' AND stop_reason LIKE 'Waiting for your approval%' AND session_id IN (SELECT id FROM sessions WHERE status='ACTIVE');
UPDATE sessions SET issue=NULL WHERE issue IS NOT NULL;
