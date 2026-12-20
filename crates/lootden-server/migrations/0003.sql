-- Admin-chosen artwork: an http(s) URL, or "upload:<time>" for a file in <data>/artwork.
ALTER TABLE games ADD COLUMN cover_override TEXT;
ALTER TABLE games ADD COLUMN background_override TEXT;
