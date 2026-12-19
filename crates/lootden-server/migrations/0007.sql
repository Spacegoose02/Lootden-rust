-- The household wishlist: synced from Steam, filled by RSS list feeds or added by hand.
CREATE TABLE wishlist (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  title TEXT NOT NULL,
  title_key TEXT NOT NULL UNIQUE,
  steam_app_id INTEGER,
  url TEXT,
  image TEXT,
  release_date TEXT,
  date_text TEXT,
  sources TEXT NOT NULL DEFAULT '[]',
  added_at TEXT NOT NULL,
  hidden INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE wishlist_feeds (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  url TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  checked_at TEXT,
  error TEXT,
  item_count INTEGER NOT NULL DEFAULT 0
);
-- Dates people add to the release calendar themselves.
CREATE TABLE calendar_entries (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  title TEXT NOT NULL,
  date TEXT NOT NULL,
  note TEXT,
  url TEXT,
  created_by INTEGER,
  created_at TEXT NOT NULL
);
