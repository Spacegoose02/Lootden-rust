-- Games people ask for. Approved ones go on the wanted list (wish_id).
CREATE TABLE game_requests (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  title TEXT NOT NULL,
  title_key TEXT NOT NULL,
  url TEXT,
  image TEXT,
  steam_app_id INTEGER,
  note TEXT,
  state TEXT NOT NULL DEFAULT 'pending',
  reason TEXT,
  wish_id INTEGER,
  created_at TEXT NOT NULL,
  decided_at TEXT
);
CREATE INDEX game_requests_user ON game_requests (user_id);
