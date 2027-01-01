-- When Spotify told about an artist (Unix seconds), so that it goes with
-- the rest of Spotify's answers (CONCEPT.md §9.10). Those met so far count
-- from the update.
ALTER TABLE spotify_artist ADD COLUMN read INTEGER NOT NULL DEFAULT 0;
UPDATE spotify_artist SET read = unixepoch();
