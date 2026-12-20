-- Downloads meant for the Emulation shelf go to Emulation/<platform>/ instead of the PC games.
ALTER TABLE downloads ADD COLUMN platform TEXT;
-- BIOS and firmware files admins upload once for every player's emulators.
CREATE TABLE bios_files (
  name TEXT PRIMARY KEY,
  emulator TEXT NOT NULL,
  size INTEGER NOT NULL,
  sha1 TEXT NOT NULL,
  uploaded_at TEXT NOT NULL
);
