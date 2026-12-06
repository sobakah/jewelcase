//! Answers from Spotify, Deezer, LRCLIB, Wikipedia and lyrembed kept to
//! save requests and time (CONCEPT.md §9.10), and clearing them by kind
//! (Preferences → Online → *Kept on This Computer*).

use rusqlite::{OptionalExtension, params};

use super::{Database, Result};

/// What Preferences → *Kept on This Computer* clears, each kind on its own.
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
    /// Not dated: it goes only when the whole kind is cleared.
    Never,
}

/// A table a kind is kept in.
struct Part {
    table: &'static str,
    /// Its rows are the kind's entries (else they're parts of them).
    counted: bool,
    dated: Dated,
    /// Only these rows are the kind's.
    only: Option<&'static str>,
}

const fn part(table: &'static str, counted: bool, dated: Dated) -> Part {
    Part {
        table,
        counted,
        dated,
        only: None,
    }
}

const SPOTIFY: &[Part] = &[
    part("spotify_album_tracks", true, Dated::Column("read")),
    part("spotify_track_links", true, Dated::Column("read")),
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
    Part {
        table: "spotify_artist",
        counted: true,
        dated: Dated::Never,
        only: Some("followed_position IS NULL"),
    },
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
const BIOGRAPHIES: &[Part] = &[part("spotify_artist_bio", true, Dated::Column("checked"))];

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
    /// (`?1`); `None` when no row of it can be older (not dated).
    fn rows(&self, before: Option<i64>) -> Option<String> {
        let mut terms: Vec<String> = self.only.iter().map(|only| only.to_string()).collect();
        if before.is_some() {
            terms.push(match self.dated {
                Dated::Column(column) => format!("{column} < ?1"),
                Dated::Parent {
                    key,
                    parent,
                    parent_key,
                    column,
                } => {
                    format!("{key} NOT IN (SELECT {parent_key} FROM {parent} WHERE {column} >= ?1)")
                }
                Dated::Never => return None,
            });
        }
        Some(if terms.is_empty() {
            "1".into()
        } else {
            terms.join(" AND ")
        })
    }
}

impl Database {
    /// How much of this kind is kept: all of it, or with `before` (Unix
    /// seconds) what was kept before then.
    pub fn cache_amount(&self, kind: CacheKind, before: Option<i64>) -> Result<CacheAmount> {
        let mut amount = CacheAmount::default();
        for part in kind.parts() {
            let Some(rows) = part.rows(before) else {
                continue;
            };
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
            let Some(rows) = part.rows(before) else {
                continue;
            };
            let sql = format!("DELETE FROM {} WHERE {rows}", part.table);
            match before {
                Some(before) => tx.execute(&sql, [before])?,
                None => tx.execute(&sql, [])?,
            };
        }
        if kind == CacheKind::Spotify {
            // Albums nothing kept lists any more: not saved, not a new
            // release's, in no discography, their songs not kept.
            tx.execute(
                "DELETE FROM spotify_album WHERE saved_position IS NULL
                   AND spotify_id NOT IN (SELECT spotify_album_id FROM new_release
                                          WHERE spotify_album_id IS NOT NULL)
                   AND spotify_id NOT IN (SELECT album_id FROM spotify_discography)
                   AND spotify_id NOT IN (SELECT album_id FROM spotify_album_tracks)",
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

        assert_eq!(entries(&db, CacheKind::Spotify), 4);
        assert!(db.cache_amount(CacheKind::Spotify, None).unwrap().bytes > 0);
        db.clear_cache(CacheKind::Spotify, None).unwrap();
        assert_eq!(entries(&db, CacheKind::Spotify), 0);
        assert_eq!(db.spotify_album_tracks("a").unwrap(), None);
        assert_eq!(db.spotify_artist_match("A").unwrap(), None);
        assert!(db.spotify_artist("followed").unwrap().is_some());
        assert!(db.spotify_artist("visited").unwrap().is_none());
        assert_eq!(db.saved_albums().unwrap().len(), 1);
        // The other kinds are still there.
        assert_eq!(entries(&db, CacheKind::Deezer), 1);
        assert_eq!(entries(&db, CacheKind::Biographies), 1);
    }

    fn entries(db: &Database, kind: CacheKind) -> u64 {
        db.cache_amount(kind, None).unwrap().entries
    }

    /// *Clear Older Data*: of every kind, what was kept before the time
    /// goes; the newer stays, and so do undated rows (artists known from
    /// Spotify) and the user's own.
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

        // Album songs, links, a discography; "visited" has no time.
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
}
