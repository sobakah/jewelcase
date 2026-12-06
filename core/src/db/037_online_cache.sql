-- Answers from Spotify and Deezer kept to save requests (CONCEPT.md
-- §9.10). Each can be cleared in Preferences → Storage.

-- An album's songs, as Spotify listed them (JSON of AlbumTrack).
CREATE TABLE spotify_album_tracks (
    album_id TEXT PRIMARY KEY,
    tracks TEXT NOT NULL,
    read INTEGER NOT NULL
);

-- A Spotify song's album and artists, for the player's links (JSON of
-- [[id, name], …]); they don't change.
CREATE TABLE spotify_track_links (
    uri TEXT PRIMARY KEY,
    album_id TEXT,
    artists TEXT NOT NULL,
    read INTEGER NOT NULL
);

-- A library artist found on Spotify by name; spotify_id NULL: not found.
CREATE TABLE spotify_artist_match (
    name TEXT PRIMARY KEY,
    spotify_id TEXT,
    checked INTEGER NOT NULL
);

-- A song of Deezer's top lists found on Spotify; uri NULL: not found.
CREATE TABLE deezer_spotify_match (
    deezer_id INTEGER PRIMARY KEY,
    uri TEXT,
    checked INTEGER NOT NULL
);
