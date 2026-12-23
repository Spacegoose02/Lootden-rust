-- Guides and links on a game's page: shared ones an admin adds (user_id NULL) and each
-- profile's own. A link has a url; a written guide has a body; one can have both.
CREATE TABLE game_guides (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  game_id TEXT NOT NULL,
  user_id INTEGER REFERENCES users(id) ON DELETE CASCADE,
  title TEXT NOT NULL,
  url TEXT,
  body TEXT,
  created_by INTEGER REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX game_guides_game ON game_guides (game_id);
