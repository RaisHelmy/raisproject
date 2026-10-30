-- Sessions belong to one account: 'demo' (simulated), 'paper:<agent>' or 'real:<agent>'. Each account has its
-- own ACTIVE session, so demo and moomoo paper runs go on side by side and stopping one leaves the others alone.
ALTER TABLE sessions ADD COLUMN scope TEXT NOT NULL DEFAULT 'demo';
UPDATE sessions SET scope = 'paper:' || agent_id WHERE agent_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS sessions_scope_status ON sessions (scope, status);
