-- A Spotify song's first artist: `artist` joins them all with commas, and a
-- name may have one itself ("Tyler, The Creator"). NULL for songs stored
-- before.
ALTER TABLE stream_track ADD COLUMN first_artist TEXT;
