//! Answers from Spotify, Deezer, LRCLIB, Wikipedia and lyrembed kept to
//! save requests and time (CONCEPT.md §9.10), and clearing them by kind
//! (Preferences → Online → *Kept on This Computer*).

use rusqlite::{OptionalExtension, params};

use super::{Database, Result};

/// What Preferences → *Kept on This Computer* clears, each kind on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheKind {
    /// Discographies, albums' songs, songs' links, library songs' versions
    /// on Spotify, artists found by name,
    /// and Spotify artists that aren't followed.
    Spotify,
    /// Popular songs and their Spotify matches.
    Deezer,
    /// Lyrics from LRCLIB.
    Lyrics,
    /// Romanized lyrics.
    Romanizations,
    /// Spotify artists' biographies, and whether they sing in Cantonese.
    Biographies,
}

/// How much of a kind is kept: its entries, and about how many bytes
/// their rows' values take (not the database file's pages).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheAmount {
    pub entries: u64,
    pub bytes: u64,
}

impl std::ops::Add for CacheAmount {
    type Output = CacheAmount;

    fn add(self, other: CacheAmount) -> CacheAmount {
        CacheAmount {
            entries: self.entries + other.entries,
            bytes: self.bytes + other.bytes,
        }
    }
}

/// How a table's rows are dated (Unix seconds), for *Clear Older Data*.
enum Dated {
    /// By a column of its own.
    Column(&'static str),
    /// By its parent's row: `key` is `parent`'s `parent_key`, dated by
    /// `parent`'s `column`; one without a parent counts as old.
    Parent {
        key: &'static str,
        parent: &'static str,
        parent_key: &'static str,
        column: &'static str,
    },
}

/// A table a kind is kept in.
struct Part {
    table: &'static str,
    /// Its rows are the kind's entries (else they're parts of them).
    counted: bool,
    dated: Dated,
}

const fn part(table: &'static str, counted: bool, dated: Dated) -> Part {
    Part {
        table,
        counted,
        dated,
    }
}

const SPOTIFY: &[Part] = &[
    part("spotify_album_tracks", true, Dated::Column("read")),
    part("spotify_track_links", true, Dated::Column("read")),
    part("spotify_track", true, Dated::Column("checked")),
    part("spotify_artist_match", true, Dated::Column("checked")),
    part("spotify_discography_read", true, Dated::Column("read")),
    part(
        "spotify_discography",
        false,
        Dated::Parent {
            key: "artist_id",
            parent: "spotify_discography_read",
            parent_key: "artist_id",
            column: "read",
        },
    ),
    // Not `spotify_artist`: the statistics read its names to keep a joint
    // credit such as "Earth, Wind & Fire" whole (`known_artist_names`).
];

const DEEZER: &[Part] = &[
    part("deezer_popular_read", true, Dated::Column("read")),
    part("deezer_spotify_match", true, Dated::Column("checked")),
    part(
        "deezer_popular",
        false,
        Dated::Parent {
            key: "artist_id",
            parent: "deezer_popular_read",
            parent_key: "artist_id",
            column: "read",
        },
    ),
];

const LYRICS: &[Part] = &[part("online_lyrics", true, Dated::Column("checked"))];
const ROMANIZATIONS: &[Part] = &[part("romanized", true, Dated::Column("checked"))];
const BIOGRAPHIES: &[Part] = &[
    part("spotify_artist_bio", true, Dated::Column("checked")),
    // Read from Wikidata as the biographies are, for Cantonese lyrics.
    part("spotify_artist_cantonese", false, Dated::Column("checked")),
];

impl CacheKind {
    pub const ALL: [CacheKind; 5] = [
        CacheKind::Spotify,
        CacheKind::Deezer,
        CacheKind::Lyrics,
        CacheKind::Romanizations,
        CacheKind::Biographies,
    ];

    /// The tables it's kept in.
    fn parts(self) -> &'static [Part] {
        match self {
            CacheKind::Spotify => SPOTIFY,
            CacheKind::Deezer => DEEZER,
            CacheKind::Lyrics => LYRICS,
            CacheKind::Romanizations => ROMANIZATIONS,
            CacheKind::Biographies => BIOGRAPHIES,
        }
    }
}

impl Part {
    /// Its rows of the kind: all, or with `before` those kept before it
    /// (`?1`).
    fn rows(&self, before: Option<i64>) -> String {
        if before.is_none() {
            return "1".into();
        }
        match self.dated {
            Dated::Column(column) => format!("{column} < ?1"),
            Dated::Parent {
                key,
                parent,
                parent_key,
                column,
            } => {
                format!("{key} NOT IN (SELECT {parent_key} FROM {parent} WHERE {column} >= ?1)")
            }
        }
    }
}

impl Database {
    /// How much of this kind is kept: all of it, or with `before` (Unix
    /// seconds) what was kept before then.
    pub fn cache_amount(&self, kind: CacheKind, before: Option<i64>) -> Result<CacheAmount> {
        let mut amount = CacheAmount::default();
        for part in kind.parts() {
            let rows = part.rows(before);
            let size = self.row_size(part.table)?;
            let sql = format!(
                "SELECT COUNT(*), IFNULL(SUM({size}), 0) FROM {} WHERE {rows}",
                part.table
            );
            let (count, bytes): (i64, i64) = match before {
                Some(before) => self
                    .conn
                    .query_row(&sql, [before], |row| Ok((row.get(0)?, row.get(1)?)))?,
                None => self
                    .conn
                    .query_row(&sql, [], |row| Ok((row.get(0)?, row.get(1)?)))?,
            };
            if part.counted {
                amount.entries += count.max(0) as u64;
            }
            amount.bytes += bytes.max(0) as u64;
        }
        Ok(amount)
    }

    /// A row's values' length in bytes, as SQL over the table's columns.
    fn row_size(&self, table: &str) -> Result<String> {
        let mut statement = self
            .conn
            .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))?;
        let columns = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(columns
            .iter()
            .map(|column| format!("IFNULL(LENGTH(CAST(\"{column}\" AS BLOB)), 0)"))
            .collect::<Vec<_>>()
            .join(" + "))
    }

    /// Forgets the answers of this kind: all, or with `before` (Unix
    /// seconds) those kept before then. They're asked for again when
    /// needed. What's the user's (saved albums, followed artists) stays.
    pub fn clear_cache(&mut self, kind: CacheKind, before: Option<i64>) -> Result<()> {
        let tx = self.conn.transaction()?;
        for part in kind.parts() {
            let rows = part.rows(before);
            let sql = format!("DELETE FROM {} WHERE {rows}", part.table);
            match before {
                Some(before) => tx.execute(&sql, [before])?,
                None => tx.execute(&sql, [])?,
            };
        }
        if kind == CacheKind::Spotify {
            // Albums nothing kept lists any more: not saved, not a new
            // release's, in no discography, their songs not kept.
            tx.execute(super::spotify_library::DELETE_UNUSED_ALBUMS, [])?;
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

    /// Spotify's answers kept before `before` (Unix seconds) go: the
    /// Spotify kind, and the Spotify songs Deezer's top songs were found
    /// as (Spotify's developer terms allow keeping its data only for a
    /// while; the `spotify-keep-days` setting). The user's own data stays.
    /// Returns how many entries went.
    pub fn expire_spotify(&mut self, before: i64) -> Result<u64> {
        let mut gone = self.cache_amount(CacheKind::Spotify, Some(before))?.entries;
        if gone > 0 {
            self.clear_cache(CacheKind::Spotify, Some(before))?;
        }
        gone += self.conn.execute(
            "DELETE FROM deezer_spotify_match WHERE checked < ?1",
            [before],
        )? as u64;
        Ok(gone)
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

    #[test]
    fn a_songs_spotify_version_is_cleared_with_the_rest() {
        use crate::db::spotify::SpotifyVersion;
        use crate::db::tests::file;
        use crate::matching::Confidence;
        let mut db = Database::open_in_memory().unwrap();
        db.upsert_tracks(&[file("/m/25/1.flac", "25", "Hello", 1)], 1)
            .unwrap();
        let song = db.all_tracks().unwrap()[0].id;
        db.set_spotify_version(
            song,
            &SpotifyVersion {
                uri: Some("spotify:track:hello".into()),
                confidence: Some(Confidence::Sure),
                title: Some("Hello".into()),
                artist: Some("Adele".into()),
                checked: 5,
            },
        )
        .unwrap();
        assert_eq!(
            db.cache_amount(CacheKind::Spotify, None).unwrap().entries,
            1
        );
        db.clear_cache(CacheKind::Spotify, None).unwrap();
        assert_eq!(db.spotify_version(song).unwrap(), None);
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

        assert_eq!(entries(&db, CacheKind::Spotify), 3);
        assert!(db.cache_amount(CacheKind::Spotify, None).unwrap().bytes > 0);
        db.clear_cache(CacheKind::Spotify, None).unwrap();
        assert_eq!(entries(&db, CacheKind::Spotify), 0);
        assert_eq!(db.spotify_album_tracks("a").unwrap(), None);
        assert_eq!(db.spotify_artist_match("A").unwrap(), None);
        assert!(db.spotify_artist("followed").unwrap().is_some());
        assert_eq!(db.saved_albums().unwrap().len(), 1);
        // The other kinds are still there.
        assert_eq!(entries(&db, CacheKind::Deezer), 1);
        assert_eq!(entries(&db, CacheKind::Biographies), 1);
    }

    /// Clearing Spotify's answers used to delete the artists not followed,
    /// whose names the statistics need to keep a joint credit whole.
    #[test]
    fn clearing_spotify_leaves_the_names_the_statistics_need() {
        let mut db = Database::open_in_memory().unwrap();
        db.store_spotify_artist(&SpotifyArtist {
            spotify_id: "ewf".into(),
            name: "Earth, Wind & Fire".into(),
            ..Default::default()
        })
        .unwrap();
        db.clear_cache(CacheKind::Spotify, None).unwrap();
        // Nor does disconnecting take them.
        db.forget_spotify().unwrap();
        assert!(
            db.known_artist_names()
                .unwrap()
                .contains("earth, wind & fire")
        );
        assert!(db.spotify_artist("ewf").unwrap().is_some());
    }

    fn entries(db: &Database, kind: CacheKind) -> u64 {
        db.cache_amount(kind, None).unwrap().entries
    }

    /// *Clear Older Data*: of every kind, what was kept before the time
    /// goes; the newer stays, and so does the user's own.
    #[test]
    fn older_answers_go_and_newer_ones_stay() {
        let mut db = Database::open_in_memory().unwrap();
        let album = |id: &str| SpotifyAlbum {
            spotify_id: id.into(),
            name: id.into(),
            ..Default::default()
        };
        let artist = |id: &str| SpotifyArtist {
            spotify_id: id.into(),
            name: id.into(),
            ..Default::default()
        };
        db.store_spotify_album_tracks("old", "[]", 10).unwrap();
        db.store_spotify_album_tracks("new", "[]", 100).unwrap();
        db.store_spotify_track_links("spotify:track:old", None, "[]", 10)
            .unwrap();
        db.store_spotify_track_links("spotify:track:new", None, "[]", 100)
            .unwrap();
        db.store_spotify_artist(&artist("visited")).unwrap();
        db.store_discography("old artist", &[album("listed old")], 10, None)
            .unwrap();
        db.store_discography("new artist", &[album("listed new")], 100, None)
            .unwrap();
        db.store_deezer_spotify_match(1, None, 10).unwrap();
        db.store_deezer_spotify_match(2, None, 100).unwrap();
        db.set_romanized("old", None, 10).unwrap();
        db.set_romanized("new", None, 100).unwrap();
        for (id, checked) in [("old", 10), ("new", 100)] {
            db.store_spotify_artist_bio(
                id,
                &SpotifyArtistBio {
                    language: "en".into(),
                    checked,
                    ..Default::default()
                },
            )
            .unwrap();
        }

        // Album songs, links, a discography.
        assert_eq!(
            db.cache_amount(CacheKind::Spotify, Some(50))
                .unwrap()
                .entries,
            3
        );
        for kind in CacheKind::ALL {
            db.clear_cache(kind, Some(50)).unwrap();
        }
        assert_eq!(db.spotify_album_tracks("old").unwrap(), None);
        assert!(db.spotify_album_tracks("new").unwrap().is_some());
        assert_eq!(db.spotify_track_links("spotify:track:old").unwrap(), None);
        assert!(
            db.spotify_track_links("spotify:track:new")
                .unwrap()
                .is_some()
        );
        assert!(db.spotify_artist("visited").unwrap().is_some());
        assert_eq!(db.deezer_spotify_match(1).unwrap(), None);
        assert!(db.deezer_spotify_match(2).unwrap().is_some());
        assert_eq!(db.romanized("old", 0).unwrap(), None);
        assert!(db.romanized("new", 0).unwrap().is_some());
        assert_eq!(entries(&db, CacheKind::Biographies), 1);
        // The old discography and its album went; the new one's stayed.
        let listed: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM spotify_discography", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(listed, 1);
        assert!(db.spotify_album("listed old").unwrap().is_none());
        assert!(db.spotify_album("listed new").unwrap().is_some());
        assert_eq!(
            db.cache_amount(CacheKind::Spotify, Some(50)).unwrap(),
            CacheAmount::default()
        );
    }

    /// Spotify's older answers expire; Deezer's own lists, other kinds
    /// and the user's own data stay.
    #[test]
    fn spotify_answers_expire() {
        let mut db = Database::open_in_memory().unwrap();
        db.store_spotify_album_tracks("old", "[]", 10).unwrap();
        db.store_spotify_album_tracks("new", "[]", 100).unwrap();
        db.store_spotify_track_links("spotify:track:old", None, "[]", 10)
            .unwrap();
        db.store_spotify_artist_match("Old", Some("id"), 10)
            .unwrap();
        db.store_spotify_artist_match("New", Some("id"), 100)
            .unwrap();
        db.store_deezer_spotify_match(1, Some("spotify:track:a"), 10)
            .unwrap();
        db.store_deezer_spotify_match(2, Some("spotify:track:b"), 100)
            .unwrap();
        db.set_romanized("old", None, 10).unwrap();
        db.store_spotify_artist(&SpotifyArtist {
            spotify_id: "visited".into(),
            name: "visited".into(),
            ..Default::default()
        })
        .unwrap();

        assert_eq!(db.expire_spotify(50).unwrap(), 4);
        assert_eq!(db.spotify_album_tracks("old").unwrap(), None);
        assert!(db.spotify_album_tracks("new").unwrap().is_some());
        assert_eq!(db.spotify_track_links("spotify:track:old").unwrap(), None);
        assert_eq!(db.spotify_artist_match("Old").unwrap(), None);
        assert!(db.spotify_artist_match("New").unwrap().is_some());
        assert_eq!(db.deezer_spotify_match(1).unwrap(), None);
        assert!(db.deezer_spotify_match(2).unwrap().is_some());
        assert!(db.romanized("old", 0).unwrap().is_some());
        assert!(db.spotify_artist("visited").unwrap().is_some());
        // Nothing older left: nothing goes.
        assert_eq!(db.expire_spotify(50).unwrap(), 0);
    }
}
