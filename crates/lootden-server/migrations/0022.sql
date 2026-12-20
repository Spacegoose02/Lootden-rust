-- Admin's version for a game whose file and folder names don't say one; NULL means read from the names.
ALTER TABLE games ADD COLUMN version_override TEXT;
