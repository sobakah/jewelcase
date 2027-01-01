//! The sync with Jewelcase Mobile through sync files (CONCEPT.md §6.4; the format is Jewelcase
//! Mobile's `docs/SYNC.md`): every device writes `jewelcase-sync-<device>.json` into a folder
//! both reach and reads the others'. Merged: the user's choices for Spotify songs and LRCLIB's
//! lyrics by the latest time per song, MusicBrainz's ISRCs by release, plays by id, local
//! playlists by UUID (the latest change wins whole; deletions are kept). Jewelcase writes
//! lyrembed's alias list too. This is the pure part: the app reads and writes the files.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::spotify::{GONE, listed, store_stream};
use super::stats::names_for_splitting;
use super::{Database, Result, StreamInfo, split_list};
use crate::library::artists::spotify_artist_names;

/// The sync files' format and version this reads and writes.
const FORMAT: &str = "jewelcase-sync";
const VERSION: i64 = 1;
pub const PREFIX: &str = "jewelcase-sync-";
pub const SUFFIX: &str = ".json";
/// A song of the phone with this close a length is the same.
const SAME_LENGTH_MS: i64 = 3_000;

/// The file name of a device's sync file.
pub fn file_name(device: &str) -> String {
    format!("{PREFIX}{device}{SUFFIX}")
}

/// Now, in Unix milliseconds.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// This installation in the sync.
#[derive(Debug, Clone)]
pub struct Device<'a> {
    /// Its UUID, made once.
    pub id: &'a str,
    pub name: &'a str,
}

/// Another device's file in the folder; `synced`: read (switched on in Preferences).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncDevice {
    pub id: String,
    pub name: String,
    /// When it was written, Unix ms.
    pub written: i64,
    pub synced: bool,
}

/// What a sync did: the other devices' files found (newest first) and the files skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncResult {
    pub devices: Vec<SyncDevice>,
    pub skipped: Vec<String>,
}

impl SyncResult {
    /// The names of the devices synced with.
    pub fn synced(&self) -> Vec<&str> {
        self.devices
            .iter()
            .filter(|d| d.synced)
            .map(|d| d.name.as_str())
            .collect()
    }
}

impl Database {
    /// Merges the files of the other devices `synced` says (by ID: switched on in
    /// Preferences; the others are still listed) (`files`: name and text; this device's own
    /// is passed over), and returns this device's file. `folders`: the library folders, which paths
    /// are relative to in the files; `aliases`: lyrembed's list to pass on.
    pub fn sync(
        &mut self,
        device: &Device,
        files: &[(String, String)],
        synced: impl Fn(&str) -> bool,
        folders: &[PathBuf],
        aliases: Option<&str>,
        now_ms: i64,
    ) -> Result<(String, SyncResult)> {
        let own = file_name(device.id);
        let mut result = SyncResult::default();
        let mut others = Vec::new();
        for (name, text) in files {
            if *name == own {
                continue;
            }
            match read(text).filter(|f| str_of(f, "device") != Some(device.id)) {
                Some(file) => others.push(file),
                None => result.skipped.push(name.clone()),
            }
        }
        others.sort_by_key(|f| f.get("written").and_then(Value::as_i64).unwrap_or(0));
        self.give_sync_ids()?;
        for file in &others {
            let id = str_of(file, "device").unwrap_or_default();
            let name = str_of(file, "name").filter(|n| !n.is_empty()).unwrap_or(id);
            let synced = synced(id);
            result.devices.push(SyncDevice {
                id: id.to_owned(),
                name: name.to_owned(),
                written: file.get("written").and_then(Value::as_i64).unwrap_or(0),
                synced,
            });
            if synced {
                self.merge(file, device, folders)?;
            }
        }
        result.devices.reverse();
        let text = self.snapshot(device, folders, aliases, now_ms)?.to_string();
        Ok((text, result))
    }

    fn merge(&mut self, file: &Value, device: &Device, folders: &[PathBuf]) -> Result<()> {
        // First: the artists listed for the plays tell names with a comma in the playlists.
        let tx = self.conn.unchecked_transaction()?;
        self.merge_plays(list(file, "plays"), device, folders)?;
        tx.commit()?;
        self.relink_plays()?;
        // Before the choices, which go to the entries there are.
        let mut playlists_changed = false;
        for playlist in list(file, "playlists") {
            playlists_changed |= self.merge_playlist(playlist, folders)?;
        }
        if playlists_changed {
            self.relink_playlists()?;
        }
        // Each kind in one transaction: committing entry by entry is slow.
        let tx = self.conn.unchecked_transaction()?;
        for choice in list(file, "choices") {
            self.merge_choice(choice, folders)?;
        }
        tx.commit()?;
        let tx = self.conn.unchecked_transaction()?;
        for release in list(file, "isrcs") {
            self.merge_release(release)?;
        }
        tx.commit()?;
        let tx = self.conn.unchecked_transaction()?;
        for lyrics in list(file, "lyrics") {
            self.merge_lyrics(lyrics)?;
        }
        tx.commit()?;
        Ok(())
    }

    // Choices ------------------------------------------------------------------------------

    /// A choice for a Spotify song: applied to every playlist entry of the song when newer than
    /// this side's (Jewelcase keeps choices per entry).
    fn merge_choice(&self, choice: &Value, folders: &[PathBuf]) -> Result<()> {
        let Some(uri) = str_of(choice, "uri") else {
            return Ok(());
        };
        let at = choice.get("at").and_then(Value::as_i64).unwrap_or(0);
        let mine: i64 = self.conn.query_row(
            "SELECT MAX(COALESCE((SELECT MAX(choice_at) FROM playlist_item WHERE spotify_uri = ?1), 0),
                        COALESCE((SELECT at FROM forgotten_choice WHERE uri = ?1), 0))",
            [uri],
            |row| row.get(0),
        )?;
        if at <= mine {
            return Ok(());
        }
        match str_of(choice, "choice") {
            Some("spotify") => {
                self.conn.execute(
                    "UPDATE playlist_item SET local_track_id = NULL, match_state = 'user_pinned_spotify',
                       suggested_track_id = NULL, choice_at = ?2 WHERE spotify_uri = ?1",
                    params![uri, at],
                )?;
                self.conn
                    .execute("DELETE FROM forgotten_choice WHERE uri = ?1", [uri])?;
            }
            Some("file") => {
                // A file this side doesn't have: nothing to play from here.
                let Some(track) = choice
                    .get("file")
                    .map(|f| self.find_track(f, folders))
                    .transpose()?
                    .flatten()
                else {
                    return Ok(());
                };
                self.conn.execute(
                    "UPDATE playlist_item SET local_track_id = ?2, match_state = 'user_matched',
                       suggested_track_id = NULL, choice_at = ?3 WHERE spotify_uri = ?1",
                    params![uri, track, at],
                )?;
                self.conn
                    .execute("DELETE FROM forgotten_choice WHERE uri = ?1", [uri])?;
            }
            _ => {
                self.conn.execute(
                    "UPDATE playlist_item SET local_track_id = NULL, match_state = 'spotify_only',
                       suggested_track_id = NULL, choice_at = NULL
                     WHERE spotify_uri = ?1 AND match_state IN ('user_matched', 'user_pinned_spotify')",
                    [uri],
                )?;
                self.conn.execute(
                    "INSERT OR REPLACE INTO forgotten_choice (uri, at) VALUES (?1, ?2)",
                    params![uri, at],
                )?;
            }
        }
        Ok(())
    }

    // ISRCs and lyrics -----------------------------------------------------------------------

    fn merge_release(&self, release: &Value) -> Result<()> {
        let Some(id) = str_of(release, "release") else {
            return Ok(());
        };
        let checked = release.get("checked").and_then(Value::as_i64).unwrap_or(0);
        let mine: Option<i64> = self
            .conn
            .query_row(
                "SELECT checked FROM mb_isrc_release WHERE release = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        if mine.is_some_and(|m| checked <= m) {
            return Ok(());
        }
        self.conn
            .execute("DELETE FROM mb_isrc WHERE release = ?1", [id])?;
        for entry in list(release, "isrcs") {
            let (Some(disc), Some(number), Some(isrc)) = (
                entry.get(0).and_then(Value::as_i64),
                entry.get(1).and_then(Value::as_i64),
                entry
                    .get(2)
                    .and_then(Value::as_str)
                    .filter(|i| i.len() == 12),
            ) else {
                continue;
            };
            self.conn.execute(
                "INSERT OR IGNORE INTO mb_isrc (release, disc, number, isrc) VALUES (?1, ?2, ?3, ?4)",
                params![id, disc, number, isrc.to_uppercase()],
            )?;
        }
        self.conn.execute(
            "INSERT OR REPLACE INTO mb_isrc_release (release, checked) VALUES (?1, ?2)",
            params![id, checked],
        )?;
        Ok(())
    }

    fn merge_lyrics(&self, lyrics: &Value) -> Result<()> {
        let Some(uri) = str_of(lyrics, "uri") else {
            return Ok(());
        };
        let checked = lyrics.get("checked").and_then(Value::as_i64).unwrap_or(0);
        let mine: Option<i64> = self
            .conn
            .query_row(
                "SELECT checked FROM online_lyrics WHERE uri = ?1",
                [uri],
                |row| row.get(0),
            )
            .optional()?;
        if mine.is_some_and(|m| checked <= m) {
            return Ok(());
        }
        self.conn.execute(
            "INSERT OR REPLACE INTO online_lyrics (uri, checked, found, synced, plain, instrumental)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                uri,
                checked,
                lyrics.get("found").and_then(Value::as_bool).unwrap_or(false),
                str_of(lyrics, "synced"),
                str_of(lyrics, "plain"),
                lyrics.get("instrumental").and_then(Value::as_bool).unwrap_or(false),
            ],
        )?;
        Ok(())
    }

    // Plays ------------------------------------------------------------------------------------

    /// The other device's plays this side hasn't got (nor deleted), kept with their id, and
    /// linked to the song here: by its path, else its Spotify URI, else its title and artist.
    fn merge_plays(&self, plays: &[Value], device: &Device, folders: &[PathBuf]) -> Result<()> {
        let mine = format!("{}:", device.id);
        // Read before without finding their song (the URI was ignored once).
        let unlinked: HashSet<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT remote_id FROM play_log WHERE remote_id IS NOT NULL AND track_id = 0",
            )?;
            stmt.query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        let have: HashSet<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT remote_id FROM play_log WHERE remote_id IS NOT NULL
                 UNION SELECT remote_id FROM skipped_play",
            )?;
            stmt.query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        // Read for the first Spotify song whose list isn't known.
        let mut known = None;
        for play in plays {
            let Some(id) = str_of(play, "id").filter(|id| {
                (!have.contains(*id) || unlinked.contains(*id)) && !id.starts_with(&mine)
            }) else {
                continue;
            };
            let mut track = match str_of(play, "path") {
                Some(path) => self.track_at(path, folders)?,
                None => None,
            };
            if track.is_none() {
                track = self.played_stream(play)?;
            }
            if have.contains(id) {
                if let Some(track) = track {
                    self.conn.execute(
                        "UPDATE play_log SET track_id = ?2 WHERE remote_id = ?1",
                        params![id, track],
                    )?;
                }
                continue;
            }
            self.conn.execute(
                "INSERT OR IGNORE INTO play_log (played, ms_played, track_id, title, artist, album,
                   album_artist, genre, remote_id, artists)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    play.get("played").and_then(Value::as_i64).unwrap_or(0),
                    play.get("msPlayed").and_then(Value::as_i64).unwrap_or(0),
                    track.unwrap_or(0),
                    str_of(play, "title").unwrap_or_default(),
                    str_of(play, "artist"),
                    str_of(play, "album"),
                    str_of(play, "albumArtist"),
                    str_of(play, "genre"),
                    id,
                    listed(&self.played_artists(play, &mut known)?),
                ],
            )?;
        }
        Ok(())
    }

    /// The artists of the other device's play, one by one, as it lists them. From a version that
    /// doesn't (up to 1.5.1), a Spotify song's as this side knows them, else what the joined text
    /// tells.
    fn played_artists(
        &self,
        play: &Value,
        known: &mut Option<HashSet<String>>,
    ) -> Result<Vec<String>> {
        let listed = names(play);
        if !listed.is_empty() {
            return Ok(listed);
        }
        let (Some(uri), Some(credit)) = (str_of(play, "uri"), str_of(play, "artist")) else {
            return Ok(Vec::new());
        };
        let stored: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT artists FROM stream_track WHERE uri = ?1 AND artist = ?2",
                [uri, credit],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(Some(list)) = stored {
            return Ok(split_list(list));
        }
        let known = match known {
            Some(known) => known,
            None => known.insert(names_for_splitting(&self.conn)?),
        };
        // Its album artist is the first of them (a library song's may be someone else).
        let first = str_of(play, "albumArtist").map(str::to_lowercase);
        Ok(spotify_artist_names(credit, |name| {
            let name = name.to_lowercase();
            known.contains(&name) || first.as_ref() == Some(&name)
        }))
    }

    /// The Spotify song of the other device's play, as a song to stream here. One not met yet
    /// has no length or picture: Spotify is asked for them when it's shown.
    fn played_stream(&self, play: &Value) -> Result<Option<i64>> {
        let Some(uri) = str_of(play, "uri").filter(|uri| uri.starts_with("spotify:track:")) else {
            return Ok(None);
        };
        let artists = names(play);
        if let Some(known) = self.stream_track_for_uri(uri)? {
            // Spotify's own list stays; what this side only has the joined text of gets one.
            self.conn.execute(
                "UPDATE stream_track SET artists = ?2 WHERE id = -?1 AND artists IS NULL AND artist = ?3",
                params![known, listed(&artists), str_of(play, "artist")],
            )?;
            return Ok(Some(known));
        }
        let Some(title) = str_of(play, "title").filter(|title| !title.is_empty()) else {
            return Ok(None);
        };
        let song = StreamInfo {
            uri: uri.to_owned(),
            title: title.to_owned(),
            artist: str_of(play, "artist").map(str::to_owned),
            artists,
            album: str_of(play, "album").map(str::to_owned),
            ..StreamInfo::default()
        };
        Ok(Some(store_stream(&self.conn, &song)?))
    }

    // Playlists --------------------------------------------------------------------------------

    /// Every local playlist gets its UUID before it goes into a file.
    fn give_sync_ids(&mut self) -> Result<()> {
        let ids: Vec<i64> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id FROM playlist WHERE source = 'local' AND sync_id IS NULL")?;
            stmt.query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        for id in ids {
            self.conn.execute(
                "UPDATE playlist SET sync_id = ?2 WHERE id = ?1",
                params![id, uuid()],
            )?;
        }
        Ok(())
    }

    /// A playlist as the other device has it, when newer than this side's: replaced whole,
    /// deleted, or new. Whether anything changed.
    fn merge_playlist(&mut self, playlist: &Value, folders: &[PathBuf]) -> Result<bool> {
        let Some(sync_id) = str_of(playlist, "id") else {
            return Ok(false);
        };
        let modified = playlist
            .get("modified")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let local: Option<(i64, i64)> = self
            .conn
            .query_row(
                "SELECT id, modified FROM playlist WHERE sync_id = ?1",
                [sync_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let deleted_at: Option<i64> = self
            .conn
            .query_row(
                "SELECT at FROM playlist_deleted WHERE sync_id = ?1",
                [sync_id],
                |row| row.get(0),
            )
            .optional()?;
        // Jewelcase keeps a playlist's times in seconds, the files in ms: compared in seconds, or
        // the rest of the second would count as newer at every sync.
        let seconds = modified / 1000;
        let newer = local.is_none_or(|(_, mine)| seconds > mine)
            && deleted_at.is_none_or(|at| modified > at);
        if !newer {
            return Ok(false);
        }
        if playlist
            .get("deleted")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            if let Some((id, _)) = local {
                self.delete_playlist(id)?;
            }
            self.conn.execute(
                "INSERT OR REPLACE INTO playlist_deleted (sync_id, at) VALUES (?1, ?2)",
                params![sync_id, modified],
            )?;
            return Ok(true);
        }
        // Back from another device: no longer deleted here (or its file says both).
        self.conn
            .execute("DELETE FROM playlist_deleted WHERE sync_id = ?1", [sync_id])?;
        let name = str_of(playlist, "name").unwrap_or_default();
        // The new time comes with the songs, below: cut short before them, the next sync has to
        // take the playlist again.
        let id = match local {
            Some((id, mine)) => {
                self.rename_playlist(id, name, mine)?;
                id
            }
            None => {
                let id = self.create_playlist(name, 0)?;
                self.conn.execute(
                    "UPDATE playlist SET sync_id = ?2, created = ?3 WHERE id = ?1",
                    params![
                        id,
                        sync_id,
                        playlist
                            .get("created")
                            .and_then(Value::as_i64)
                            .unwrap_or(modified)
                            / 1000
                    ],
                )?;
                id
            }
        };
        let known = names_for_splitting(&self.conn)?;
        let mut before = self.entries_before(id)?;
        let choices = self.latest_choices()?;
        // Linked with a Spotify playlist (published on either side): this playlist stands for it,
        // its copy of the Spotify playlist goes (unless its own changes wait to be sent), and the
        // next Spotify sync reads it in (no snapshot). A file without the link keeps this one's.
        let mut linked: Option<String> = self.conn.query_row(
            "SELECT spotify_id FROM playlist WHERE id = ?1",
            [id],
            |row| row.get(0),
        )?;
        if let Some(spotify_id) =
            str_of(playlist, "spotify").filter(|s| linked.as_deref() != Some(*s))
        {
            let mirror: Option<(i64, i64)> = self
                .conn
                .query_row(
                    "SELECT id, (SELECT COUNT(*) FROM spotify_outbox o WHERE o.playlist_id = playlist.id)
                     FROM playlist WHERE spotify_id = ?1 AND source = 'spotify'",
                    [spotify_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let free = match mirror {
                Some((_, waiting)) if waiting > 0 => false,
                Some((mirror, _)) => {
                    before.extend(self.entries_before(mirror)?);
                    self.delete_playlist(mirror)?;
                    true
                }
                None => true,
            };
            if free {
                self.conn.execute(
                    "UPDATE playlist SET spotify_id = ?2, snapshot_id = NULL WHERE id = ?1",
                    params![id, spotify_id],
                )?;
                linked = Some(spotify_id.to_owned());
            }
        }
        let songs = list(playlist, "songs");
        let mut found = Vec::with_capacity(songs.len());
        for song in songs {
            let track = match str_of(song, "path") {
                Some(_) => self.find_track(song, folders)?,
                None => None,
            };
            found.push(track);
        }
        // The other device doesn't write the places of songs Spotify has
        // removed: they're read from Spotify again.
        let gone = before.iter().any(|e| e.uri.as_deref() == Some(GONE));
        let mut before = EntriesBefore::new(before);
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM playlist_item WHERE playlist_id = ?1", [id])?;
        for (position, (song, track)) in songs.iter().zip(found).enumerate() {
            let mut artists = names(song);
            let artist = (!artists.is_empty()).then(|| artists.join(", "));
            // Jewelcase up to 1.5.1 wrote several artists as one joined name: one with a comma
            // counts only if it's known.
            if let [only] = artists.as_slice()
                && only.contains(", ")
                && !known.contains(&only.to_lowercase())
            {
                artists.clear();
            }
            let path = str_of(song, "path").map(|relative| absolute(relative, folders));
            let uri = str_of(song, "uri");
            // A library song this side has, a Spotify song, or a library song it hasn't got.
            // In a linked playlist a song keeps its Spotify URI also when it plays from a file.
            let keep_uri = uri.is_some() && (linked.is_some() || track.is_none());
            let old = before.take(uri, track, path.as_deref());
            // The user's choice for this entry, else the one for the song elsewhere.
            let choice = uri.and_then(|uri| {
                old.as_ref()
                    .filter(|old| old.uri.as_deref() == Some(uri))
                    .and_then(|old| old.choice.clone())
                    .or_else(|| choices.get(uri).filter(|_| keep_uri).cloned())
            });
            let (state, track) = match (&choice, track, uri) {
                (Some(choice), ..) => match choice.track {
                    Some(chosen) => ("user_matched", Some(chosen)),
                    None => ("user_pinned_spotify", None),
                },
                (None, Some(_), Some(_)) if keep_uri => ("matched", track),
                (None, Some(_), _) => ("local", track),
                (None, None, Some(_)) => ("spotify_only", None),
                (None, None, None) => ("unavailable", None),
            };
            tx.execute(
                "INSERT INTO playlist_item (playlist_id, position, local_track_id, spotify_uri, isrc,
                   title, artist, album, duration_ms, path, image_url, match_state, choice_at, added,
                   declined_track_id, artists)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                params![
                    id,
                    position as i64,
                    track,
                    uri.filter(|_| keep_uri || choice.is_some()),
                    str_of(song, "isrc"),
                    str_of(song, "title"),
                    artist,
                    str_of(song, "album"),
                    song.get("durationMs").and_then(Value::as_i64),
                    path,
                    str_of(song, "imageUrl"),
                    state,
                    choice.and_then(|c| c.at),
                    old.as_ref().and_then(|old| old.added),
                    old.as_ref().and_then(|old| old.declined),
                    listed(&artists),
                ],
            )?;
        }
        tx.execute(
            "UPDATE playlist SET modified = ?2,
               snapshot_id = CASE WHEN ?3 THEN NULL ELSE snapshot_id END WHERE id = ?1",
            params![id, seconds, gone],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// What only this side knows about a playlist's entries, to keep when the other device's
    /// version replaces them.
    fn entries_before(&self, id: i64) -> Result<Vec<EntryBefore>> {
        let mut stmt = self.conn.prepare(
            "SELECT spotify_uri, local_track_id, path, match_state, choice_at, added,
               declined_track_id
             FROM playlist_item WHERE playlist_id = ?1 ORDER BY position",
        )?;
        Ok(stmt
            .query_map([id], |row| {
                let track: Option<i64> = row.get(1)?;
                Ok(EntryBefore {
                    uri: row.get(0)?,
                    track,
                    path: row.get(2)?,
                    choice: Choice::read(&row.get::<_, String>(3)?, track, row.get(4)?),
                    added: row.get(5)?,
                    declined: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The latest choice for each Spotify song, of all playlists.
    fn latest_choices(&self) -> Result<HashMap<String, Choice>> {
        let mut stmt = self.conn.prepare(
            "SELECT spotify_uri, match_state, local_track_id, choice_at FROM playlist_item
             WHERE spotify_uri IS NOT NULL
               AND match_state IN ('user_matched', 'user_pinned_spotify')
             ORDER BY COALESCE(choice_at, 0)",
        )?;
        let mut choices = HashMap::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let choice = Choice::read(&row.get::<_, String>(1)?, row.get(2)?, row.get(3)?);
            if let Some(choice) = choice {
                choices.insert(row.get(0)?, choice);
            }
        }
        Ok(choices)
    }

    // Finding the other device's songs ---------------------------------------------------------

    /// This side's library song at a path relative to one of the library folders.
    fn track_at(&self, relative: &str, folders: &[PathBuf]) -> Result<Option<i64>> {
        for folder in folders {
            let path = folder.join(relative);
            let found: Option<i64> = self
                .conn
                .query_row(
                    "SELECT id FROM track WHERE path = ?1",
                    [path.to_string_lossy()],
                    |row| row.get(0),
                )
                .optional()?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    /// The other device's song in this library: by its path, else its ISRC (one song), else
    /// title, artist and length (one song).
    fn find_track(&self, song: &Value, folders: &[PathBuf]) -> Result<Option<i64>> {
        if let Some(path) = str_of(song, "path")
            && let Some(found) = self.track_at(path, folders)?
        {
            return Ok(Some(found));
        }
        if let Some(isrc) = str_of(song, "isrc") {
            let ids = self.ids(
                "SELECT id FROM track WHERE upper(isrc) = upper(?1)",
                params![isrc],
            )?;
            if let [only] = ids[..] {
                return Ok(Some(only));
            }
        }
        let artist = str_of(song, "artist").map(str::to_owned).or_else(|| {
            song.get("artists")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        let (Some(title), Some(artist)) = (str_of(song, "title"), artist) else {
            return Ok(None);
        };
        let length = song.get("durationMs").and_then(Value::as_i64);
        let ids = self.ids(
            "SELECT id FROM track WHERE ulower(title) = ulower(?1) AND ulower(artist) = ulower(?2)
               AND (?3 IS NULL OR abs(duration_ms - ?3) <= ?4)",
            params![title, artist, length, SAME_LENGTH_MS],
        )?;
        Ok(if let [only] = ids[..] {
            Some(only)
        } else {
            None
        })
    }

    fn ids(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare(sql)?;
        Ok(stmt
            .query_map(params, |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    // Writing ----------------------------------------------------------------------------------

    fn snapshot(
        &self,
        device: &Device,
        folders: &[PathBuf],
        aliases: Option<&str>,
        now_ms: i64,
    ) -> Result<Value> {
        let relative = |path: Option<String>| path.and_then(|p| relative_to(&p, folders));

        // Choices: the latest per Spotify song, then the forgotten ones.
        let mut choices: HashMap<String, Value> = HashMap::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT i.spotify_uri, i.match_state, i.choice_at, t.path, t.isrc, t.title, t.artist,
                   t.album, t.duration_ms
                 FROM playlist_item i LEFT JOIN track t ON t.id = i.local_track_id
                 WHERE i.spotify_uri IS NOT NULL
                   AND i.match_state IN ('user_matched', 'user_pinned_spotify')
                 ORDER BY COALESCE(i.choice_at, 0)",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<i64>>(8)?,
                ))
            })?;
            for row in rows {
                let (uri, state, at, path, isrc, title, artist, album, length) = row?;
                let value = if state == "user_pinned_spotify" {
                    json!({ "uri": uri, "choice": "spotify", "at": at.unwrap_or(0) })
                } else {
                    let Some(path) = relative(path) else { continue };
                    json!({ "uri": uri, "choice": "file", "at": at.unwrap_or(0), "file": {
                        "path": path, "isrc": isrc, "title": title, "artist": artist,
                        "album": album, "durationMs": length } })
                };
                choices.insert(uri, value);
            }
        }
        let forgotten: Vec<(String, i64)> = {
            let mut stmt = self.conn.prepare("SELECT uri, at FROM forgotten_choice")?;
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        for (uri, at) in forgotten {
            choices
                .entry(uri.clone())
                .or_insert(json!({ "uri": uri, "choice": null, "at": at }));
        }

        let isrcs: Vec<Value> = {
            let mut by_release: HashMap<String, Vec<Value>> = HashMap::new();
            let mut stmt = self
                .conn
                .prepare("SELECT release, disc, number, isrc FROM mb_isrc")?;
            for row in stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })? {
                let (release, disc, number, isrc) = row?;
                by_release
                    .entry(release)
                    .or_default()
                    .push(json!([disc, number, isrc]));
            }
            let mut stmt = self
                .conn
                .prepare("SELECT release, checked FROM mb_isrc_release")?;
            stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(|(release, checked)| {
                let list = by_release.remove(&release).unwrap_or_default();
                json!({ "release": release, "checked": checked, "isrcs": list })
            })
            .collect()
        };

        let lyrics: Vec<Value> = {
            let mut stmt = self.conn.prepare(
                "SELECT uri, checked, found, synced, plain, instrumental FROM online_lyrics",
            )?;
            stmt.query_map([], |row| {
                Ok(json!({
                    "uri": row.get::<_, String>(0)?, "checked": row.get::<_, i64>(1)?,
                    "found": row.get::<_, bool>(2)?, "synced": row.get::<_, Option<String>>(3)?,
                    "plain": row.get::<_, Option<String>>(4)?, "instrumental": row.get::<_, bool>(5)?
                }))
            })?
            .collect::<rusqlite::Result<_>>()?
        };

        // This side's own plays (not those read), with the song's path or Spotify URI.
        let plays: Vec<Value> = {
            let mut stmt = self.conn.prepare(
                "SELECT l.id, l.played, l.ms_played, l.title, l.artist, l.album, l.album_artist,
                   l.genre, t.path, s.uri,
                   CASE WHEN l.track_id > 0 OR s.artists IS NOT NULL THEN l.artists END
                 FROM play_log l
                 LEFT JOIN track t ON l.track_id > 0 AND t.id = l.track_id
                 LEFT JOIN stream_track s ON l.track_id < 0 AND s.id = -l.track_id
                 WHERE l.remote_id IS NULL ORDER BY l.id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, Option<String>>(10)?,
                ))
            })?;
            let mut plays = Vec::new();
            for row in rows {
                let (id, played, ms, title, artist, album, album_artist, genre, path, uri, artists) =
                    row?;
                let mut play = json!({
                    "id": format!("{}:{id}", device.id), "played": played, "msPlayed": ms,
                    "title": title, "artist": artist, "album": album, "albumArtist": album_artist,
                    "genre": genre, "uri": uri, "path": relative(path)
                });
                // Only where they're known one by one, not what was made of `artist` here: the
                // other device may know more names.
                if let Some(artists) = artists {
                    play["artists"] = json!(split_list(artists));
                }
                plays.push(play);
            }
            plays
        };

        // Local playlists (Spotify's aren't synced: both read them from Spotify) and deletions.
        let mut playlists: Vec<Value> = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT id, sync_id, name, created, modified, spotify_id FROM playlist
                 WHERE source = 'local' AND sync_id IS NOT NULL",
            )?;
            let rows: Vec<(i64, String, String, i64, i64, Option<String>)> = stmt
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?;
            for (id, sync_id, name, created, modified, spotify_id) in rows {
                let mut items = self.conn.prepare(
                    "SELECT i.spotify_uri, COALESCE(t.path, i.path), COALESCE(t.isrc, i.isrc),
                       COALESCE(t.title, i.title), COALESCE(t.artist, i.artist), COALESCE(t.album, i.album),
                       COALESCE(t.duration_ms, i.duration_ms), i.image_url,
                       -- A file's credit is looked for as its tag has it.
                       CASE WHEN t.id IS NULL THEN i.artists END
                     FROM playlist_item i LEFT JOIN track t ON t.id = i.local_track_id
                     WHERE i.playlist_id = ?1 AND i.spotify_uri IS NOT ?2 ORDER BY i.position",
                )?;
                let songs: Vec<Value> = items
                    .query_map(params![id, GONE], |row| {
                        let path: Option<String> = row.get(1)?;
                        let artist: Option<String> = row.get(4)?;
                        let artists: Option<String> = row.get(8)?;
                        Ok(json!({
                            "uri": row.get::<_, Option<String>>(0)?,
                            "path": path.and_then(|p| relative_to(&p, folders).or(Some(p))),
                            "isrc": row.get::<_, Option<String>>(2)?,
                            "title": row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                            "artists": artists
                                .map(split_list)
                                .or_else(|| artist.map(|a| vec![a]))
                                .unwrap_or_default(),
                            "album": row.get::<_, Option<String>>(5)?,
                            "durationMs": row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                            "imageUrl": row.get::<_, Option<String>>(7)?
                        }))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                let mut playlist = json!({
                    "id": sync_id, "name": name, "created": created * 1000, "modified": modified * 1000,
                    "deleted": false, "songs": songs
                });
                if let Some(spotify_id) = spotify_id {
                    playlist["spotify"] = Value::String(spotify_id);
                }
                playlists.push(playlist);
            }
            let mut stmt = self.conn.prepare(
                "SELECT sync_id, at FROM playlist_deleted d
                     WHERE NOT EXISTS (SELECT 1 FROM playlist p WHERE p.sync_id = d.sync_id)",
            )?;
            for row in stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })? {
                let (id, at) = row?;
                playlists.push(json!({ "id": id, "name": "", "created": at, "modified": at,
                    "deleted": true, "songs": [] }));
            }
        }

        let mut file = json!({
            "format": FORMAT, "version": VERSION, "device": device.id, "name": device.name,
            "written": now_ms, "choices": choices.into_values().collect::<Vec<_>>(),
            "isrcs": isrcs, "lyrics": lyrics, "plays": plays, "playlists": playlists
        });
        if let Some(aliases) = aliases.filter(|a| !a.trim().is_empty()) {
            file["aliases"] = Value::String(aliases.to_owned());
        }
        Ok(file)
    }
}

/// What the user chose for a Spotify song in a playlist.
#[derive(Debug, Clone)]
struct Choice {
    /// The library song; `None`: always from Spotify.
    track: Option<i64>,
    /// Unix ms; `None`: from before the sync.
    at: Option<i64>,
}

impl Choice {
    /// An entry's choice, if there is one (and its file).
    fn read(state: &str, track: Option<i64>, at: Option<i64>) -> Option<Self> {
        match (state, track) {
            ("user_matched", Some(_)) => Some(Self { track, at }),
            ("user_pinned_spotify", _) => Some(Self { track: None, at }),
            _ => None,
        }
    }
}

/// A playlist's entry before the other device's version replaced it.
#[derive(Debug)]
struct EntryBefore {
    uri: Option<String>,
    track: Option<i64>,
    path: Option<String>,
    choice: Option<Choice>,
    added: Option<i64>,
    declined: Option<i64>,
}

/// The entries before, each found once: by its Spotify URI, else its library song, else its path.
struct EntriesBefore {
    /// `None`: taken.
    entries: Vec<Option<EntryBefore>>,
    by_uri: HashMap<String, Vec<usize>>,
    by_track: HashMap<i64, Vec<usize>>,
    by_path: HashMap<String, Vec<usize>>,
}

impl EntriesBefore {
    fn new(entries: Vec<EntryBefore>) -> Self {
        let mut by_uri: HashMap<_, Vec<_>> = HashMap::new();
        let mut by_track: HashMap<_, Vec<_>> = HashMap::new();
        let mut by_path: HashMap<_, Vec<_>> = HashMap::new();
        for (i, entry) in entries.iter().enumerate() {
            if let Some(uri) = &entry.uri {
                by_uri.entry(uri.clone()).or_default().push(i);
            }
            if let Some(track) = entry.track {
                by_track.entry(track).or_default().push(i);
            }
            if let Some(path) = &entry.path {
                by_path.entry(path.clone()).or_default().push(i);
            }
        }
        Self {
            entries: entries.into_iter().map(Some).collect(),
            by_uri,
            by_track,
            by_path,
        }
    }

    fn take(
        &mut self,
        uri: Option<&str>,
        track: Option<i64>,
        path: Option<&str>,
    ) -> Option<EntryBefore> {
        let found = [
            uri.and_then(|uri| self.by_uri.get(uri)),
            track.and_then(|track| self.by_track.get(&track)),
            path.and_then(|path| self.by_path.get(path)),
        ]
        .into_iter()
        .flatten()
        .flatten()
        .copied()
        .find(|i| self.entries[*i].is_some())?;
        self.entries[found].take()
    }
}

/// A sync file, or None when it isn't one or is of a newer version.
fn read(text: &str) -> Option<Value> {
    let file: Value = serde_json::from_str(text).ok()?;
    (str_of(&file, "format") == Some(FORMAT)
        && file
            .get("version")
            .and_then(Value::as_i64)
            .is_some_and(|v| v <= VERSION)
        && str_of(&file, "device").is_some())
    .then_some(file)
}

fn str_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// The `artists` of a song or play, empty if it has none.
fn names(value: &Value) -> Vec<String> {
    (list(value, "artists").iter())
        .filter_map(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// A path below one of the library folders, with `/`.
fn relative_to(path: &str, folders: &[PathBuf]) -> Option<String> {
    folders.iter().find_map(|folder| {
        Path::new(path)
            .strip_prefix(folder)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
    })
}

/// A relative path under the first library folder (kept as given without one).
fn absolute(relative: &str, folders: &[PathBuf]) -> String {
    match folders.first() {
        Some(folder) => folder.join(relative).to_string_lossy().into_owned(),
        None => relative.to_owned(),
    }
}

/// A random UUID (version 4) for a playlist.
fn uuid() -> String {
    let bytes: [u8; 16] = rand::random();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-4{}-{:x}{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        (bytes[8] & 0x3) | 0x8,
        &hex[17..20],
        &hex[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::{file, rebuild};

    const ME: Device = Device {
        id: "desk",
        name: "Jewelcase",
    };

    fn db_with_songs() -> Database {
        let mut db = Database::open_in_memory().unwrap();
        db.upsert_tracks(
            &[
                file("/m/Adele/25/01.flac", "25", "Hello", 1),
                file("/m/Adele/25/02.flac", "25", "Send My Love", 2),
            ],
            1,
        )
        .unwrap();
        rebuild(&mut db);
        db
    }

    fn id_of(db: &Database, path: &str) -> i64 {
        db.conn
            .query_row("SELECT id FROM track WHERE path = ?1", [path], |row| {
                row.get(0)
            })
            .unwrap()
    }

    fn phone(body: Value) -> (String, String) {
        let mut file = json!({ "format": FORMAT, "version": 1, "device": "phone", "name": "Jewelcase Mobile",
            "written": 5_000 });
        for (key, value) in body.as_object().unwrap() {
            file[key] = value.clone();
        }
        (file_name("phone"), file.to_string())
    }

    fn sync(db: &mut Database, files: &[(String, String)]) -> (Value, SyncResult) {
        sync_but(db, files, &[])
    }

    fn sync_but(
        db: &mut Database,
        files: &[(String, String)],
        off: &[String],
    ) -> (Value, SyncResult) {
        let (text, result) = db
            .sync(
                &ME,
                files,
                |id| !off.iter().any(|o| o == id),
                &[PathBuf::from("/m")],
                Some("TXT = TOMORROW X TOGETHER"),
                9_000,
            )
            .unwrap();
        (serde_json::from_str(&text).unwrap(), result)
    }

    #[test]
    fn a_playlist_published_on_the_phone_takes_the_place_of_its_spotify_copy() {
        let mut db = db_with_songs();
        // The Spotify playlist as this side read it: a copy of its own.
        db.conn
            .execute(
                "INSERT INTO playlist (name, created, modified, source, spotify_id, snapshot_id)
                 VALUES ('Mixed', 1, 1, 'spotify', 'sp', 's1')",
                [],
            )
            .unwrap();
        let files = [phone(
            json!({ "playlists": [{ "id": "p1", "name": "Mixed", "created": 1000,
            "modified": 40000, "deleted": false, "spotify": "sp", "songs": [
                { "uri": "spotify:track:hello", "path": "Adele/25/01.flac", "title": "Hello",
                  "artists": ["Adele"], "durationMs": 295000 },
                { "path": "Nowhere/x.flac", "title": "Only on the Phone", "artists": ["Someone"],
                  "durationMs": 1000 }
            ] }] }),
        )];
        let (mine, _) = sync(&mut db, &files);
        // One playlist for "sp": the phone's, linked, to be read from Spotify again.
        let rows: Vec<(String, Option<String>, Option<String>)> = db
            .conn
            .prepare("SELECT source, sync_id, snapshot_id FROM playlist WHERE spotify_id = 'sp'")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(rows, [("local".to_owned(), Some("p1".to_owned()), None)]);
        // The song keeps its URI though it plays from the file.
        let (uri, state): (Option<String>, String) = db
            .conn
            .query_row(
                "SELECT spotify_uri, match_state FROM playlist_item WHERE title = 'Hello'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            (uri.as_deref(), state.as_str()),
            (Some("spotify:track:hello"), "matched")
        );
        // Written back with its link.
        let written = mine["playlists"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "p1")
            .unwrap();
        assert_eq!(written["spotify"], "sp");
    }

    #[test]
    fn a_playlist_back_from_another_device_is_written_alive_only() {
        let mut db = db_with_songs();
        db.conn
            .execute(
                "INSERT INTO playlist_deleted (sync_id, at) VALUES ('p1', 30000)",
                [],
            )
            .unwrap();
        let files = [phone(json!({ "playlists": [{ "id": "p1", "name": "Back",
            "created": 1000, "modified": 40000, "deleted": false, "songs": [] }] }))];
        let (mine, _) = sync(&mut db, &files);
        let listed: Vec<(&str, bool)> = mine["playlists"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["id"] == "p1")
            .map(|p| (p["id"].as_str().unwrap(), p["deleted"].as_bool().unwrap()))
            .collect();
        assert_eq!(listed, [("p1", false)]);
        let markers: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM playlist_deleted", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(markers, 0);
    }

    #[test]
    fn a_device_turned_off_is_listed_but_not_read() {
        let mut db = db_with_songs();
        let play = |id: &str| {
            json!({ "id": id, "played": 200, "msPlayed": 60_000, "title": "Send My Love",
            "artist": "Adele", "path": "Adele/25/02.flac" })
        };
        let mut dev = json!({ "format": FORMAT, "version": 1, "device": "dev",
            "name": "Jewelcase Mobile Dev", "written": 6_000, "plays": [play("dev:1")] });
        let files = [
            phone(json!({ "plays": [play("phone:1")] })),
            (file_name("dev"), dev.take().to_string()),
        ];
        let (_, result) = sync_but(&mut db, &files, &["dev".to_owned()]);
        assert_eq!(
            result.devices,
            [
                SyncDevice {
                    id: "dev".into(),
                    name: "Jewelcase Mobile Dev".into(),
                    written: 6_000,
                    synced: false
                },
                SyncDevice {
                    id: "phone".into(),
                    name: "Jewelcase Mobile".into(),
                    written: 5_000,
                    synced: true
                },
            ]
        );
        assert_eq!(result.synced(), ["Jewelcase Mobile"]);
        let remote: Vec<String> = db
            .conn
            .prepare("SELECT remote_id FROM play_log WHERE remote_id IS NOT NULL")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(remote, ["phone:1"]);
    }

    /// A play from a version that doesn't list the artists: Spotify's list
    /// if this side has it, else split, its first artist kept whole.
    #[test]
    fn plays_without_a_list_get_one() {
        let mut db = db_with_songs();
        db.stream_track_id(&StreamInfo {
            uri: "spotify:track:known".into(),
            title: "Known".into(),
            artist: Some("Kali Uchis, Tyler, The Creator".into()),
            artists: vec!["Kali Uchis".into(), "Tyler, The Creator".into()],
            ..StreamInfo::default()
        })
        .unwrap();
        let play = |id: &str, uri: &str, artist: &str, first: &str| {
            json!({ "id": id, "played": 200, "msPlayed": 60_000, "title": id, "artist": artist,
                "albumArtist": first, "uri": uri })
        };
        let files = [phone(json!({ "plays": [
            play("phone:1", "spotify:track:known", "Kali Uchis, Tyler, The Creator", "Kali Uchis"),
            play("phone:2", "spotify:track:new", "Tyler, The Creator, RM", "Tyler, The Creator"),
        ] }))];
        sync(&mut db, &files);
        let log = db.play_log(0, 1000).unwrap();
        assert_eq!(log[0].artists, ["Kali Uchis", "Tyler, The Creator"]);
        assert_eq!(log[1].artists, ["Tyler, The Creator", "RM"]);
    }

    /// A song known here with only the joined text takes the phone's list; a guess made here
    /// doesn't go into the file.
    #[test]
    fn a_guess_neither_replaces_a_list_nor_goes_out() {
        let mut db = db_with_songs();
        let artists = ["Kali Uchis", "Tyler, The Creator"];
        let song = |db: &mut Database, uri: &str| {
            db.stream_track_id(&StreamInfo {
                uri: uri.into(),
                title: "T".into(),
                artist: Some(artists.join(", ")),
                ..StreamInfo::default()
            })
            .unwrap()
        };
        let guessed = song(&mut db, "spotify:track:guessed");
        db.log_play(guessed, 100, 60_000).unwrap();
        let (mine, _) = sync(&mut db, &[]);
        assert_eq!(mine["plays"][0].get("artists"), None);

        let known = song(&mut db, "spotify:track:known");
        let files = [phone(json!({ "plays": [
            { "id": "phone:1", "played": 200, "msPlayed": 60_000, "title": "T",
              "artist": artists.join(", "), "artists": artists, "uri": "spotify:track:known" },
        ] }))];
        sync(&mut db, &files);
        db.log_play(known, 300, 60_000).unwrap();
        let log = db.play_log(150, 1000).unwrap();
        assert_eq!(log[0].artists, artists);
        assert_eq!(log[1].artists, artists);
    }

    /// One name with a comma may be several joined by 1.5.1, unless it's known.
    #[test]
    fn a_known_name_with_a_comma_in_a_playlist_stays_whole() {
        let mut db = db_with_songs();
        let tyler = "Tyler, The Creator";
        let files = [phone(json!({
            "plays": [{ "id": "phone:1", "played": 200, "msPlayed": 60_000, "title": "A",
                "artist": tyler, "artists": [tyler], "uri": "spotify:track:a" }],
            "playlists": [{ "id": "p1", "name": "P", "created": 1000, "modified": 40000,
                "deleted": false, "songs": [
                    { "uri": "spotify:track:b", "title": "B", "artists": [tyler] },
                    { "uri": "spotify:track:c", "title": "C", "artists": ["RM, eAeon"] }] }]
        }))];
        sync(&mut db, &files);
        let listed = db
            .ids(
                "SELECT position FROM playlist_item WHERE artists IS NOT NULL",
                [],
            )
            .unwrap();
        assert_eq!(listed, [0]);
    }

    /// Both ways, in plays and playlists; no Spotify artist is known.
    #[test]
    fn artists_are_synced_one_by_one() {
        let mut db = db_with_songs();
        let artists = ["Kali Uchis", "Tyler, The Creator"];
        let credit = artists.join(", ");
        let files = [phone(json!({
            "plays": [{ "id": "phone:1", "played": 200, "msPlayed": 60_000, "title": "T",
                "artist": credit, "artists": artists, "uri": "spotify:track:t" }],
            "playlists": [{ "id": "p1", "name": "P", "created": 1000, "modified": 40000,
                "deleted": false, "songs": [
                    { "uri": "spotify:track:t", "title": "T", "artists": artists },
                    // As Jewelcase up to 1.5.1 wrote them.
                    { "uri": "spotify:track:o", "title": "O", "artists": [credit] }] }]
        }))];
        sync(&mut db, &files);
        let log = db.play_log(0, 1000).unwrap();
        assert_eq!(log[0].artists, artists);

        // The song came with its artists: this side's own play has them.
        db.log_play(log[0].track_id, 300, 60_000).unwrap();
        let hello = id_of(&db, "/m/Adele/25/01.flac");
        db.log_play(hello, 400, 60_000).unwrap();
        let (mine, _) = sync(&mut db, &files);
        assert_eq!(mine["plays"][0]["artists"], json!(artists));
        // One ARTIST value: no list to write.
        assert_eq!(mine["plays"][1].get("artists"), None);
        let songs = &mine["playlists"][0]["songs"];
        assert_eq!(songs[0]["artists"], json!(artists));
        assert_eq!(songs[1]["artists"], json!([credit]));
        assert_eq!(
            db.ids(
                "SELECT id FROM playlist_item WHERE title = 'O' AND artists IS NULL",
                []
            )
            .unwrap()
            .len(),
            1
        );
    }

    #[test]
    fn plays_come_in_once_and_go_out_as_this_sides_own() {
        let mut db = db_with_songs();
        let hello = id_of(&db, "/m/Adele/25/01.flac");
        db.log_play(hello, 100, 120_000).unwrap();
        db.conn
            .execute("INSERT INTO skipped_play VALUES ('phone:9')", [])
            .unwrap();
        let play = |id: &str| {
            json!({ "id": id, "played": 200, "msPlayed": 60_000, "title": "Send My Love",
            "artist": "Adele", "path": "Adele/25/02.flac" })
        };
        let files = [phone(
            json!({ "plays": [play("phone:1"), play("phone:9"), play("desk:1")] }),
        )];
        let (mine, result) = sync(&mut db, &files);
        sync(&mut db, &files);
        assert_eq!(result.synced(), ["Jewelcase Mobile"]);
        let remote: Vec<(String, i64)> = db
            .conn
            .prepare("SELECT remote_id, track_id FROM play_log WHERE remote_id IS NOT NULL")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            remote,
            [("phone:1".to_owned(), id_of(&db, "/m/Adele/25/02.flac"))]
        );
        let plays = mine["plays"].as_array().unwrap();
        assert_eq!(plays.len(), 1);
        assert_eq!(plays[0]["path"], "Adele/25/01.flac");
        assert_eq!(mine["aliases"], "TXT = TOMORROW X TOGETHER");
        // Deleting the statistics keeps the phone's plays from coming back.
        db.delete_play_log().unwrap();
        sync(&mut db, &files);
        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM play_log", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    /// The phone's plays of Spotify songs came without their song: no cover in the statistics,
    /// and nothing to play. Those read before are linked at the next sync.
    #[test]
    fn the_other_devices_spotify_plays_know_their_song() {
        let mut db = db_with_songs();
        db.conn
            .execute(
                "INSERT INTO play_log (played, ms_played, track_id, title, artist, remote_id)
                 VALUES (100, 60000, 0, 'Jóga', 'Björk', 'phone:1')",
                [],
            )
            .unwrap();
        let play = |id: &str, title: &str, artist: &str, uri: &str| {
            json!({ "id": id, "played": 200, "msPlayed": 60_000, "title": title,
                "artist": artist, "uri": uri })
        };
        let files = [phone(json!({ "plays": [
            play("phone:1", "Jóga", "Björk", "spotify:track:joga"),
            play("phone:2", "Jóga", "Björk", "spotify:track:joga"),
            json!({ "id": "phone:3", "played": 300, "title": "hello", "artist": "adele" }),
        ] }))];
        sync(&mut db, &files);
        sync(&mut db, &files);
        let joga = db
            .stream_track_for_uri("spotify:track:joga")
            .unwrap()
            .unwrap();
        let hello = id_of(&db, "/m/Adele/25/01.flac");
        let linked: Vec<i64> = db
            .conn
            .prepare("SELECT track_id FROM play_log ORDER BY remote_id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(linked, [joga, joga, hello]);
    }

    #[test]
    fn playlists_by_uuid_the_latest_wins_and_deletions_hold() {
        let mut db = db_with_songs();
        let mine = db.create_playlist("Mine", 1).unwrap();
        db.add_to_playlist(mine, &[id_of(&db, "/m/Adele/25/01.flac")], None, 1)
            .unwrap();
        let song = |path: Option<&str>, uri: Option<&str>, title: &str| {
            json!({ "path": path, "uri": uri,
            "title": title, "artists": ["Adele"], "durationMs": 180_000 })
        };
        let files = [phone(json!({ "playlists": [
            { "id": "p1", "name": "From the Phone", "created": 2_000, "modified": 3_000, "deleted": false,
              "songs": [song(Some("Adele/25/02.flac"), None, "Send My Love"),
                        song(None, Some("spotify:track:s"), "Streamed"),
                        song(Some("Not/Here.flac"), None, "Not Here")] }
        ] }))];
        let (file, _) = sync(&mut db, &files);
        let p1: i64 = db
            .conn
            .query_row("SELECT id FROM playlist WHERE sync_id = 'p1'", [], |row| {
                row.get(0)
            })
            .unwrap();
        let items = db.playlist_items(p1).unwrap();
        assert_eq!(
            items
                .iter()
                .map(|i| i.match_state.as_str())
                .collect::<Vec<_>>(),
            ["local", "spotify_only", "unavailable"]
        );
        assert_eq!(
            items[0].track.as_ref().map(|t| t.record.id),
            Some(id_of(&db, "/m/Adele/25/02.flac"))
        );
        // This side's own playlist went out with its UUID and the song's path.
        let out: Vec<&Value> = file["playlists"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["name"] == "Mine")
            .collect();
        assert_eq!(out[0]["songs"][0]["path"], "Adele/25/01.flac");
        assert!(out[0]["id"].as_str().is_some_and(|id| id.len() == 36));

        // Deleted on the phone later: gone here, and the deletion goes out again.
        let files = [phone(json!({ "playlists": [
            { "id": "p1", "name": "", "created": 4_000, "modified": 4_000, "deleted": true, "songs": [] }
        ] }))];
        let (file, _) = sync(&mut db, &files);
        assert!(
            db.conn
                .query_row("SELECT id FROM playlist WHERE sync_id = 'p1'", [], |row| {
                    row.get::<_, i64>(0)
                })
                .optional()
                .unwrap()
                .is_none()
        );
        assert!(
            file["playlists"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["id"] == "p1" && p["deleted"] == true)
        );
        // An older change of it doesn't bring it back.
        let files = [phone(json!({ "playlists": [
            { "id": "p1", "name": "Back?", "created": 1, "modified": 3_500, "deleted": false, "songs": [] }
        ] }))];
        sync(&mut db, &files);
        assert!(
            db.conn
                .query_row("SELECT id FROM playlist WHERE sync_id = 'p1'", [], |row| {
                    row.get::<_, i64>(0)
                })
                .optional()
                .unwrap()
                .is_none()
        );
    }

    /// A playlist of the phone with one song to stream, changed at `modified` (ms).
    fn phones_list(modified: i64) -> [(String, String); 1] {
        [phone(json!({ "playlists": [
            { "id": "p1", "name": "From the Phone", "created": 2_000, "modified": modified,
              "deleted": false, "songs": [{ "uri": "spotify:track:s", "title": "Streamed",
                "artists": ["Adele"], "durationMs": 180_000 }] }
        ] }))]
    }

    fn item_ids(db: &Database) -> Vec<i64> {
        db.ids("SELECT id FROM playlist_item ORDER BY position", [])
            .unwrap()
    }

    #[test]
    fn a_playlist_taken_from_the_phone_isnt_taken_again() {
        let mut db = db_with_songs();
        sync(&mut db, &phones_list(40_123));
        let items = item_ids(&db);
        assert_eq!(items.len(), 1);
        sync(&mut db, &phones_list(40_123));
        assert_eq!(item_ids(&db), items);
        // Changed there: taken.
        sync(&mut db, &phones_list(41_000));
        assert_ne!(item_ids(&db), items);
    }

    /// URI, state, the choice's time, date added.
    type Entry = (Option<String>, String, Option<i64>, Option<i64>);

    /// The entries of a synced playlist.
    fn entries(db: &Database, sync_id: &str) -> Vec<Entry> {
        db.conn
            .prepare(
                "SELECT i.spotify_uri, i.match_state, i.choice_at, i.added
                 FROM playlist_item i JOIN playlist p ON p.id = i.playlist_id
                 WHERE p.sync_id = ?1 ORDER BY i.position",
            )
            .unwrap()
            .query_map([sync_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn a_change_on_the_phone_keeps_choices_and_dates_of_this_side() {
        let mut db = db_with_songs();
        let songs = |more: &[Value]| {
            let mut songs = vec![
                json!({ "uri": "spotify:track:a", "title": "A", "artists": ["Adele"] }),
                json!({ "path": "Adele/25/02.flac", "title": "Send My Love" }),
                json!({ "uri": "spotify:track:c", "path": "Adele/25/01.flac", "title": "Hello" }),
            ];
            songs.extend_from_slice(more);
            songs
        };
        let list = |modified: i64, songs: Vec<Value>| {
            [phone(json!({ "playlists": [{ "id": "p1", "name": "Mixed",
                "created": 1_000, "modified": modified, "deleted": false, "spotify": "sp",
                "songs": songs }] }))]
        };
        sync(&mut db, &list(40_000, songs(&[])));
        db.conn
            .execute_batch("UPDATE playlist_item SET added = 10 + position")
            .unwrap();
        let hello = item_ids(&db)[2];
        db.pin_spotify(hello).unwrap();
        let at = entries(&db, "p1")[2].2;
        assert!(at.is_some());

        let new = json!({ "uri": "spotify:track:c", "title": "Hello", "artists": ["Adele"] });
        sync(&mut db, &list(50_000, songs(&[new])));
        let after = entries(&db, "p1");
        let uri = |uri: &str| Some(format!("spotify:track:{uri}"));
        let pinned = "user_pinned_spotify".to_owned();
        assert_eq!(
            after[..3],
            [
                (uri("a"), "spotify_only".into(), None, Some(10)),
                (None, "local".into(), None, Some(11)),
                (uri("c"), pinned.clone(), at, Some(12)),
            ]
        );
        // The song once more, new: the choice counts for it too.
        assert_eq!((&after[3].1, after[3].2), (&pinned, at));
        assert_ne!(after[3].3, Some(12));
    }

    #[test]
    fn a_playlist_takes_over_the_choices_of_its_spotify_copy() {
        let mut db = db_with_songs();
        db.conn
            .execute_batch(
                "INSERT INTO playlist (id, name, created, modified, source, spotify_id)
                 VALUES (7, 'Mixed', 1, 1, 'spotify', 'sp');
                 INSERT INTO playlist_item (playlist_id, position, spotify_uri, title, match_state,
                   choice_at, added)
                 VALUES (7, 0, 'spotify:track:a', 'A', 'user_pinned_spotify', 90, 10);",
            )
            .unwrap();
        let files = [phone(json!({ "playlists": [{ "id": "p1", "name": "Mixed",
            "created": 1_000, "modified": 40_000, "deleted": false, "spotify": "sp",
            "songs": [{ "uri": "spotify:track:a", "title": "A" }] }] }))];
        sync(&mut db, &files);
        assert_eq!(
            entries(&db, "p1"),
            [(
                Some("spotify:track:a".into()),
                "user_pinned_spotify".into(),
                Some(90),
                Some(10)
            )]
        );
    }

    /// The place of a song Spotify has removed isn't a song for the other
    /// device; its version comes without it, so Spotify is asked again.
    #[test]
    fn places_of_removed_songs_stay_here() {
        let mut db = db_with_songs();
        db.conn
            .execute_batch(&format!(
                "INSERT INTO playlist (id, name, created, modified, source, spotify_id, snapshot_id,
                   sync_id)
                 VALUES (7, 'Mixed', 1, 1, 'local', 'sp', 'snap', 'p1');
                 INSERT INTO playlist_item (playlist_id, position, spotify_uri, title, match_state)
                 VALUES (7, 0, '{GONE}', NULL, 'unavailable'),
                        (7, 1, 'spotify:track:a', 'A', 'spotify_only');"
            ))
            .unwrap();
        let (written, _) = sync(&mut db, &[]);
        let songs = written["playlists"][0]["songs"].as_array().unwrap();
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0]["uri"], "spotify:track:a");

        let files = [phone(json!({ "playlists": [{ "id": "p1", "name": "Mixed",
            "created": 1_000, "modified": 40_000, "deleted": false, "spotify": "sp",
            "songs": [{ "uri": "spotify:track:a", "title": "A" }] }] }))];
        sync(&mut db, &files);
        assert_eq!(entries(&db, "p1").len(), 1);
        let snapshot: Option<String> = db
            .conn
            .query_row("SELECT snapshot_id FROM playlist", [], |row| row.get(0))
            .unwrap();
        assert_eq!(snapshot, None);
    }

    #[test]
    fn a_choice_comes_with_the_playlist_it_is_for() {
        let mut db = db_with_songs();
        let files = [phone(json!({
            "choices": [{ "uri": "spotify:track:s", "choice": "spotify", "at": 100 }],
            "playlists": [{ "id": "p1", "name": "New", "created": 1_000, "modified": 40_000,
                "deleted": false, "songs": [{ "uri": "spotify:track:s", "title": "S" }] }]
        }))];
        sync(&mut db, &files);
        let entry = &entries(&db, "p1")[0];
        assert_eq!(
            (entry.1.as_str(), entry.2),
            ("user_pinned_spotify", Some(100))
        );
    }

    #[test]
    fn a_playlist_whose_songs_werent_stored_is_taken_at_the_next_sync() {
        let mut db = db_with_songs();
        db.conn
            .execute_batch(
                "CREATE TEMP TRIGGER fails BEFORE INSERT ON playlist_item
                 BEGIN SELECT RAISE(ABORT, 'cut short'); END",
            )
            .unwrap();
        let cut_short = db.sync(&ME, &phones_list(40_123), |_| true, &[], None, 9_000);
        assert!(cut_short.is_err());
        db.conn.execute_batch("DROP TRIGGER fails").unwrap();
        sync(&mut db, &phones_list(40_123));
        assert_eq!(item_ids(&db).len(), 1);
    }

    #[test]
    fn choices_isrcs_and_lyrics_the_latest_wins() {
        let mut db = db_with_songs();
        let list = db.create_playlist("Spotify", 1).unwrap();
        db.conn
            .execute(
                "INSERT INTO playlist_item (playlist_id, position, spotify_uri, title, match_state, choice_at)
                 VALUES (?1, 0, 'spotify:track:a', 'A', 'spotify_only', NULL),
                        (?1, 1, 'spotify:track:b', 'B', 'user_pinned_spotify', 9000)",
                [list],
            )
            .unwrap();
        db.conn
            .execute("INSERT INTO mb_isrc_release VALUES ('r1', 10)", [])
            .unwrap();
        let files = [phone(json!({
            "choices": [
                { "uri": "spotify:track:a", "choice": "file", "at": 100,
                  "file": { "path": "Adele/25/01.flac", "title": "Hello", "durationMs": 180_000 } },
                // Older than this side's choice: stays.
                { "uri": "spotify:track:b", "choice": null, "at": 50 }
            ],
            "isrcs": [{ "release": "r1", "checked": 20, "isrcs": [[1, 1, "gbaye9701274"]] }],
            "lyrics": [{ "uri": "spotify:track:a", "checked": 30, "found": true, "synced": "[00:01.00]Hi",
                         "instrumental": false }]
        }))];
        let (file, _) = sync(&mut db, &files);
        let items = db.playlist_items(list).unwrap();
        assert_eq!(items[0].match_state, "user_matched");
        assert_eq!(
            items[0].track.as_ref().map(|t| t.record.id),
            Some(id_of(&db, "/m/Adele/25/01.flac"))
        );
        assert_eq!(items[1].match_state, "user_pinned_spotify");
        let isrc: String = db
            .conn
            .query_row("SELECT isrc FROM mb_isrc WHERE release = 'r1'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(isrc, "GBAYE9701274");
        let synced: String = db
            .conn
            .query_row("SELECT synced FROM online_lyrics", [], |row| row.get(0))
            .unwrap();
        assert_eq!(synced, "[00:01.00]Hi");
        // And they go out again: the file choice with its path.
        let a = file["choices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["uri"] == "spotify:track:a")
            .unwrap();
        assert_eq!(a["file"]["path"], "Adele/25/01.flac");
    }

    #[test]
    fn files_that_arent_sync_files_or_newer_are_skipped() {
        let mut db = Database::open_in_memory().unwrap();
        let files = [
            ("jewelcase-sync-x.json".to_owned(), "{ nope".to_owned()),
            (
                "jewelcase-sync-y.json".to_owned(),
                json!({ "format": FORMAT, "version": 9, "device": "y" }).to_string(),
            ),
        ];
        let (_, result) = sync(&mut db, &files);
        assert_eq!(
            result.skipped,
            ["jewelcase-sync-x.json", "jewelcase-sync-y.json"]
        );
    }

    /// A file Jewelcase Mobile wrote (on its test emulator, with its generated test media), as it is.
    const FROM_THE_PHONE: &str = r#"{"format":"jewelcase-sync","version":1,"device":"1886a561-a974-4e55-b35c-fcb7665daf2a","name":"Jewelcase Mobile","written":1795434236141,"choices":[],"isrcs":[],"lyrics":[],"plays":[],"playlists":[{"id":"desk-list-1","name":"From the Desktop","created":1795300000000,"modified":1795300000000,"deleted":false,"songs":[{"path":"Northern Lights\/Dawn Chorus\/03 Lantern.flac","title":"Lantern","artists":["Northern Lights"],"album":"Dawn Chorus","durationMs":34000},{"path":"Somewhere\/Else.flac","title":"Not on the Phone","artists":["Someone"],"durationMs":200000}]}]}"#;

    #[test]
    fn reads_a_file_jewelcase_mobile_wrote() {
        let mut db = db_with_songs();
        let files = [(
            "jewelcase-sync-phone.json".to_owned(),
            FROM_THE_PHONE.to_owned(),
        )];
        let (file, result) = sync(&mut db, &files);
        assert_eq!(result.synced(), ["Jewelcase Mobile"]);
        let id: i64 = db
            .conn
            .query_row(
                "SELECT id FROM playlist WHERE sync_id = 'desk-list-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(db.playlist(id).unwrap().unwrap().name, "From the Desktop");
        assert_eq!(db.playlist_items(id).unwrap().len(), 2);
        // What this side writes, for Jewelcase Mobile's own test of reading it.
        if std::env::var_os("JEWELCASE_PRINT_SYNC_FILE").is_some() {
            println!("{file}");
        }
    }

    #[test]
    fn a_choice_finds_its_song_beyond_ascii() {
        let mut db = Database::open_in_memory().unwrap();
        let mut song = file("/m/a/01.flac", "Debut", "JÓGA", 1);
        song.tags.artist = Some("BJÖRK".into());
        db.upsert_tracks(&[song], 1).unwrap();
        rebuild(&mut db);
        let found = db
            .find_track(
                &json!({ "path": "elsewhere.flac", "title": "Jóga", "artist": "Björk",
                         "durationMs": 180_000 }),
                &[PathBuf::from("/m")],
            )
            .unwrap();
        assert!(found.is_some());
    }
}
