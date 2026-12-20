-- Store and Xbox console games started from LootDen, so Continue playing has them without waiting for the store's own sync.
CREATE TABLE store_game_plays (
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  addon TEXT NOT NULL,
  external_id TEXT NOT NULL,
  title TEXT,
  played_at TEXT NOT NULL,
  PRIMARY KEY (user_id, addon, external_id)
);
