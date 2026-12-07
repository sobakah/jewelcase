-- Whether a Spotify artist sings in Cantonese, by their genres on
-- Wikidata (CONCEPT.md §5.1): their Chinese lyrics are romanized in
-- Jyutping. cantonese NULL: Wikidata doesn't know them.
CREATE TABLE spotify_artist_cantonese (
    spotify_id TEXT PRIMARY KEY,
    cantonese INTEGER,
    -- When it was asked (Unix seconds).
    checked INTEGER NOT NULL
);
