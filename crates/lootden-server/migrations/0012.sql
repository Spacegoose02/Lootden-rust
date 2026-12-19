-- Download links a release source lists for a release (JSON), so Discover can fetch it directly.
ALTER TABLE source_items ADD COLUMN downloads TEXT;
