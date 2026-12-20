CREATE TABLE games (
  id TEXT PRIMARY KEY,
  source TEXT NOT NULL UNIQUE,
  added_at TEXT NOT NULL,
  removed_at TEXT,
  title_override TEXT,
  kid_safe_override INTEGER,
  controller_override TEXT
);

CREATE TABLE metadata (
  game_id TEXT PRIMARY KEY REFERENCES games(id) ON DELETE CASCADE,
  provider TEXT NOT NULL,
  provider_id TEXT NOT NULL,
  name TEXT NOT NULL,
  summary TEXT,
  cover_url TEXT,
  screenshots TEXT NOT NULL DEFAULT '[]',
  genres TEXT NOT NULL DEFAULT '[]',
  themes TEXT NOT NULL DEFAULT '[]',
  game_modes TEXT NOT NULL DEFAULT '[]',
  release_date TEXT,
  rating REAL,
  age_ratings TEXT NOT NULL DEFAULT '[]',
  controller_support TEXT,
  steam_app_id TEXT,
  locked INTEGER NOT NULL DEFAULT 0,
  fetched_at TEXT NOT NULL
);

-- Remembers failed lookups so unmatched games are not retried on every scan.
CREATE TABLE metadata_attempts (
  game_id TEXT PRIMARY KEY REFERENCES games(id) ON DELETE CASCADE,
  attempted_at TEXT NOT NULL,
  error TEXT
);

CREATE TABLE users (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  username TEXT NOT NULL UNIQUE COLLATE NOCASE,
  display_name TEXT NOT NULL,
  email TEXT COLLATE NOCASE,
  password_hash TEXT,
  role TEXT NOT NULL DEFAULT 'user' CHECK (role IN ('admin', 'user')),
  avatar TEXT NOT NULL,
  kid_mode INTEGER NOT NULL DEFAULT 0,
  oidc_subject TEXT UNIQUE,
  created_at TEXT NOT NULL
);

CREATE TABLE sessions (
  token_hash TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  created_at TEXT NOT NULL,
  expires_at TEXT NOT NULL,
  user_agent TEXT
);

CREATE TABLE api_tokens (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  token_hash TEXT NOT NULL UNIQUE,
  created_at TEXT NOT NULL,
  last_used_at TEXT
);

CREATE TABLE user_games (
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  game_id TEXT NOT NULL,
  device TEXT NOT NULL,
  installed_at TEXT,
  uninstalled_at TEXT,
  install_path TEXT,
  playtime_seconds INTEGER NOT NULL DEFAULT 0,
  last_played_at TEXT,
  PRIMARY KEY (user_id, game_id, device)
);

CREATE TABLE settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
