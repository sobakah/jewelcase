//! Answers from Spotify, Deezer, LRCLIB, Wikipedia and lyrembed kept to
//! save requests and time (CONCEPT.md §9.10), and clearing them by kind
//! (Preferences → Storage).

use rusqlite::{OptionalExtension, params};

use super::{Database, Result};

/// What Preferences → Storage clears, each kind on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheKind {
    /// Discographies, albums' songs, songs' links, artists found by name,
    /// and Spotify artists that aren't followed.
    Spotify,
    /// Popular songs and their Spotify matches.
    Deezer,
    /// Lyrics from LRCLIB.
    Lyrics,
    /// Romanized lyrics.
    Romanizations,
    /// Spotify artists' biographies.
    Biographies,
}

impl CacheKind {
    pub const ALL: [CacheKind; 5] = [
        CacheKind::Spotify,
        CacheKind::Deezer,
        CacheKind::Lyrics,
        CacheKind::Romanizations,
        CacheKind::Biographies,
    ];

    /// The tables it's kept in; the first ones are counted.
    fn tables(self) -> &'static [&'static str] {
        match self {
            CacheKind::Spotify => &[
                "spotify_album_tracks",
                "spotify_track_links",
                "spotify_artist_match",
                "spotify_discography_read",
                "spotify_discography",
            ],
            CacheKind::Deezer => &[
                "deezer_popular_read",
                "deezer_spotify_match",
                "deezer_popular",
            ],
            CacheKind::Lyrics => &["online_lyrics"],
            CacheKind::Romanizations => &["romanized"],
            CacheKind::Biographies => &["spotify_artist_bio"],
        }
    }

    /// How many of its tables count entries (the rest are their parts).
    fn counted(self) -> usize {
        match self {
            CacheKind::Spotify => 4,
            CacheKind::Deezer => 2,
            _ => 1,
        }
    }
}

impl Database {
    /// How many answers of this kind are kept.
    pub fn cache_entries(&self, kind: CacheKind) -> Result<u64> {
        let mut total = 0;
        for table in &kind.tables()[..kind.counted()] {
            let count: i64 =
                self.conn
                    .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                        row.get(0)
                    })?;
            total += count.max(0) as u64;
        }
        if kind == CacheKind::Spotify {
            total += self.unfollowed_artists()?;
        }
        Ok(total)
    }

    fn unfollowed_artists(&self) -> Result<u64> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM spotify_artist WHERE followed_position IS NULL",
            [],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u64)
    }

    /// Forgets the answers of this kind: they're asked for again when
    /// needed. What's the user's (saved albums, followed artists) stays.
    pub fn clear_cache(&mut self, kind: CacheKind) -> Result<()> {
        let tx = self.conn.transaction()?;
        for table in kind.tables() {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
        }
        if kind == CacheKind::Spotify {
            tx.execute(
                "DELETE FROM spotify_artist WHERE followed_position IS NULL",
                [],
            )?;
            // Albums only discographies listed (not saved, not a new
            // release's).
            tx.execute(
                "DELETE FROM spotify_album WHERE saved_position IS NULL
                   AND spotify_id NOT IN (SELECT spotify_album_id FROM new_release
                                          WHERE spotify_album_id IS NOT NULL)",
                [],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// A Spotify album's songs as kept (JSON), and when they were read.
    pub fn spotify_album_tracks(&self, album_id: &str) -> Result<Option<(String, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT tracks, read FROM spotify_album_tracks WHERE album_id = ?1",
                [album_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    pub fn store_spotify_album_tracks(
        &mut self,
        album_id: &str,
        json: &str,
        now: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO spotify_album_tracks (album_id, tracks, read)
             VALUES (?1, ?2, ?3)",
            params![album_id, json, now],
        )?;
        Ok(())
    }

    /// A Spotify song's album ID and artists (JSON), if kept.
    pub fn spotify_track_links(&self, uri: &str) -> Result<Option<(Option<String>, String)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT album_id, artists FROM spotify_track_links WHERE uri = ?1",
                [uri],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    pub fn store_spotify_track_links(
        &mut self,
        uri: &str,
        album_id: Option<&str>,
        artists_json: &str,
        now: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO spotify_track_links (uri, album_id, artists, read)
             VALUES (?1, ?2, ?3, ?4)",
            params![uri, album_id, artists_json, now],
        )?;
        Ok(())
    }

    /// The Spotify ID found for an artist name (`Some(None)`: not found),
    /// and when it was asked.
    pub fn spotify_artist_match(&self, name: &str) -> Result<Option<(Option<String>, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT spotify_id, checked FROM spotify_artist_match WHERE name = ?1",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    pub fn store_spotify_artist_match(
        &mut self,
        name: &str,
        spotify_id: Option<&str>,
        now: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO spotify_artist_match (name, spotify_id, checked)
             VALUES (?1, ?2, ?3)",
            params![name, spotify_id, now],
        )?;
        Ok(())
    }

    /// The Spotify URI found for a Deezer song (`Some(None)`: not found),
    /// and when it was asked.
    pub fn deezer_spotify_match(&self, deezer_id: i64) -> Result<Option<(Option<String>, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT uri, checked FROM deezer_spotify_match WHERE deezer_id = ?1",
                [deezer_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    pub fn store_deezer_spotify_match(
        &mut self,
        deezer_id: i64,
        uri: Option<&str>,
        now: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO deezer_spotify_match (deezer_id, uri, checked)
             VALUES (?1, ?2, ?3)",
            params![deezer_id, uri, now],
        )?;
        Ok(())
    }

    /// The (negative) track ID of a Spotify song already known to stream.
    pub fn stream_track_for_uri(&self, uri: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row("SELECT id FROM stream_track WHERE uri = ?1", [uri], |row| {
                row.get::<_, i64>(0)
            })
            .optional()?
            .map(|id| -id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{SpotifyAlbum, SpotifyArtist, SpotifyArtistBio, StreamInfo};

    #[test]
    fn answers_are_kept_and_replaced() {
        let mut db = Database::open_in_memory().unwrap();
        assert_eq!(db.spotify_album_tracks("a").unwrap(), None);
        db.store_spotify_album_tracks("a", "[1]", 10).unwrap();
        db.store_spotify_album_tracks("a", "[2]", 20).unwrap();
        assert_eq!(
            db.spotify_album_tracks("a").unwrap(),
            Some(("[2]".into(), 20))
        );

        db.store_spotify_track_links("spotify:track:x", Some("al"), "[]", 1)
            .unwrap();
        assert_eq!(
            db.spotify_track_links("spotify:track:x").unwrap(),
            Some((Some("al".into()), "[]".into()))
        );

        db.store_spotify_artist_match("YEONJUN", None, 5).unwrap();
        assert_eq!(db.spotify_artist_match("YEONJUN").unwrap(), Some((None, 5)));
        db.store_spotify_artist_match("YEONJUN", Some("id"), 6)
            .unwrap();
        assert_eq!(
            db.spotify_artist_match("YEONJUN").unwrap(),
            Some((Some("id".into()), 6))
        );

        db.store_deezer_spotify_match(7, Some("spotify:track:y"), 8)
            .unwrap();
        assert_eq!(
            db.deezer_spotify_match(7).unwrap(),
            Some((Some("spotify:track:y".into()), 8))
        );
    }

    #[test]
    fn a_streamed_song_is_found_by_its_uri() {
        let mut db = Database::open_in_memory().unwrap();
        assert_eq!(db.stream_track_for_uri("spotify:track:x").unwrap(), None);
        let id = db
            .stream_track_id(&StreamInfo {
                uri: "spotify:track:x".into(),
                title: "Song".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            db.stream_track_for_uri("spotify:track:x").unwrap(),
            Some(id)
        );
    }

    /// Clearing Spotify's answers keeps what's the user's: saved albums and
    /// followed artists.
    #[test]
    fn clearing_a_kind_leaves_the_others_and_the_users_own() {
        let mut db = Database::open_in_memory().unwrap();
        db.store_spotify_album_tracks("a", "[]", 1).unwrap();
        db.store_spotify_artist_match("A", Some("id"), 1).unwrap();
        db.store_deezer_spotify_match(1, None, 1).unwrap();
        db.store_spotify_artist_bio(
            "id",
            &SpotifyArtistBio {
                language: "en".into(),
                checked: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let artist = |id: &str| SpotifyArtist {
            spotify_id: id.into(),
            name: id.into(),
            ..Default::default()
        };
        db.replace_followed_artists(&[artist("followed")]).unwrap();
        db.store_spotify_artist(&artist("visited")).unwrap();
        let album = |id: &str| SpotifyAlbum {
            spotify_id: id.into(),
            name: id.into(),
            ..Default::default()
        };
        db.replace_saved_albums(&[album("saved")]).unwrap();
        db.store_discography("visited", &[album("listed")], 1, None)
            .unwrap();

        assert_eq!(db.cache_entries(CacheKind::Spotify).unwrap(), 4);
        db.clear_cache(CacheKind::Spotify).unwrap();
        assert_eq!(db.cache_entries(CacheKind::Spotify).unwrap(), 0);
        assert_eq!(db.spotify_album_tracks("a").unwrap(), None);
        assert_eq!(db.spotify_artist_match("A").unwrap(), None);
        assert!(db.spotify_artist("followed").unwrap().is_some());
        assert!(db.spotify_artist("visited").unwrap().is_none());
        assert_eq!(db.saved_albums().unwrap().len(), 1);
        // The other kinds are still there.
        assert_eq!(db.cache_entries(CacheKind::Deezer).unwrap(), 1);
        assert_eq!(db.cache_entries(CacheKind::Biographies).unwrap(), 1);
    }
}
