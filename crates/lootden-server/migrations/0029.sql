-- LootDen games each PC streams with Sunshine.
ALTER TABLE pcs ADD COLUMN stream_games TEXT NOT NULL DEFAULT '[]';
