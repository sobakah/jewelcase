//! Saved albums, followed artists and discographies from Spotify
//! (CONCEPT.md §9.8): shown apart from the library, never mixed into it.

use rusqlite::{OptionalExtension, Row, params};

use super::{Database, Result};

/// An album on Spotify.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SpotifyAlbum {
    pub spotify_id: String,
    pub name: String,
    /// "Artist, Artist".
    pub artist: String,
    pub artist_ids: Vec<String>,
    /// "album", "single" (singles and EPs) or "compilation".
    pub album_type: String,
    pub year: Option<i32>,
    pub total_tracks: u32,
    pub image_url: Option<String>,
    pub upc: Option<String>,
}

impl SpotifyAlbum {
    /// Its cover in the cover cache, once downloaded.
    pub fn cover_key(&self) -> Option<String> {
        self.image_url
            .as_deref()
            .map(|url| crate::library::covers::cover_key('s', url.as_bytes()))
    }

    pub fn is_single(&self) -> bool {
        self.album_type == "single"
    }
}

/// An artist on Spotify.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SpotifyArtist {
    pub spotify_id: String,
    pub name: String,
    pub image_url: Option<String>,
    pub genres: Vec<String>,
}

impl SpotifyArtist {
    pub fn cover_key(&self) -> Option<String> {
        self.image_url
            .as_deref()
            .map(|url| crate::library::covers::cover_key('s', url.as_bytes()))
    }
}

const ALBUM_COLUMNS: &str = "a.spotify_id, a.name, a.artist, a.artist_ids, a.album_type, a.year, a.total_tracks, a.image_url, a.upc";

fn album_row(row: &Row) -> rusqlite::Result<SpotifyAlbum> {
    let ids: Option<String> = row.get(3)?;
    Ok(SpotifyAlbum {
        spotify_id: row.get(0)?,
        name: row.get(1)?,
        artist: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
        artist_ids: ids
            .map(|ids| {
                ids.split(',')
                    .filter(|i| !i.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        album_type: row.get(4)?,
        year: row.get(5)?,
        total_tracks: row.get::<_, i64>(6)?.max(0) as u32,
        image_url: row.get(7)?,
        upc: row.get(8)?,
    })
}

fn artist_row(row: &Row) -> rusqlite::Result<SpotifyArtist> {
    let genres: Option<String> = row.get(3)?;
    Ok(SpotifyArtist {
        spotify_id: row.get(0)?,
        name: row.get(1)?,
        image_url: row.get(2)?,
        genres: genres
            .map(|g| {
                g.split(',')
                    .filter(|g| !g.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

fn upsert_album(conn: &rusqlite::Connection, album: &SpotifyAlbum) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO spotify_album (spotify_id, name, artist, artist_ids, album_type, year,
           total_tracks, image_url, upc)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(spotify_id) DO UPDATE SET name = excluded.name, artist = excluded.artist,
           artist_ids = excluded.artist_ids, album_type = excluded.album_type,
           year = excluded.year, total_tracks = excluded.total_tracks,
           image_url = COALESCE(excluded.image_url, image_url),
           upc = COALESCE(excluded.upc, upc)",
        params![
            album.spotify_id,
            album.name,
            album.artist,
            album.artist_ids.join(","),
            album.album_type,
            album.year,
            i64::from(album.total_tracks),
            album.image_url,
            album.upc,
        ],
    )?;
    Ok(())
}

/// The saved albums' or followed artists' order column.
#[derive(Clone, Copy)]
enum LibraryList {
    Saved,
    Followed,
}

impl LibraryList {
    fn table_and_column(self) -> (&'static str, &'static str) {
        match self {
            Self::Saved => ("spotify_album", "saved_position"),
            Self::Followed => ("spotify_artist", "followed_position"),
        }
    }
}

/// Puts an item first in its list, or takes it out.
fn set_position(
    conn: &rusqlite::Connection,
    list: LibraryList,
    spotify_id: &str,
    on: bool,
) -> rusqlite::Result<()> {
    let (table, column) = list.table_and_column();
    let sql = if on {
        format!(
            "UPDATE {table} SET {column} = (SELECT COALESCE(MIN({column}), 0) - 1 FROM {table})
             WHERE spotify_id = ?1 AND {column} IS NULL"
        )
    } else {
        format!("UPDATE {table} SET {column} = NULL WHERE spotify_id = ?1")
    };
    conn.execute(&sql, [spotify_id]).map(drop)
}

fn is_listed(conn: &rusqlite::Connection, list: LibraryList, spotify_id: &str) -> Result<bool> {
    let (table, column) = list.table_and_column();
    Ok(conn
        .query_row(
            &format!("SELECT {column} IS NOT NULL FROM {table} WHERE spotify_id = ?1"),
            [spotify_id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

/// Deletes the Spotify albums nothing needs any more: not saved, not a new
/// release's, in no discography, their songs not kept.
pub(super) const DELETE_UNUSED_ALBUMS: &str =
    "DELETE FROM spotify_album WHERE saved_position IS NULL
   AND spotify_id NOT IN (SELECT spotify_album_id FROM new_release
                          WHERE spotify_album_id IS NOT NULL)
   AND spotify_id NOT IN (SELECT album_id FROM spotify_discography)
   AND spotify_id NOT IN (SELECT album_id FROM spotify_album_tracks)";

impl Database {
    /// The saved albums as Spotify lists them now (the latest first).
    pub fn replace_saved_albums(&mut self, albums: &[SpotifyAlbum]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE spotify_album SET saved_position = NULL", [])?;
        for (position, album) in albums.iter().enumerate() {
            upsert_album(&tx, album)?;
            tx.execute(
                "UPDATE spotify_album SET saved_position = ?2 WHERE spotify_id = ?1",
                params![album.spotify_id, position as i64],
            )?;
        }
        tx.execute(DELETE_UNUSED_ALBUMS, [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn saved_albums(&self) -> Result<Vec<SpotifyAlbum>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {ALBUM_COLUMNS} FROM spotify_album a
             WHERE a.saved_position IS NOT NULL ORDER BY a.saved_position"
        ))?;
        stmt.query_map([], album_row)?
            .collect::<rusqlite::Result<_>>()
            .map_err(Into::into)
    }

    pub fn spotify_album(&self, spotify_id: &str) -> Result<Option<SpotifyAlbum>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {ALBUM_COLUMNS} FROM spotify_album a WHERE a.spotify_id = ?1"),
                [spotify_id],
                album_row,
            )
            .optional()?)
    }

    /// One album saved (first among the saved, as Spotify lists the
    /// latest first) or not any more (it stays known while it's shown).
    pub fn set_album_saved(&mut self, album: &SpotifyAlbum, saved: bool) -> Result<()> {
        let tx = self.conn.transaction()?;
        upsert_album(&tx, album)?;
        set_position(&tx, LibraryList::Saved, &album.spotify_id, saved)?;
        tx.commit()?;
        Ok(())
    }

    pub fn is_album_saved(&self, spotify_id: &str) -> Result<bool> {
        is_listed(&self.conn, LibraryList::Saved, spotify_id)
    }

    /// One artist followed (first) or not any more.
    pub fn set_artist_followed(
        &mut self,
        spotify_id: &str,
        name: &str,
        followed: bool,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO spotify_artist (spotify_id, name, read) VALUES (?1, ?2, unixepoch())
             ON CONFLICT(spotify_id) DO NOTHING",
            [spotify_id, name],
        )?;
        set_position(&tx, LibraryList::Followed, spotify_id, followed)?;
        tx.commit()?;
        Ok(())
    }

    pub fn is_artist_followed(&self, spotify_id: &str) -> Result<bool> {
        is_listed(&self.conn, LibraryList::Followed, spotify_id)
    }

    /// The followed artists as Spotify lists them now.
    pub fn replace_followed_artists(&mut self, artists: &[SpotifyArtist]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE spotify_artist SET followed_position = NULL", [])?;
        for (position, artist) in artists.iter().enumerate() {
            tx.execute(
                "INSERT INTO spotify_artist (spotify_id, name, image_url, genres, followed_position,
                   read)
                 VALUES (?1, ?2, ?3, ?4, ?5, unixepoch())
                 ON CONFLICT(spotify_id) DO UPDATE SET name = excluded.name,
                   image_url = COALESCE(excluded.image_url, image_url),
                   genres = excluded.genres, followed_position = excluded.followed_position,
                   read = excluded.read",
                params![
                    artist.spotify_id,
                    artist.name,
                    artist.image_url,
                    artist.genres.join(","),
                    position as i64,
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn followed_artists(&self) -> Result<Vec<SpotifyArtist>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT spotify_id, name, image_url, genres FROM spotify_artist
             WHERE followed_position IS NOT NULL ORDER BY followed_position",
        )?;
        stmt.query_map([], artist_row)?
            .collect::<rusqlite::Result<_>>()
            .map_err(Into::into)
    }

    /// An artist met on Spotify (followed, or looked up for a page).
    pub fn store_spotify_artist(&mut self, artist: &SpotifyArtist) -> Result<()> {
        self.conn.execute(
            "INSERT INTO spotify_artist (spotify_id, name, image_url, genres, read)
             VALUES (?1, ?2, ?3, ?4, unixepoch())
             ON CONFLICT(spotify_id) DO UPDATE SET name = excluded.name,
               image_url = COALESCE(excluded.image_url, image_url), genres = excluded.genres,
               read = excluded.read",
            params![
                artist.spotify_id,
                artist.name,
                artist.image_url,
                artist.genres.join(",")
            ],
        )?;
        Ok(())
    }

    pub fn spotify_artist(&self, spotify_id: &str) -> Result<Option<SpotifyArtist>> {
        Ok(self
            .conn
            .query_row(
                "SELECT spotify_id, name, image_url, genres FROM spotify_artist
                 WHERE spotify_id = ?1",
                [spotify_id],
                artist_row,
            )
            .optional()?)
    }

    /// One album, e.g. a new release found on Spotify (its saved state
    /// stays as it was).
    pub fn store_spotify_album(&mut self, album: &SpotifyAlbum) -> Result<()> {
        upsert_album(&self.conn, album)?;
        Ok(())
    }

    /// An artist's releases as Spotify lists them, read at `now`; `total`:
    /// Spotify's count of them all when `albums` are only the first.
    pub fn store_discography(
        &mut self,
        artist_id: &str,
        albums: &[SpotifyAlbum],
        now: i64,
        total: Option<u32>,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM spotify_discography WHERE artist_id = ?1",
            [artist_id],
        )?;
        for (position, album) in albums.iter().enumerate() {
            upsert_album(&tx, album)?;
            tx.execute(
                "INSERT OR IGNORE INTO spotify_discography (artist_id, album_id, position)
                 VALUES (?1, ?2, ?3)",
                params![artist_id, album.spotify_id, position as i64],
            )?;
        }
        tx.execute(
            "INSERT INTO spotify_discography_read (artist_id, read, total) VALUES (?1, ?2, ?3)
             ON CONFLICT(artist_id) DO UPDATE SET read = excluded.read, total = excluded.total",
            params![artist_id, now, total],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// An artist's releases on Spotify as stored; `None` if never read.
    pub fn discography(&self, artist_id: &str) -> Result<Option<StoredDiscography>> {
        let read: Option<(i64, Option<u32>)> = self
            .conn
            .query_row(
                "SELECT read, total FROM spotify_discography_read WHERE artist_id = ?1",
                [artist_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((read, total)) = read else {
            return Ok(None);
        };
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {ALBUM_COLUMNS} FROM spotify_discography d
             JOIN spotify_album a ON a.spotify_id = d.album_id
             WHERE d.artist_id = ?1 ORDER BY d.position"
        ))?;
        let albums = stmt
            .query_map([artist_id], album_row)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(StoredDiscography {
            albums,
            read,
            total,
        }))
    }
}

/// An artist's releases on Spotify, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredDiscography {
    /// In Spotify's order.
    pub albums: Vec<SpotifyAlbum>,
    /// When they were read (Unix seconds).
    pub read: i64,
    /// Spotify's count of them all while only the first are stored.
    pub total: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album(id: &str, name: &str) -> SpotifyAlbum {
        SpotifyAlbum {
            spotify_id: id.into(),
            name: name.into(),
            artist: "Stray Kids".into(),
            artist_ids: vec!["skz".into()],
            album_type: "album".into(),
            year: Some(2023),
            total_tracks: 8,
            image_url: Some(format!("https://i/{id}")),
            upc: None,
        }
    }

    /// A saved-albums sync deleted every unsaved album outside a
    /// discography, also a new release's and one whose songs are kept.
    #[test]
    fn a_sync_of_saved_albums_keeps_albums_still_needed() {
        let mut db = Database::open_in_memory().unwrap();
        db.store_spotify_album(&album("kept", "MAXIDENT")).unwrap();
        db.store_spotify_album_tracks("kept", "[]", 1).unwrap();
        db.store_spotify_album(&album("bell", "ATE")).unwrap();
        db.replace_new_releases(
            "skz",
            &[crate::db::NewRelease {
                deezer_id: 1,
                artist_spotify_id: "skz".into(),
                title: "ATE".into(),
                kind: "album".into(),
                release_date: "2026-12-01".into(),
                spotify_album_id: Some("bell".into()),
                ..Default::default()
            }],
        )
        .unwrap();
        db.store_spotify_album(&album("gone", "NOEASY")).unwrap();

        db.replace_saved_albums(&[]).unwrap();
        assert!(db.spotify_album("kept").unwrap().is_some());
        assert!(db.spotify_album("bell").unwrap().is_some());
        assert!(db.spotify_album("gone").unwrap().is_none());
    }

    #[test]
    fn saved_albums_follow_spotify_and_discographies_stay() {
        let mut db = Database::open_in_memory().unwrap();
        db.replace_saved_albums(&[album("a", "ROCK-STAR"), album("b", "5-STAR")])
            .unwrap();
        let names: Vec<String> = db
            .saved_albums()
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, ["ROCK-STAR", "5-STAR"]);
        assert_eq!(db.spotify_album("a").unwrap().unwrap().artist_ids, ["skz"]);

        // "b" is also in a discography: unsaving keeps it there.
        assert_eq!(db.discography("skz").unwrap(), None);
        db.store_discography(
            "skz",
            &[album("b", "5-STAR"), album("c", "ODDINARY")],
            7,
            Some(52),
        )
        .unwrap();
        db.replace_saved_albums(&[album("a", "ROCK-STAR")]).unwrap();
        assert_eq!(db.saved_albums().unwrap().len(), 1);
        let stored = db.discography("skz").unwrap().unwrap();
        assert_eq!((stored.read, stored.total), (7, Some(52)));
        assert_eq!(
            stored
                .albums
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>(),
            ["5-STAR", "ODDINARY"]
        );
        // All of them read: no count left.
        db.store_discography("skz", &[album("b", "5-STAR")], 8, None)
            .unwrap();
        assert_eq!(db.discography("skz").unwrap().unwrap().total, None);
    }

    #[test]
    fn one_album_saved_and_one_artist_followed() {
        let mut db = Database::open_in_memory().unwrap();
        db.replace_saved_albums(&[album("a", "ROCK-STAR")]).unwrap();
        db.set_album_saved(&album("b", "5-STAR"), true).unwrap();
        let saved: Vec<String> = db
            .saved_albums()
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(saved, ["5-STAR", "ROCK-STAR"]);
        assert!(db.is_album_saved("b").unwrap());
        db.set_album_saved(&album("b", "5-STAR"), false).unwrap();
        assert!(!db.is_album_saved("b").unwrap());
        // Still known (its panel is open).
        assert!(db.spotify_album("b").unwrap().is_some());
        assert!(!db.is_album_saved("unknown").unwrap());

        let artist = SpotifyArtist {
            spotify_id: "a".into(),
            name: "A".into(),
            image_url: None,
            genres: Vec::new(),
        };
        db.replace_followed_artists(&[artist]).unwrap();
        db.set_artist_followed("z", "Zico", true).unwrap();
        let followed: Vec<String> = db
            .followed_artists()
            .unwrap()
            .into_iter()
            .map(|a| a.spotify_id)
            .collect();
        assert_eq!(followed, ["z", "a"]);
        db.set_artist_followed("a", "", false).unwrap();
        assert!(!db.is_artist_followed("a").unwrap());
        assert!(db.is_artist_followed("z").unwrap());
    }

    #[test]
    fn followed_artists_follow_spotify() {
        let mut db = Database::open_in_memory().unwrap();
        let artist = |id: &str| SpotifyArtist {
            spotify_id: id.into(),
            name: id.to_uppercase(),
            image_url: None,
            genres: vec!["k-pop".into()],
        };
        db.replace_followed_artists(&[artist("a"), artist("b")])
            .unwrap();
        db.replace_followed_artists(&[artist("b")]).unwrap();
        let followed = db.followed_artists().unwrap();
        assert_eq!(followed.len(), 1);
        assert_eq!(followed[0].genres, ["k-pop"]);
        // Still known (for its page), just not followed.
        assert!(db.spotify_artist("a").unwrap().is_some());
        // Disconnected: all go.
        db.forget_spotify().unwrap();
        assert!(db.followed_artists().unwrap().is_empty());
        assert!(db.spotify_artist("a").unwrap().is_none());
    }
}
