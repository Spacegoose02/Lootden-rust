-- Downloads sent to torrent/usenet clients, so finished ones can be imported into the library.
CREATE TABLE downloads (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  client TEXT NOT NULL CHECK (client IN ('qbittorrent', 'sabnzbd')),
  external_id TEXT,
  name TEXT NOT NULL,
  source_url TEXT,
  -- From the mod's manifest.sii, read by the app that added it: its version, and the game versions it's for (JSON array).
  mod_version TEXT,
  compatible TEXT NOT NULL DEFAULT '[]',
  added_by INTEGER REFERENCES users(id) ON DELETE SET NULL,
  added_at TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'downloading',
  imported_path TEXT,
  imported_at TEXT,
  error TEXT
);
CREATE INDEX downloads_status ON downloads(status);
