-- Each person's favourites, hidden games, tags and custom fields; smart shelves' rules.
CREATE TABLE game_marks (
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  game_key TEXT NOT NULL,
  favourite INTEGER NOT NULL DEFAULT 0,
  hidden INTEGER NOT NULL DEFAULT 0,
  tags TEXT NOT NULL DEFAULT '[]',
  fields TEXT NOT NULL DEFAULT '{}',
  updated_at TEXT NOT NULL,
  PRIMARY KEY (user_id, game_key)
);
ALTER TABLE shelves ADD COLUMN rules TEXT;
