-- Manual orders from the RaisTrade ticket are agent commands with parameters (order ticket, cancel, quote).
ALTER TABLE agent_commands ADD COLUMN params TEXT;
