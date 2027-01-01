-- The artists of a song one by one, separated by char(31) as track.genres
-- is. `artist` stays the joined text to show: "Tyler, The Creator, Kali
-- Uchis" can't be told apart again. NULL: only the text is known.
ALTER TABLE track ADD COLUMN artists TEXT;
ALTER TABLE playlist_item ADD COLUMN artists TEXT;
ALTER TABLE stream_track ADD COLUMN artists TEXT;
ALTER TABLE play_log ADD COLUMN artists TEXT;

-- Files with several ARTIST values, which were joined with commas.
UPDATE track SET read_again = 1 WHERE artist LIKE '%, %';
-- Spotify has the lists of its playlists' songs: read them all once more.
UPDATE playlist SET snapshot_id = NULL WHERE spotify_id IS NOT NULL;

-- stream_track.first_artist goes, and streamed plays so far get their list,
-- in Rust: split_streamed_artists in core/src/db.rs.
