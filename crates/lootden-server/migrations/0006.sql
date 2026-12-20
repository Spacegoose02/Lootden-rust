-- Games found in the downloads folder and imported (or tried) from there.
CREATE TABLE folder_imports (
  name TEXT PRIMARY KEY,
  status TEXT NOT NULL,
  target TEXT,
  error TEXT,
  at TEXT NOT NULL
);
