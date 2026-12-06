-- Biographies of Spotify artists outside the library: their Wikipedia
-- summary, found through Wikidata's Spotify artist ID (CONCEPT.md §8).
-- "Not found" is kept too (both columns NULL).
CREATE TABLE spotify_artist_bio (
    spotify_id TEXT PRIMARY KEY,
    -- The Wikipedia language asked for.
    language TEXT NOT NULL,
    bio TEXT,
    wikipedia_url TEXT,
    -- When it was asked (Unix seconds).
    checked INTEGER NOT NULL
);
