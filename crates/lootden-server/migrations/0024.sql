-- Bandit's web searches per person per day (each one is billed by Anthropic).
ALTER TABLE helper_usage ADD COLUMN searches INTEGER NOT NULL DEFAULT 0;
