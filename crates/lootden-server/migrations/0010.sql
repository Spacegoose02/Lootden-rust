-- Admin corrections for update and DLC packages: what an entry is, and which game it belongs to ("none" = no game).
ALTER TABLE games ADD COLUMN kind_override TEXT;
ALTER TABLE games ADD COLUMN base_game_override TEXT;
