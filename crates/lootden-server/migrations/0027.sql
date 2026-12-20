-- Family game nights: who plays, what, when; a Den Duty family goal can be what earned it.
CREATE TABLE game_nights (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  title TEXT NOT NULL,
  day TEXT NOT NULL,
  time TEXT NOT NULL,
  players TEXT NOT NULL DEFAULT '[]',
  game_id TEXT,
  game_title TEXT,
  note TEXT,
  goal_id TEXT,
  goal_title TEXT,
  goal_icon TEXT,
  created_by INTEGER REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX game_nights_day ON game_nights(day);
