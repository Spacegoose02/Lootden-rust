-- DLC each PC has installed outside LootDen, so admins can share it with the other PCs.
ALTER TABLE pcs ADD COLUMN dlc TEXT NOT NULL DEFAULT '[]';
