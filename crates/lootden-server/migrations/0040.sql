-- LAN copies: the port each PC's app shares installed games on, and the key the server signs
-- tickets for that PC with, so another PC in the house can copy a game from it.
ALTER TABLE pcs ADD COLUMN peer_port INTEGER;
ALTER TABLE pcs ADD COLUMN peer_key TEXT;
