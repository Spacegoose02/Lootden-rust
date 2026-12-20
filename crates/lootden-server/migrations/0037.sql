-- Yamtrack is now called Watchmask; list feeds named after it follow (entries pick it up on the next sync).
UPDATE wishlist_feeds SET name = 'Watchmask' WHERE lower(trim(name)) = 'yamtrack';
UPDATE wishlist_feeds SET name = replace(name, ' - Yamtrack', ' - Watchmask') WHERE name LIKE '% - Yamtrack';
