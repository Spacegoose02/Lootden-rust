-- A PC's name is held by the app that has its key: set once the app sends the key back.
ALTER TABLE pcs ADD COLUMN key_bound INTEGER NOT NULL DEFAULT 0;
