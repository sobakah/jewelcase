//! Listening statistics (CONCEPT.md §6.3): the play log and what played
//! most in a period, with the change against the period before.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};

use super::{Database, Result, join_list, split_list};
use crate::library::artists::{spotify_artist_names, track_artist_names_keeping};

/// One play from the log.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlayEntry {
    /// Unix seconds.
    pub played: i64,
    pub ms_played: u64,
    /// A library song, or a streamed one as -stream_track.id.
    pub track_id: i64,
    pub title: String,
    /// As shown; several joined.
    pub artist: Option<String>,
    /// The artists one by one. Empty: only the text is known (a file with
    /// one ARTIST value), which is split.
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
}

/// How an entry moved against the period before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trend {
    /// Not among the previous period's plays.
    New,
    /// Places up (positive) or down (negative); 0: the same place.
    Moved(i32),
}

/// A song, artist, album or genre with its plays in the period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranked {
    pub name: String,
    /// The artist (songs and albums).
    pub artist: Option<String>,
    pub plays: u32,
    pub ms_played: u64,
    /// The song played last (for covers and playing it).
    pub track_id: i64,
    /// That song's album, as logged (songs only).
    pub album: Option<String>,
    /// None when there's nothing to compare with (no earlier plays).
    pub trend: Option<Trend>,
}

/// What played in a period.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub plays: u32,
    pub ms_played: u64,
    pub songs: Vec<Ranked>,
    pub artists: Vec<Ranked>,
    pub albums: Vec<Ranked>,
    pub genres: Vec<Ranked>,
}

impl Database {
    /// Logs a play of `track_id` (a library song or `-stream_track.id`),
    /// copying what it is; songs that are neither aren't logged.
    pub fn log_play(&mut self, track_id: i64, played: i64, ms_played: u64) -> Result<()> {
        let (artists, listed) = self.stream_artists(track_id)?;
        self.conn.execute(
            "INSERT INTO play_log (played, ms_played, track_id, title, artist, album, album_artist,
               genre, artists)
             SELECT ?2, ?3, id, coalesce(title, ''), artist, album, coalesce(album_artist, artist),
                    nullif(substr(genres, 1, instr(genres || char(31), char(31)) - 1), ''),
                    nullif(artists, '')
             FROM track WHERE id = ?1
             UNION ALL
             SELECT ?2, ?3, -id, title, artist, album, coalesce(?4, artist), NULL, ?5
             FROM stream_track WHERE id = -?1",
            params![
                track_id,
                played,
                ms_played as i64,
                artists.first().filter(|_| listed),
                (!artists.is_empty()).then(|| join_list(&artists)),
            ],
        )?;
        Ok(())
    }

    /// A streamed song's artists one by one, and whether Spotify listed them
    /// so: else it's what the joined text tells. Empty for a library song.
    fn stream_artists(&self, track_id: i64) -> Result<(Vec<String>, bool)> {
        let song: Option<(Option<String>, Option<String>)> = self
            .conn
            .query_row(
                "SELECT artists, artist FROM stream_track WHERE id = -?1",
                [track_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(match song {
            Some((Some(list), _)) => (split_list(list), true),
            Some((None, Some(credit))) => (
                split_streamed(&credit, &names_for_splitting(&self.conn)?),
                false,
            ),
            _ => (Vec::new(), false),
        })
    }

    /// An artist's songs you played most, most first (then the most
    /// recently played): (song, plays). Library songs on their albums or
    /// with them as a track artist (`artist_id`, if a library artist), and
    /// streamed songs by `name`.
    pub fn artist_most_played(
        &self,
        artist_id: Option<i64>,
        name: &str,
        limit: usize,
    ) -> Result<Vec<(i64, u32)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT p.track_id, count(*) AS plays FROM play_log p
             WHERE p.track_id IN (
                     SELECT track_id FROM track_artist WHERE artist_id = ?1
                     UNION
                     SELECT t.id FROM track t
                       JOIN album_artist aa ON aa.album_id = t.album_id
                     WHERE aa.artist_id = ?1)
                OR (p.track_id < 0
                    AND (ulower(p.artist) = ulower(?2) OR ulower(p.album_artist) = ulower(?2)))
             GROUP BY p.track_id
             ORDER BY plays DESC, max(p.played) DESC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![artist_id.unwrap_or(-1), name, limit as i64],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Points plays whose song is gone at the same song (title and artist)
    /// under the ID it has now: a song that was removed and scanned in again
    /// gets a new one, and its plays lost their cover and couldn't be played.
    /// The library's song on the same album (an "Intro" on another album
    /// isn't the same song; a play without one takes the only song), else the streamed one on it or the only one
    /// streamed (Spotify names editions differently). Streamed plays go to
    /// the library's song on the same album once it has one, so a song that
    /// comes back gets its plays back. Returns how many plays.
    pub fn relink_plays(&mut self) -> Result<usize> {
        type Song = (String, Option<String>, Option<String>);
        type Candidates = Vec<(i64, String)>;
        let lower = |text: &Option<String>| text.as_deref().unwrap_or_default().to_lowercase();
        // (play, song, lost): streamed plays with their song still there
        // aren't lost, but may have a library song now.
        let plays: Vec<(i64, Song, bool)> = self
            .conn
            .prepare(
                "SELECT id, title, coalesce(artist, album_artist), album, lost FROM (
                   SELECT p.*, CASE WHEN p.track_id > 0
                     THEN NOT EXISTS (SELECT 1 FROM track WHERE id = p.track_id)
                     ELSE NOT EXISTS (SELECT 1 FROM stream_track WHERE id = -p.track_id)
                   END AS lost FROM play_log p)
                 WHERE title <> '' AND (lost OR track_id < 0)",
            )?
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    (row.get(1)?, row.get(2)?, row.get(3)?),
                    row.get(4)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        if plays.is_empty() {
            return Ok(0);
        }
        let wanted: HashSet<(String, String)> = plays
            .iter()
            .map(|(_, (title, artist, _), _)| (title.to_lowercase(), lower(artist)))
            .collect();
        // (library songs, streamed songs), each in the order it was added.
        let mut found: HashMap<(String, String), (Candidates, Candidates)> = HashMap::new();
        for (sql, library) in [
            (
                "SELECT id, coalesce(title, ''), coalesce(artist, album_artist), album FROM track
                 ORDER BY id",
                true,
            ),
            (
                "SELECT -id, title, artist, album FROM stream_track ORDER BY id",
                false,
            ),
        ] {
            let mut stmt = self.conn.prepare(sql)?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })?;
            for row in rows {
                let (id, title, artist, album) = row?;
                let key = (title.to_lowercase(), lower(&artist));
                if wanted.contains(&key) {
                    let entry = found.entry(key).or_default();
                    let list = if library { &mut entry.0 } else { &mut entry.1 };
                    list.push((id, lower(&album)));
                }
            }
        }
        // The song on that album, else (if `only` allows) the only one.
        let pick = |songs: &Candidates, album: &str, only: bool| -> Option<i64> {
            songs
                .iter()
                .find(|(_, a)| a == album)
                .or(match songs.as_slice() {
                    [one] if only => Some(one),
                    _ => None,
                })
                .map(|(id, _)| *id)
        };
        let tx = self.conn.transaction()?;
        let mut linked = 0;
        {
            let mut stmt = tx.prepare("UPDATE play_log SET track_id = ?2 WHERE id = ?1")?;
            for (play, (title, artist, album), lost) in &plays {
                let Some((library, streamed)) = found.get(&(title.to_lowercase(), lower(artist)))
                else {
                    continue;
                };
                let album = lower(album);
                let song = pick(library, &album, album.is_empty())
                    .or_else(|| lost.then(|| pick(streamed, &album, true)).flatten());
                if let Some(song) = song {
                    linked += stmt.execute(params![play, song])?;
                }
            }
        }
        tx.commit()?;
        Ok(linked)
    }

    /// Spotify's picture of an album, from anything kept that names it:
    /// songs streamed or in playlists, and albums met on Spotify.
    pub fn spotify_album_picture(
        &self,
        title: &str,
        artist: Option<&str>,
    ) -> Result<Option<String>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT image_url FROM (
                   SELECT image_url, album AS title, artist FROM stream_track
                   UNION ALL SELECT image_url, album, artist FROM playlist_item
                   UNION ALL SELECT image_url, name, artist FROM spotify_album)
                 WHERE image_url IS NOT NULL AND ulower(title) = ulower(?1)
                   -- 'Artist', or the first of 'Artist, Guest'.
                   AND ulower(substr(artist || ', ', 1, length(?2) + 2)) = ulower(?2 || ', ')
                 LIMIT 1",
            )?
            .query_row(params![title, artist.unwrap_or_default()], |row| row.get(0))
            .optional()?)
    }

    /// A Spotify artist met before, by name: the one a search matched, else
    /// the only one of that name.
    pub fn spotify_artist_named(&self, name: &str) -> Result<Option<super::SpotifyArtist>> {
        if let Some((Some(id), _)) = self.spotify_artist_match(name)?
            && let Some(artist) = self.spotify_artist(&id)?
        {
            return Ok(Some(artist));
        }
        let ids: Vec<String> = self
            .conn
            .prepare_cached(
                "SELECT spotify_id FROM spotify_artist WHERE ulower(name) = ulower(?1) LIMIT 2",
            )?
            .query_map([name], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        match ids.as_slice() {
            [id] => self.spotify_artist(id),
            _ => Ok(None),
        }
    }

    /// The plays from `from` (inclusive) to `to` (exclusive), oldest first.
    pub fn play_log(&self, from: i64, to: i64) -> Result<Vec<PlayEntry>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT played, ms_played, track_id, title, artist, album, album_artist, genre, artists
             FROM play_log WHERE played >= ?1 AND played < ?2 ORDER BY played, id",
        )?;
        let rows = stmt.query_map(params![from, to], |row| {
            Ok(PlayEntry {
                played: row.get(0)?,
                ms_played: row.get::<_, i64>(1)?.max(0) as u64,
                track_id: row.get(2)?,
                title: row.get(3)?,
                artist: row.get(4)?,
                album: row.get(5)?,
                album_artist: row.get(6)?,
                genre: row.get(7)?,
                artists: split_list(row.get::<_, Option<String>>(8)?.unwrap_or_default()),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// When the first play was logged.
    pub fn first_play(&self) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row("SELECT min(played) FROM play_log", [], |row| row.get(0))
            .optional()?
            .flatten())
    }

    /// Deletes the whole log (Preferences → Privacy); plays read from Jewelcase Mobile's sync
    /// file aren't read again.
    pub fn delete_play_log(&mut self) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO skipped_play (remote_id)
             SELECT remote_id FROM play_log WHERE remote_id IS NOT NULL",
            [],
        )?;
        tx.execute("DELETE FROM play_log", [])?;
        tx.commit()?;
        Ok(())
    }

    /// A library album by title and artist credit (any case), else by
    /// title alone when only one album has it: (id, cover key).
    pub fn album_named(
        &self,
        title: &str,
        artist: Option<&str>,
    ) -> Result<Option<(i64, Option<String>)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, cover_key, ulower(artist_credit) = ulower(?2) FROM album
             WHERE ulower(title) = ulower(?1) ORDER BY 3 DESC, id",
        )?;
        let found: Vec<(i64, Option<String>, bool)> = stmt
            .query_map(params![title, artist.unwrap_or_default()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(match found.as_slice() {
            [(id, cover, true), ..] | [(id, cover, false)] => Some((*id, cover.clone())),
            _ => None,
        })
    }

    /// The names that stay whole in the statistics, lowercase: a file's
    /// credit that is one of them isn't split.
    pub fn known_artist_names(&self) -> Result<HashSet<String>> {
        Ok(known_names(&self.conn)?)
    }

    /// A library artist by name (any case).
    pub fn artist_named(&self, name: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM artist WHERE ulower(name) = ulower(?1) ORDER BY id LIMIT 1",
                params![name],
                |row| row.get(0),
            )
            .optional()?)
    }
}

/// The library's artists, and those listed one by one for songs and plays.
/// Not Spotify's artists (`spotify_artist`), which may go at any time.
fn known_names(conn: &Connection) -> rusqlite::Result<HashSet<String>> {
    let mut names: HashSet<String> = conn
        .prepare("SELECT ulower(name) FROM artist")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut lists = conn.prepare(
        "SELECT artists FROM play_log WHERE artists <> ''
         UNION SELECT artists FROM stream_track WHERE artists <> ''
         UNION SELECT artists FROM track WHERE artists <> ''",
    )?;
    for list in lists.query_map([], |row| row.get(0))? {
        names.extend(split_list(list?).iter().map(|name| name.to_lowercase()));
    }
    Ok(names)
}

/// The names known now, lowercase, to split a Spotify song's joined artists
/// with where its list isn't known.
pub(super) fn names_for_splitting(conn: &Connection) -> rusqlite::Result<HashSet<String>> {
    let mut names = known_names(conn)?;
    for name in conn
        .prepare("SELECT ulower(name) FROM spotify_artist")?
        .query_map([], |row| row.get(0))?
    {
        names.insert(name?);
    }
    Ok(names)
}

pub(super) fn split_streamed(credit: &str, known: &HashSet<String>) -> Vec<String> {
    spotify_artist_names(credit, |name| known.contains(&name.to_lowercase()))
}

impl Summary {
    /// What played most in `current`, each list compared with `previous`
    /// (the period before; empty: no trends). `known`: lowercase artist
    /// names that stay whole ([`Database::known_artist_names`]).
    pub fn new(current: &[PlayEntry], previous: &[PlayEntry], known: &HashSet<String>) -> Self {
        let compare = !previous.is_empty();
        let with_trend = |kind: Kind| {
            let mut now = tally(current, kind, known);
            if compare {
                let before: HashMap<String, usize> = tally(previous, kind, known)
                    .into_iter()
                    .enumerate()
                    .map(|(place, r)| (kind.key_of(&r), place))
                    .collect();
                for (place, entry) in now.iter_mut().enumerate() {
                    entry.trend = Some(match before.get(&kind.key_of(entry)) {
                        Some(&was) => Trend::Moved(was as i32 - place as i32),
                        None => Trend::New,
                    });
                }
            }
            now
        };
        Summary {
            plays: current.len() as u32,
            ms_played: current.iter().map(|e| e.ms_played).sum(),
            songs: with_trend(Kind::Song),
            artists: with_trend(Kind::Artist),
            albums: with_trend(Kind::Album),
            genres: with_trend(Kind::Genre),
        }
    }
}

/// The artists in lists (true) and credits met so far.
type Names = HashMap<(bool, String), Vec<String>>;

/// The artists of a play, each once (also for "A & B feat. A"): as listed,
/// else the names in its credit. `names` caches them.
fn credited<'a>(entry: &PlayEntry, names: &'a mut Names, known: &HashSet<String>) -> &'a [String] {
    let Some(credit) = entry.artist.as_deref().or(entry.album_artist.as_deref()) else {
        return &[];
    };
    // A list of one name reads like the credit of a play without a list,
    // which may be split.
    let key = if entry.artists.is_empty() {
        (false, credit.to_owned())
    } else {
        (true, join_list(&entry.artists))
    };
    names.entry(key).or_insert_with(|| {
        let mut found = if entry.artists.is_empty() {
            track_artist_names_keeping(credit, |n| known.contains(&n.to_lowercase()))
        } else {
            entry.artists.clone()
        };
        let mut seen = HashSet::new();
        found.retain(|n| seen.insert(n.to_lowercase()));
        found
    })
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Song,
    Artist,
    Album,
    Genre,
}

impl Kind {
    /// The groups a play counts for, as (key, name, artist). `names`
    /// caches the names in artist credits (they repeat a lot).
    fn groups(
        self,
        entry: &PlayEntry,
        names: &mut Names,
        known: &HashSet<String>,
    ) -> Vec<(String, String, Option<String>)> {
        match self {
            // The same title and artist is the same song, also when it
            // played from the library once and from Spotify another time.
            Kind::Song => vec![(
                format!(
                    "{}\u{1f}{}",
                    entry.title.to_lowercase(),
                    entry.artist.as_deref().unwrap_or_default().to_lowercase()
                ),
                entry.title.clone(),
                entry.artist.clone(),
            )],
            // Every credited artist ("A feat. B" counts for both).
            Kind::Artist => credited(entry, names, known)
                .iter()
                .map(|name| (name.to_lowercase(), name.clone(), None))
                .collect(),
            Kind::Album => entry
                .album
                .iter()
                .filter(|album| !album.trim().is_empty())
                .map(|album| {
                    let mut artist = entry.album_artist.clone().or_else(|| entry.artist.clone());
                    // A streamed song's album artist may be all its
                    // artists: the songs with guests are of the same album.
                    if entry.track_id < 0
                        && artist == entry.artist
                        && let Some(first) = credited(entry, names, known).first()
                    {
                        artist = Some(first.clone());
                    }
                    (
                        format!(
                            "{}\u{1f}{}",
                            album.to_lowercase(),
                            artist.as_deref().unwrap_or_default().to_lowercase()
                        ),
                        album.clone(),
                        artist,
                    )
                })
                .collect(),
            Kind::Genre => entry
                .genre
                .iter()
                .filter(|genre| !genre.trim().is_empty())
                .map(|genre| (genre.trim().to_lowercase(), genre.trim().to_owned(), None))
                .collect(),
        }
    }

    fn key_of(self, ranked: &Ranked) -> String {
        match self {
            Kind::Song | Kind::Album => format!(
                "{}\u{1f}{}",
                ranked.name.to_lowercase(),
                ranked.artist.as_deref().unwrap_or_default().to_lowercase()
            ),
            Kind::Artist | Kind::Genre => ranked.name.to_lowercase(),
        }
    }
}

/// Plays per group, most first (then listening time, then name).
fn tally(entries: &[PlayEntry], kind: Kind, known: &HashSet<String>) -> Vec<Ranked> {
    let mut groups: HashMap<String, Ranked> = HashMap::new();
    let mut names = HashMap::new();
    for entry in entries {
        for (key, name, artist) in kind.groups(entry, &mut names, known) {
            let ranked = groups.entry(key).or_insert_with(|| Ranked {
                name: name.clone(),
                artist: artist.clone(),
                plays: 0,
                ms_played: 0,
                track_id: entry.track_id,
                album: None,
                trend: None,
            });
            ranked.plays += 1;
            ranked.ms_played += entry.ms_played;
            // Entries come oldest first: the latest names and song win.
            ranked.name = name;
            ranked.artist = artist;
            ranked.track_id = entry.track_id;
            if matches!(kind, Kind::Song) {
                ranked.album.clone_from(&entry.album);
            }
        }
    }
    let mut ranked: Vec<Ranked> = groups.into_values().collect();
    ranked.sort_by(|a, b| {
        b.plays
            .cmp(&a.plays)
            .then(b.ms_played.cmp(&a.ms_played))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::StreamInfo;
    use crate::db::tests::{file, rebuild};

    fn play(title: &str, artist: &str, album: &str, genre: Option<&str>) -> PlayEntry {
        PlayEntry {
            played: 0,
            ms_played: 1000,
            track_id: 1,
            title: title.into(),
            artist: Some(artist.into()),
            artists: Vec::new(),
            album: Some(album.into()),
            album_artist: Some(artist.into()),
            genre: genre.map(Into::into),
        }
    }

    #[test]
    fn a_streamed_album_with_guests_is_one_album() {
        let streamed = |artist: &str, album: &str| PlayEntry {
            track_id: -1,
            ..play("Song", artist, album, None)
        };
        let known = HashSet::from(["earth, wind & fire".to_owned()]);
        let plays = [
            streamed("RM", "Indigo"),
            streamed("RM, eAeon", "Indigo"),
            // Logged with its first artist.
            PlayEntry {
                album_artist: Some("RM".into()),
                ..streamed("RM, Youjeen", "Indigo")
            },
            streamed("Earth, Wind & Fire", "Gratitude"),
        ];
        let albums: Vec<(String, Option<String>, u32)> = Summary::new(&plays, &[], &known)
            .albums
            .into_iter()
            .map(|a| (a.name, a.artist, a.plays))
            .collect();
        assert_eq!(
            albums,
            [
                ("Indigo".into(), Some("RM".into()), 3),
                ("Gratitude".into(), Some("Earth, Wind & Fire".into()), 1),
            ]
        );
    }

    /// The artists the statistics count for everything played.
    fn counted(db: &Database) -> Vec<(String, u32)> {
        let log = db.play_log(0, i64::MAX).unwrap();
        let known = db.known_artist_names().unwrap();
        let mut artists: Vec<(String, u32)> = (Summary::new(&log, &[], &known).artists)
            .into_iter()
            .map(|a| (a.name, a.plays))
            .collect();
        artists.sort();
        artists
    }

    fn streamed(db: &mut Database, uri: &str, artists: &[&str], listed: bool) -> i64 {
        let names: Vec<String> = artists.iter().map(|a| (*a).to_owned()).collect();
        db.stream_track_id(&StreamInfo {
            uri: uri.into(),
            title: uri.into(),
            artist: Some(names.join(", ")),
            artists: if listed { names } else { Vec::new() },
            ..StreamInfo::default()
        })
        .unwrap()
    }

    /// Commas in names, with no Spotify artist known: the songs bring their
    /// artists one by one.
    #[test]
    fn listed_artists_count_whole() {
        let mut db = Database::open_in_memory().unwrap();
        for (uri, artists) in [
            ("a", &["Earth, Wind & Fire"][..]),
            ("b", &["Tyler, The Creator", "Kali Uchis"]),
            ("c", &["Kali Uchis", "Tyler, The Creator"]),
        ] {
            let song = streamed(&mut db, uri, artists, true);
            db.log_play(song, 1, 1000).unwrap();
        }
        let mut two = file("/m/A/B/01.flac", "B", "Two", 1);
        two.tags.artist = Some("Crosby, Stills & Nash, Adele".into());
        two.tags.artists = vec!["Crosby, Stills & Nash".into(), "Adele".into()];
        db.upsert_tracks(&[two], 1).unwrap();
        db.log_play(track_id(&db, "/m/A/B/01.flac"), 1, 1000)
            .unwrap();
        let expected = [
            ("Adele", 1),
            ("Crosby, Stills & Nash", 1),
            ("Earth, Wind & Fire", 1),
            ("Kali Uchis", 2),
            ("Tyler, The Creator", 2),
        ];
        assert_eq!(counted(&db), expected.map(|(n, p)| (n.to_owned(), p)));
    }

    /// A play of a song known only with the joined text is split when it's
    /// logged, and put right once Spotify lists the artists.
    #[test]
    fn a_list_read_later_corrects_the_plays() {
        let mut db = Database::open_in_memory().unwrap();
        let guest = ["Kali Uchis", "Tyler, The Creator"];
        let song = streamed(&mut db, "a", &guest, false);
        db.log_play(song, 1, 1000).unwrap();
        // Another credit than Spotify's now: what played stays.
        let other = streamed(&mut db, "b", &["RM, eAeon"], false);
        db.log_play(other, 1, 1000).unwrap();
        db.stream_track_id(&StreamInfo {
            uri: "b".into(),
            title: "b".into(),
            artist: Some("RM".into()),
            artists: vec!["RM".into()],
            ..StreamInfo::default()
        })
        .unwrap();
        let names = |db: &Database| -> Vec<String> {
            counted(db).into_iter().map(|(name, _)| name).collect()
        };
        assert_eq!(
            names(&db),
            ["Kali Uchis", "RM", "The Creator", "Tyler", "eAeon"]
        );
        streamed(&mut db, "a", &guest, true);
        assert_eq!(
            names(&db),
            ["Kali Uchis", "RM", "Tyler, The Creator", "eAeon"]
        );
    }

    /// A file's credit that isn't a library artist's ("Various Artists" is)
    /// stays whole once a song listed the name, and a list of one name isn't
    /// taken for such a credit, whichever played first.
    #[test]
    fn a_credit_and_a_list_with_the_same_text() {
        let mut db = Database::open_in_memory().unwrap();
        let band = "Earth, Wind & Fire";
        let mut song = file("/m/V/01.flac", "V", "One", 1);
        song.tags.artist = Some(band.into());
        song.tags.album_artist = Some("Various Artists".into());
        db.upsert_tracks(&[song], 1).unwrap();
        db.log_play(track_id(&db, "/m/V/01.flac"), 1, 1000).unwrap();
        let spotifys = streamed(&mut db, "a", &[band], true);
        db.log_play(spotifys, 2, 1000).unwrap();
        assert_eq!(counted(&db), [(band.to_owned(), 2)]);

        let log = db.play_log(0, i64::MAX).unwrap();
        let artists = Summary::new(&log, &[], &HashSet::new()).artists;
        let plays = |name: &str| artists.iter().find(|a| a.name == name).map(|a| a.plays);
        assert_eq!((plays(band), plays("Earth")), (Some(1), Some(1)));
    }

    /// The album of a play with a guessed list went under half a name for good.
    #[test]
    fn a_play_without_a_list_keeps_its_album_together() {
        let mut db = Database::open_in_memory().unwrap();
        let play = |db: &mut Database, listed: bool| {
            let song = db
                .stream_track_id(&StreamInfo {
                    uri: "a".into(),
                    title: "EARFQUAKE".into(),
                    artist: Some("Tyler, The Creator".into()),
                    artists: (listed.then(|| "Tyler, The Creator".to_owned()))
                        .into_iter()
                        .collect(),
                    album: Some("IGOR".into()),
                    ..StreamInfo::default()
                })
                .unwrap();
            db.log_play(song, 1, 1000).unwrap();
        };
        play(&mut db, false);
        play(&mut db, true);
        let log = db.play_log(0, i64::MAX).unwrap();
        let albums = Summary::new(&log, &[], &HashSet::new()).albums;
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].artist.as_deref(), Some("Tyler, The Creator"));
    }

    /// Plays from before the update had only the joined text.
    #[test]
    fn a_files_artists_reach_its_earlier_plays() {
        let mut db = Database::open_in_memory().unwrap();
        let mut song = file("/m/A/01.flac", "B", "Two", 1);
        song.tags.artist = Some("Kali Uchis, Tyler, The Creator".into());
        db.upsert_tracks(&[song.clone()], 1).unwrap();
        db.log_play(track_id(&db, "/m/A/01.flac"), 1, 1000).unwrap();
        song.tags.artists = vec!["Kali Uchis".into(), "Tyler, The Creator".into()];
        db.upsert_tracks(&[song.clone()], 2).unwrap();
        assert_eq!(
            db.play_log(0, 9).unwrap()[0].artists,
            ["Kali Uchis", "Tyler, The Creator"]
        );
    }

    /// An artist page's "Your Most Played": the artist's library songs
    /// and streamed ones by name, most played first.
    #[test]
    fn an_artists_most_played_songs() {
        let mut db = Database::open_in_memory().unwrap();
        db.upsert_tracks(
            &[
                file("/m/A/B/01.flac", "B", "One", 1),
                file("/m/A/B/02.flac", "B", "Two", 2),
            ],
            1,
        )
        .unwrap();
        rebuild(&mut db);
        let ids: Vec<i64> = db
            .conn
            .prepare("SELECT id FROM track ORDER BY title")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let (one, two) = (ids[0], ids[1]);
        let adele = db.artist_named("Adele").unwrap().unwrap();
        let stream = db
            .stream_track_id(&StreamInfo {
                uri: "spotify:track:s".into(),
                title: "Streamed".into(),
                artist: Some("adele".into()),
                duration_ms: 1000,
                ..StreamInfo::default()
            })
            .unwrap();
        let other = db
            .stream_track_id(&StreamInfo {
                uri: "spotify:track:o".into(),
                title: "Other".into(),
                artist: Some("Someone".into()),
                duration_ms: 1000,
                ..StreamInfo::default()
            })
            .unwrap();
        for (track, at) in [
            (two, 1),
            (two, 2),
            (one, 3),
            (stream, 4),
            (stream, 5),
            (other, 6),
        ] {
            db.log_play(track, at, 1000).unwrap();
        }
        // Two plays each: the more recently played first.
        assert_eq!(
            db.artist_most_played(Some(adele), "Adele", 10).unwrap(),
            [(stream, 2), (two, 2), (one, 1)]
        );
        assert_eq!(
            db.artist_most_played(Some(adele), "Adele", 1)
                .unwrap()
                .len(),
            1
        );
        // A Spotify artist's page: only the streamed songs, by name.
        assert_eq!(
            db.artist_most_played(None, "Adele", 10).unwrap(),
            [(stream, 2)]
        );
    }

    #[test]
    fn plays_are_logged_with_what_played() {
        let mut db = Database::open_in_memory().unwrap();
        db.upsert_tracks(&[file("/m/A/B/01.flac", "B", "Local", 1)], 1)
            .unwrap();
        rebuild(&mut db);
        let local: i64 = db
            .conn
            .query_row("SELECT id FROM track", [], |row| row.get(0))
            .unwrap();
        let stream = db
            .stream_track_id(&StreamInfo {
                uri: "spotify:track:s".into(),
                title: "Streamed".into(),
                artist: Some("RM, eAeon".into()),
                album: Some("Indigo".into()),
                duration_ms: 1000,
                ..StreamInfo::default()
            })
            .unwrap();
        db.log_play(local, 10, 90_000).unwrap();
        db.log_play(stream, 20, 1000).unwrap();
        db.log_play(987_654, 30, 1000).unwrap();
        db.log_play(-987_654, 40, 1000).unwrap();
        let log = db.play_log(0, 100).unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].title, "Local");
        assert_eq!(log[0].album_artist.as_deref(), Some("Adele"));
        assert_eq!(log[0].genre.as_deref(), Some("Pop"));
        assert_eq!(log[0].ms_played, 90_000);
        assert_eq!(log[1].track_id, stream);
        assert_eq!(log[1].album.as_deref(), Some("Indigo"));
        assert_eq!(db.play_log(15, 100).unwrap().len(), 1);
        assert_eq!(db.first_play().unwrap(), Some(10));
        // Removed songs stay in the statistics; clearing the history
        // doesn't touch them.
        db.delete_tracks(&[std::path::PathBuf::from("/m/A/B/01.flac")])
            .unwrap();
        db.clear_history().unwrap();
        assert_eq!(db.play_log(0, 100).unwrap().len(), 2);
        db.delete_play_log().unwrap();
        assert!(db.play_log(0, 100).unwrap().is_empty());
        assert_eq!(db.first_play().unwrap(), None);
    }

    #[test]
    fn most_played_first_with_the_change_since_before() {
        let current = [
            play("Sorry", "Beyoncé", "Lemonade", Some("Pop")),
            play("Sorry", "Beyoncé", "Lemonade", Some("Pop")),
            play("Wild Flower", "RM (feat. Youjeen)", "Indigo", Some("K-Pop")),
            play("Hold Up", "Beyoncé", "Lemonade", None),
            play("Still Life", "RM, Anderson .Paak", "Indigo", Some("K-Pop")),
        ];
        let previous = [
            play("Wild Flower", "RM (feat. Youjeen)", "Indigo", None),
            play("Wild Flower", "RM (feat. Youjeen)", "Indigo", None),
            play("Sorry", "Beyoncé", "Lemonade", None),
        ];
        let summary = Summary::new(&current, &previous, &HashSet::new());
        assert_eq!(summary.plays, 5);
        assert_eq!(summary.ms_played, 5000);
        let songs: Vec<(&str, u32)> = summary
            .songs
            .iter()
            .map(|s| (s.name.as_str(), s.plays))
            .collect();
        assert_eq!(songs[0], ("Sorry", 2));
        assert_eq!(summary.songs[0].trend, Some(Trend::Moved(1)));
        let hold_up = summary.songs.iter().find(|s| s.name == "Hold Up").unwrap();
        assert_eq!(hold_up.trend, Some(Trend::New));
        // Each credited artist counts.
        let artists: Vec<(&str, u32)> = summary
            .artists
            .iter()
            .map(|a| (a.name.as_str(), a.plays))
            .collect();
        assert_eq!(artists[0], ("Beyoncé", 3));
        assert_eq!(artists[1], ("RM", 2));
        assert!(artists.contains(&("Youjeen", 1)));
        assert!(artists.contains(&("Anderson .Paak", 1)));
        assert_eq!(summary.albums[0].name, "Lemonade");
        assert_eq!(summary.albums[0].plays, 3);
        assert_eq!(summary.genres[0].name, "K-Pop");
        assert_eq!(summary.genres.len(), 2);
        // Nothing before: no trends.
        assert!(
            Summary::new(&current, &[], &HashSet::new())
                .songs
                .iter()
                .all(|s| s.trend.is_none())
        );
    }

    #[test]
    fn known_bands_stay_whole_and_each_artist_counts_once() {
        let known: HashSet<String> = ["mumford & sons", "earth, wind & fire"]
            .map(str::to_owned)
            .into();
        let current = [
            play("The Cave", "Mumford & Sons", "Sigh No More", None),
            play(
                "September",
                "Earth, Wind & Fire feat. Someone",
                "Best Of",
                None,
            ),
            play("Song", "A & B feat. A", "Album", None),
        ];
        let summary = Summary::new(&current, &[], &known);
        let mut artists: Vec<(&str, u32)> = summary
            .artists
            .iter()
            .map(|a| (a.name.as_str(), a.plays))
            .collect();
        artists.sort();
        assert_eq!(
            artists,
            [
                ("A", 1),
                ("B", 1),
                ("Earth, Wind & Fire", 1),
                ("Mumford & Sons", 1),
                ("Someone", 1)
            ]
        );
    }

    #[test]
    fn library_albums_and_artists_by_name() {
        let mut db = Database::open_in_memory().unwrap();
        db.upsert_tracks(&[file("/m/A/B/01.flac", "Twenty Five", "One", 1)], 1)
            .unwrap();
        rebuild(&mut db);
        let (id, cover) = db
            .album_named("twenty five", Some("adele"))
            .unwrap()
            .unwrap();
        assert!(id > 0);
        assert_eq!(cover.as_deref(), Some("eabc"));
        // The only album of that title, by another credit.
        assert!(
            db.album_named("Twenty Five", Some("Someone"))
                .unwrap()
                .is_some()
        );
        assert!(db.album_named("Nineteen", None).unwrap().is_none());
        assert!(db.artist_named("ADELE").unwrap().is_some());
        assert!(db.artist_named("Nobody").unwrap().is_none());
        assert!(db.known_artist_names().unwrap().contains("adele"));
    }

    fn stream(uri: &str, title: &str, artist: &str, album: &str, image: &str) -> StreamInfo {
        StreamInfo {
            uri: uri.into(),
            title: title.into(),
            artist: Some(artist.into()),
            album: Some(album.into()),
            duration_ms: 1000,
            image_url: Some(image.into()),
            ..StreamInfo::default()
        }
    }

    /// A song that left the library and came back got a new ID: its plays
    /// had no cover any more, and couldn't be played from the statistics.
    #[test]
    fn plays_follow_a_song_that_was_scanned_in_again() {
        let mut db = Database::open_in_memory().unwrap();
        let path = std::path::PathBuf::from("/m/A/B/01.flac");
        let files = [
            file("/m/A/B/01.flac", "B", "Élan", 1),
            file("/m/A/C/01.flac", "C", "Élan", 1),
        ];
        db.upsert_tracks(&files, 1).unwrap();
        let id = |db: &Database, path: &str| -> i64 {
            db.conn
                .query_row("SELECT id FROM track WHERE path = ?1", [path], |r| r.get(0))
                .unwrap()
        };
        let old = id(&db, "/m/A/B/01.flac");
        let other = id(&db, "/m/A/C/01.flac");
        db.log_play(old, 1, 1000).unwrap();
        db.log_play(other, 2, 1000).unwrap();
        let logged = |db: &Database| -> Vec<i64> {
            let log = db.play_log(0, 100).unwrap();
            log.iter().map(|p| p.track_id).collect()
        };
        assert_eq!(db.relink_plays().unwrap(), 0);

        db.delete_tracks(&[path]).unwrap();
        db.upsert_tracks(&files, 2).unwrap();
        let new = id(&db, "/m/A/B/01.flac");
        assert_ne!(new, old);
        // The same album's song, not the other of that name.
        assert_eq!(db.relink_plays().unwrap(), 1);
        assert_eq!(logged(&db), [new, other]);

        // Gone for good, but on Spotify: that one. Its title's case may
        // differ, beyond ASCII too.
        db.delete_tracks(&files.map(|f| f.path)).unwrap();
        assert_eq!(db.relink_plays().unwrap(), 0);
        assert_eq!(logged(&db), [new, other]);
        let streamed = db
            .stream_track_id(&stream("spotify:track:e", "ÉLAN", "adele", "B", "u"))
            .unwrap();
        assert_eq!(db.relink_plays().unwrap(), 2);
        assert_eq!(logged(&db), [streamed, streamed]);
    }

    fn track_id(db: &Database, path: &str) -> i64 {
        db.conn
            .query_row("SELECT id FROM track WHERE path = ?1", [path], |r| r.get(0))
            .unwrap()
    }

    fn logged(db: &Database) -> Vec<i64> {
        let log = db.play_log(0, 100).unwrap();
        log.iter().map(|p| p.track_id).collect()
    }

    /// Plays that went to the Spotify song while the file was gone stayed
    /// there when it came back: they point at a song that still exists.
    #[test]
    fn plays_come_back_from_spotify_with_their_song() {
        let mut db = Database::open_in_memory().unwrap();
        let files = [file("/m/A/B/01.flac", "B", "Hello", 1)];
        db.upsert_tracks(&files, 1).unwrap();
        let old = track_id(&db, "/m/A/B/01.flac");
        let streamed = db
            .stream_track_id(&stream("spotify:track:h", "Hello", "Adele", "B", "u"))
            .unwrap();
        let live = db
            .stream_track_id(&stream("spotify:track:l", "Hello", "Adele", "Live", "u"))
            .unwrap();
        db.log_play(old, 1, 1000).unwrap();
        db.log_play(live, 2, 1000).unwrap();

        db.delete_tracks(&[files[0].path.clone()]).unwrap();
        assert_eq!(db.relink_plays().unwrap(), 1);
        assert_eq!(logged(&db), [streamed, live]);

        db.upsert_tracks(&files, 2).unwrap();
        let new = track_id(&db, "/m/A/B/01.flac");
        assert_ne!(new, old);
        assert_eq!(db.relink_plays().unwrap(), 1);
        // The live version streamed is another album's song: it stays.
        assert_eq!(logged(&db), [new, live]);
        assert_eq!(db.relink_plays().unwrap(), 0);
    }

    /// A gone song's plays went to any song of that title and artist: an
    /// "Intro" on another album took them, with its cover.
    #[test]
    fn plays_dont_go_to_another_albums_song_of_that_name() {
        let mut db = Database::open_in_memory().unwrap();
        let files = [
            file("/m/A/B/01.flac", "B", "Intro", 1),
            file("/m/A/C/01.flac", "C", "Intro", 1),
        ];
        db.upsert_tracks(&files, 1).unwrap();
        let gone = track_id(&db, "/m/A/B/01.flac");
        db.log_play(gone, 1, 1000).unwrap();
        db.delete_tracks(&[files[0].path.clone()]).unwrap();
        assert_eq!(db.relink_plays().unwrap(), 0);
        assert_eq!(logged(&db), [gone]);
        // Two streamed ones of other albums: neither.
        db.stream_track_id(&stream("spotify:track:x", "Intro", "Adele", "X", "u"))
            .unwrap();
        db.stream_track_id(&stream("spotify:track:y", "Intro", "Adele", "Y", "u"))
            .unwrap();
        assert_eq!(db.relink_plays().unwrap(), 0);
        assert_eq!(logged(&db), [gone]);
    }

    #[test]
    fn pictures_from_whatever_names_the_album_or_artist() {
        let mut db = Database::open_in_memory().unwrap();
        db.stream_track_id(&stream(
            "spotify:track:a",
            "S",
            "Björk, Arca",
            "Vulnicura",
            "u1",
        ))
        .unwrap();
        let album = |title, artist| db.spotify_album_picture(title, artist).unwrap();
        assert_eq!(album("vulnicura", Some("Björk")).as_deref(), Some("u1"));
        assert_eq!(
            album("Vulnicura", Some("Björk, Arca")).as_deref(),
            Some("u1")
        );
        // Not another artist's album of that name.
        assert_eq!(album("Vulnicura", Some("Bj")), None);
        assert_eq!(album("Vulnicura", None), None);
        // Case beyond ASCII too.
        assert_eq!(album("VULNICURA", Some("BJÖRK")).as_deref(), Some("u1"));

        let artist = |id: &str, name: &str| super::super::SpotifyArtist {
            spotify_id: id.into(),
            name: name.into(),
            image_url: Some(id.into()),
            genres: Vec::new(),
        };
        for (id, name) in [("1", "Arca"), ("2", "Emp"), ("3", "EMP"), ("4", "Björk")] {
            db.store_spotify_artist(&artist(id, name)).unwrap();
        }
        let named = |db: &Database, name| {
            let found = db.spotify_artist_named(name).unwrap();
            found.map(|a| a.spotify_id)
        };
        assert_eq!(named(&db, "arca").as_deref(), Some("1"));
        assert_eq!(named(&db, "BJÖRK").as_deref(), Some("4"));
        // Two of one name: only the one a search found.
        assert_eq!(named(&db, "EMP"), None);
        db.store_spotify_artist_match("EMP", Some("3"), 1).unwrap();
        assert_eq!(named(&db, "EMP").as_deref(), Some("3"));
    }
}
