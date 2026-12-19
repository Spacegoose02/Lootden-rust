-- Wishlist covers move from Steam's old fixed header URL (wide, and missing for newer games) to
-- the tall library cover; clearing them lets the next sync fill them in again.
UPDATE wishlist SET image = NULL WHERE image LIKE 'https://cdn.cloudflare.steamstatic.com/steam/apps/%/header.jpg';
