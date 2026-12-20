-- Releases seen in the admin's release sources (Settings, Sources).
CREATE TABLE source_items (
  id TEXT PRIMARY KEY,
  source TEXT NOT NULL,
  title TEXT NOT NULL,
  date TEXT,
  platform TEXT,
  url TEXT,
  image TEXT,
  summary TEXT,
  details TEXT,
  seen_at TEXT NOT NULL
);
CREATE INDEX source_items_source ON source_items(source, seen_at);
