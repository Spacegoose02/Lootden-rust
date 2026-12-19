-- LootDen games installed on each PC with the version it knows they're at, to spot PCs with newer copies.
ALTER TABLE pcs ADD COLUMN copies TEXT NOT NULL DEFAULT '[]';
