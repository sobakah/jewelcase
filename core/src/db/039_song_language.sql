-- How a song's Chinese lyrics are romanized, as the user chose (Mandarin
-- 'zh' or Cantonese 'yue'): `song` is its Spotify URI, or 'file:' and the
-- file's path. Before the language tag and the genres.
CREATE TABLE song_language (
    song TEXT PRIMARY KEY,
    language TEXT NOT NULL,
    chosen INTEGER NOT NULL
);
