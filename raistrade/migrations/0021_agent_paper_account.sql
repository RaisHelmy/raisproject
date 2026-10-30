-- Which moomoo paper account the agent trades: NULL = automatic (normal stock paper account),
-- 'competition' = moomoo paper-trading competition account, or an exact account id.
ALTER TABLE agents ADD COLUMN paper_pref TEXT;
