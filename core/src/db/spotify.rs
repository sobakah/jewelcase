//! Spotify playlists in the database (CONCEPT.md §9.5, §9.6): mirrors,
//! matching their entries to the library, and the outbox of changes.

use std::collections::{HashMap, HashSet};

use rusqlite::{OptionalExtension, params};

use super::{Database, Result, Track, renumber};
use crate::library::TrackRecord;
use crate::library::tags::TrackTags;
use crate::matching::{Confidence, LocalTrack, MatchIndex, RemoteTrack};

/// The `spotify_id` of the mirror of the account's Liked Songs (Spotify's
/// IDs have 22 characters: no playlist has this one). Read-only here, as
/// on Jewelcase Mobile.
pub const LIKED_SONGS: &str = "liked";

/// Stands in for the URI of an entry Spotify gives without one (a song it
/// has removed). Spotify counts such an entry, so it's kept, for the places
/// after it to be Spotify's. It is never sent, and only linked playlists
/// have it.
pub const GONE: &str = "jewelcase:gone";

/// A Spotify playlist as listed by Spotify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyPlaylistInfo {
    pub spotify_id: String,
    pub name: String,
    pub owner: Option<String>,
    pub editable: bool,
    pub readable: bool,
    pub image_url: Option<String>,
}

/// A playlist linked to Spotify, for syncing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedPlaylist {
    pub id: i64,
    pub spotify_id: String,
    pub snapshot_id: Option<String>,
    /// 'spotify' (a mirror) or 'local' (published from here).
    pub source: String,
    pub editable: bool,
    pub readable: bool,
    pub image_url: Option<String>,
    pub cover_key: Option<String>,
    /// Changes in the outbox.
    pub pending_changes: u32,
}

/// One position of a Spotify playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    pub uri: Option<String>,
    /// The album image, for streaming (§9.4).
    pub image_url: Option<String>,
    /// `None` for anything that isn't a track (episodes).
    pub track: Option<RemoteTrack>,
    /// When it was added on Spotify (Unix seconds).
    pub added: Option<i64>,
}

/// What is known about a library song on Spotify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyVersion {
    /// `None`: searched, nothing found.
    pub uri: Option<String>,
    pub confidence: Option<Confidence>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub checked: i64,
}

/// A Spotify song to stream, as far as the player needs it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StreamInfo {
    pub uri: String,
    pub title: String,
    /// "Artist, Artist".
    pub artist: Option<String>,
    /// The names one by one, as Spotify lists them: a name may have a comma
    /// itself ("Tyler, The Creator"). Empty: only the text is known.
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub duration_ms: u64,
    pub isrc: Option<String>,
    pub image_url: Option<String>,
}

/// An entry kept across a re-read: one without a Spotify URI (library
/// only), placed after the Spotify entry it followed.
struct Kept {
    id: i64,
    /// The URI before it and which occurrence of that URI it was.
    anchor: Option<(String, usize)>,
}

/// A playlist's songs in order: Spotify URIs, and the IDs of entries that
/// have none. Not the places of songs Spotify has removed: reading those in
/// is no change.
fn entry_list(
    conn: &rusqlite::Connection,
    id: i64,
) -> rusqlite::Result<Vec<(Option<String>, Option<i64>)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT spotify_uri, CASE WHEN spotify_uri IS NULL THEN id END FROM playlist_item
         WHERE playlist_id = ?1 AND spotify_uri IS NOT ?2 ORDER BY position",
    )?;
    stmt.query_map(params![id, GONE], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// Stores a Spotify song to stream, writing only what differs; returns its
/// (negative) track ID.
pub(super) fn store_stream(
    conn: &rusqlite::Connection,
    info: &StreamInfo,
) -> rusqlite::Result<i64> {
    let changed = conn
        .prepare_cached(
            "INSERT INTO stream_track (uri, title, artist, album, duration_ms, isrc, image_url,
           artists)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(uri) DO UPDATE SET title = excluded.title, artist = excluded.artist,
           artists = COALESCE(excluded.artists, artists),
           album = excluded.album, duration_ms = excluded.duration_ms,
           isrc = COALESCE(excluded.isrc, isrc),
           image_url = COALESCE(excluded.image_url, image_url)
         WHERE title IS NOT excluded.title OR artist IS NOT excluded.artist
           OR artists IS NOT COALESCE(excluded.artists, artists)
           OR album IS NOT excluded.album OR duration_ms IS NOT excluded.duration_ms
           OR isrc IS NOT COALESCE(excluded.isrc, isrc)
           OR image_url IS NOT COALESCE(excluded.image_url, image_url)",
        )?
        .execute(params![
            info.uri,
            info.title,
            info.artist,
            info.album,
            info.duration_ms as i64,
            info.isrc,
            info.image_url,
            listed(&info.artists)
        ])?;
    let id = conn
        .prepare_cached("SELECT -id FROM stream_track WHERE uri = ?1")?
        .query_row([&info.uri], |row| row.get(0))?;
    if changed > 0 && !info.artists.is_empty() {
        lists_reach_plays(conn, Some(id))?;
    }
    Ok(id)
}

/// A list of artists as it's stored: NULL when it isn't known.
pub(super) fn listed(artists: &[String]) -> Option<String> {
    (!artists.is_empty()).then(|| super::join_list(artists))
}

/// Plays of Spotify songs get the artists Spotify lists for the song (`id`,
/// or all), in place of what was made of the joined text. Only where the
/// text is the same: a play keeps what played.
fn lists_reach_plays(conn: &rusqlite::Connection, id: Option<i64>) -> rusqlite::Result<usize> {
    conn.prepare_cached(
        "UPDATE play_log SET artists = s.artists FROM stream_track s
         WHERE play_log.track_id = -s.id AND (?1 IS NULL OR play_log.track_id = ?1)
           AND s.artists IS NOT NULL AND play_log.artist IS s.artist
           AND play_log.artists IS NOT s.artists",
    )?
    .execute([id])
}

/// What was kept of a playlist's songs with only the joined text, and their
/// plays, get the artists Spotify lists for them.
fn lists_reach_songs(conn: &rusqlite::Connection, playlist: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE stream_track SET artists = i.artists FROM playlist_item i
         WHERE i.playlist_id = ?1 AND i.spotify_uri = stream_track.uri
           AND i.artists IS NOT NULL AND stream_track.artist IS i.artist
           AND stream_track.artists IS NOT i.artists",
        [playlist],
    )?;
    lists_reach_plays(conn, None)?;
    Ok(())
}

impl Database {
    /// Every playlist linked to Spotify.
    pub fn linked_playlists(&self) -> Result<Vec<LinkedPlaylist>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, spotify_id, snapshot_id, source, editable, readable, spotify_image_url,
                    spotify_cover_key,
                    (SELECT COUNT(*) FROM spotify_outbox o WHERE o.playlist_id = playlist.id)
             FROM playlist WHERE spotify_id IS NOT NULL ORDER BY id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(LinkedPlaylist {
                id: row.get(0)?,
                spotify_id: row.get(1)?,
                snapshot_id: row.get(2)?,
                source: row.get(3)?,
                editable: row.get(4)?,
                readable: row.get(5)?,
                image_url: row.get(6)?,
                cover_key: row.get(7)?,
                pending_changes: row.get(8)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn linked_playlist(&self, id: i64) -> Result<Option<LinkedPlaylist>> {
        Ok(self.linked_playlists()?.into_iter().find(|p| p.id == id))
    }

    /// Adds a Spotify playlist's mirror, or updates its details. Returns
    /// its ID. The name isn't overwritten while a rename waits to be sent.
    pub fn upsert_spotify_playlist(&mut self, info: &SpotifyPlaylistInfo, now: i64) -> Result<i64> {
        let existing: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT id, name FROM playlist WHERE spotify_id = ?1",
                [&info.spotify_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let id = match existing {
            Some((id, _)) => {
                let renaming: bool = self.conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM spotify_outbox
                       WHERE playlist_id = ?1 AND op LIKE '%\"op\":\"rename\"%')",
                    [id],
                    |row| row.get(0),
                )?;
                self.conn.execute(
                    "UPDATE playlist SET
                       name = CASE WHEN ?6 THEN name ELSE ?2 END,
                       spotify_owner = ?3, editable = ?4, spotify_image_url = ?7,
                       -- Once Spotify refused the entries, only owning or
                       -- collaborating makes them readable again.
                       readable = CASE WHEN ?4 THEN 1 ELSE min(readable, ?5) END
                     WHERE id = ?1",
                    params![
                        id,
                        info.name,
                        info.owner,
                        info.editable,
                        info.readable,
                        renaming,
                        info.image_url
                    ],
                )?;
                id
            }
            None => {
                self.conn.execute(
                    "INSERT INTO playlist (name, source, created, modified, spotify_id,
                       spotify_owner, editable, readable, spotify_image_url)
                     VALUES (?1, 'spotify', ?2, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        info.name,
                        now,
                        info.spotify_id,
                        info.owner,
                        info.editable,
                        info.readable,
                        info.image_url
                    ],
                )?;
                self.conn.last_insert_rowid()
            }
        };
        let name: String =
            self.conn
                .query_row("SELECT name FROM playlist WHERE id = ?1", [id], |row| {
                    row.get(0)
                })?;
        // Every playlist comes by here at every sync.
        if existing.is_none_or(|(_, before)| before != name) {
            self.index_playlist(id, &name)?;
        }
        Ok(id)
    }

    /// After listing the user's Spotify playlists: mirrors of playlists
    /// that are gone are deleted, published local playlists unlinked.
    pub fn forget_spotify_playlists(&mut self, keep: &[String]) -> Result<()> {
        let linked = self.linked_playlists()?;
        for playlist in linked {
            if keep.contains(&playlist.spotify_id) {
                continue;
            }
            if playlist.source == "spotify" {
                self.delete_playlist(playlist.id)?;
            } else {
                self.unlink_playlist(playlist.id)?;
            }
        }
        Ok(())
    }

    /// Ties a local playlist to the Spotify playlist made from it.
    pub fn link_playlist(
        &mut self,
        id: i64,
        spotify_id: &str,
        snapshot_id: &str,
        owner: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE playlist SET spotify_id = ?2, snapshot_id = ?3, spotify_owner = ?4,
               editable = 1, readable = 1 WHERE id = ?1",
            params![id, spotify_id, snapshot_id, owner],
        )?;
        Ok(())
    }

    /// The local playlist stays; the Spotify one is no longer synced. Its
    /// Spotify songs go on playing, as in any local playlist.
    pub fn unlink_playlist(&mut self, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE playlist SET spotify_id = NULL, snapshot_id = NULL, spotify_owner = NULL,
               source = 'local', editable = 1, readable = 1, spotify_image_url = NULL
             WHERE id = ?1",
            [id],
        )?;
        tx.execute("DELETE FROM spotify_outbox WHERE playlist_id = ?1", [id])?;
        // Only a linked playlist needs its library songs on Spotify.
        tx.execute(
            "UPDATE playlist_item SET suggested_spotify = NULL WHERE playlist_id = ?1",
            [id],
        )?;
        // Nor the places Spotify counts.
        tx.execute(
            "DELETE FROM playlist_item WHERE playlist_id = ?1 AND spotify_uri = ?2",
            params![id, GONE],
        )?;
        renumber(&tx, id)?;
        tx.commit()?;
        Ok(())
    }

    /// Disconnecting: mirrors go, published playlists stay local.
    pub fn forget_spotify(&mut self) -> Result<()> {
        self.forget_spotify_playlists(&[])?;
        self.conn.execute("DELETE FROM spotify_track", [])?;
        // The account's saved albums, followed artists and the
        // discographies read for it.
        self.conn.execute("DELETE FROM spotify_discography", [])?;
        self.conn
            .execute("DELETE FROM spotify_discography_read", [])?;
        self.conn.execute("DELETE FROM spotify_album", [])?;
        self.conn.execute("DELETE FROM spotify_artist", [])?;
        Ok(())
    }

    /// Spotify refused the entries (403): not asked again for this
    /// snapshot, and shown as hidden.
    pub fn mark_unreadable(&mut self, id: i64, snapshot_id: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE playlist SET readable = 0, snapshot_id = ?2 WHERE id = ?1",
            params![id, snapshot_id],
        )?;
        Ok(())
    }

    pub fn set_snapshot(&mut self, id: i64, snapshot_id: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE playlist SET snapshot_id = ?2 WHERE id = ?1",
            params![id, snapshot_id],
        )?;
        Ok(())
    }

    pub fn set_spotify_cover(&mut self, id: i64, key: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE playlist SET spotify_cover_key = ?2 WHERE id = ?1",
            params![id, key],
        )?;
        Ok(())
    }

    /// The library, for matching.
    pub fn match_tracks(&self) -> Result<Vec<LocalTrack>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.id, t.title, t.artist, t.album_artist, COALESCE(a.title, t.album),
                    t.duration_ms, NULLIF(t.isrcs, ''), t.isrc, t.format,
                    (SELECT group_concat(m.isrc, char(31)) FROM mb_isrc m
                     WHERE m.release = t.mb_album_id
                       AND m.disc = COALESCE(t.disc, 1) AND m.number = t.number)
             FROM track t LEFT JOIN album a ON a.id = t.album_id
             WHERE t.title IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |row| {
            // The file's ISRCs (only the first in rows from before the
            // column), else MusicBrainz'.
            let file: Option<String> = row.get(6)?;
            let first: Option<String> = row.get(7)?;
            let musicbrainz: Option<String> = row.get(9)?;
            let isrcs = file
                .or(first)
                .or(musicbrainz)
                .map(|joined| joined.split('\u{1f}').map(str::to_owned).collect())
                .unwrap_or_default();
            Ok(LocalTrack {
                track_id: row.get(0)?,
                title: row.get(1)?,
                artist: row.get(2)?,
                album_artist: row.get(3)?,
                album: row.get(4)?,
                duration_ms: row.get::<_, i64>(5)?.max(0) as u64,
                isrcs,
                format: row.get(8)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The Spotify URIs of a playlist in order, [`GONE`] among them: what
    /// the Spotify side should be.
    pub fn spotify_uris(&self, id: i64) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT spotify_uri FROM playlist_item
             WHERE playlist_id = ?1 AND spotify_uri IS NOT NULL ORDER BY position",
        )?;
        let rows = stmt.query_map([id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// An entry's position among the Spotify entries (where Spotify has it,
    /// or would put it); `None` if the entry is gone.
    pub fn remote_position(&self, item_id: i64) -> Result<Option<u32>> {
        Ok(self
            .conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM playlist_item o
                          WHERE o.playlist_id = i.playlist_id AND o.spotify_uri IS NOT NULL
                            AND o.position < i.position)
                 FROM playlist_item i WHERE i.id = ?1",
                [item_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// The entry at a position of a playlist.
    pub fn item_at(
        &self,
        playlist_id: i64,
        position: u32,
    ) -> Result<Option<(i64, Option<String>)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, spotify_uri FROM playlist_item WHERE playlist_id = ?1 AND position = ?2",
                params![playlist_id, position],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    pub fn item_uri(&self, item_id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT spotify_uri FROM playlist_item WHERE id = ?1",
                [item_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    /// Replaces a playlist's Spotify entries with what Spotify has, matched
    /// to the library. The user's choices (by URI) and the entries that
    /// only exist here are kept. While changes made here wait to be sent,
    /// nothing is stored: `entries` are older than those, and with the new
    /// snapshot the changes' positions would count as current. The old one
    /// stays, so the playlist is read again. Returns whether it was stored.
    pub fn set_spotify_items(
        &mut self,
        id: i64,
        entries: &[RemoteEntry],
        index: &MatchIndex,
        snapshot_id: &str,
        now: i64,
    ) -> Result<bool> {
        if !self.spotify_ops(id)?.is_empty() {
            return Ok(false);
        }
        // What to keep from before: choices by URI, with the library song
        // and when they were made (for the sync with Jewelcase Mobile).
        type Choice = (String, Option<i64>, Option<i64>);
        let mut choices: HashMap<String, Choice> = HashMap::new();
        // Suggestions answered with No, by URI.
        let mut declined: HashMap<String, i64> = HashMap::new();
        // When entries were added, by URI and occurrence: kept for entries
        // Spotify gives no date for (older playlists), which would else
        // count as added at every sync.
        let mut added_before: HashMap<String, Vec<Option<i64>>> = HashMap::new();
        let mut kept = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT id, spotify_uri, match_state, local_track_id, declined_track_id, added,
                   choice_at
                 FROM playlist_item WHERE playlist_id = ?1 ORDER BY position",
            )?;
            type Row = (
                i64,
                Option<String>,
                String,
                Option<i64>,
                Option<i64>,
                Option<i64>,
                Option<i64>,
            );
            let rows: Vec<Row> = stmt
                .query_map([id], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?;
            let mut anchor: Option<(String, usize)> = None;
            let mut seen: HashMap<String, usize> = HashMap::new();
            for (item, uri, state, track, no, added, chosen_at) in rows {
                if let (Some(uri), Some(no)) = (&uri, no) {
                    declined.insert(uri.clone(), no);
                }
                if let Some(uri) = &uri {
                    added_before.entry(uri.clone()).or_default().push(added);
                }
                match uri {
                    Some(uri) => {
                        if state == "user_matched" || state == "user_pinned_spotify" {
                            choices.insert(uri.clone(), (state, track, chosen_at));
                        }
                        let count = seen.entry(uri.clone()).or_default();
                        anchor = Some((uri, *count));
                        *count += 1;
                    }
                    None => kept.push(Kept {
                        id: item,
                        anchor: anchor.clone(),
                    }),
                }
            }
        }

        let tx = self.conn.transaction()?;
        let before = entry_list(&tx, id)?;
        tx.execute(
            "DELETE FROM playlist_item WHERE playlist_id = ?1 AND spotify_uri IS NOT NULL",
            [id],
        )?;
        // New entries, then everything in order.
        let mut order: Vec<i64> = kept
            .iter()
            .filter(|k| k.anchor.is_none())
            .map(|k| k.id)
            .collect();
        let mut seen: HashMap<&str, usize> = HashMap::new();
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO playlist_item (playlist_id, position, local_track_id, spotify_uri,
                   isrc, title, artist, album, duration_ms, match_state, suggested_track_id,
                   image_url, declined_track_id, added, choice_at, artists)
                 VALUES (?1, -1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            )?;
            let exists = |track: i64| -> rusqlite::Result<bool> {
                tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM track WHERE id = ?1)",
                    [track],
                    |row| row.get(0),
                )
            };
            for entry in entries {
                let uri = entry.uri.as_deref().unwrap_or(GONE);
                let (state, local, suggested, chosen_at) = match (&entry.track, choices.get(uri)) {
                    (_, Some((state, Some(track), at)))
                        if state == "user_matched" && exists(*track)? =>
                    {
                        ("user_matched", Some(*track), None, *at)
                    }
                    (_, Some((state, _, at))) if state == "user_pinned_spotify" => {
                        ("user_pinned_spotify", None, None, *at)
                    }
                    (Some(track), _) => match index.find(track) {
                        Some((local, Confidence::Sure)) => ("matched", Some(local), None, None),
                        Some((local, Confidence::Likely)) => {
                            ("spotify_only", None, Some(local), None)
                        }
                        None => ("spotify_only", None, None, None),
                    },
                    (None, _) => ("unavailable", None, None, None),
                };
                let no = declined.get(uri).copied();
                let suggested = suggested.filter(|s| Some(*s) != no);
                let track = entry.track.as_ref();
                let occurrence = seen.get(uri).copied().unwrap_or(0);
                let added = entry.added.or_else(|| {
                    added_before
                        .get(uri)
                        .and_then(|dates| dates.get(occurrence).copied().flatten())
                });
                insert.execute(params![
                    id,
                    local,
                    uri,
                    track.and_then(|t| t.isrc.clone()),
                    track.map(|t| t.title.clone()),
                    track.map(|t| t.artists.join(", ")),
                    track.and_then(|t| t.album.clone()),
                    track.map(|t| t.duration_ms as i64),
                    state,
                    suggested,
                    entry.image_url,
                    no,
                    added,
                    chosen_at,
                    track.and_then(|t| listed(&t.artists)),
                ])?;
                order.push(tx.last_insert_rowid());
                let count = seen.entry(uri).or_default();
                let anchor = (uri.to_owned(), *count);
                *count += 1;
                order.extend(
                    kept.iter()
                        .filter(|k| k.anchor.as_ref() == Some(&anchor))
                        .map(|k| k.id),
                );
            }
        }
        // Entries whose anchor is gone go to the end.
        for k in &kept {
            if !order.contains(&k.id) {
                order.push(k.id);
            }
        }
        {
            let mut update =
                tx.prepare_cached("UPDATE playlist_item SET position = ?2 WHERE id = ?1")?;
            for (position, item) in order.iter().enumerate() {
                update.execute(params![item, position as i64])?;
            }
        }
        lists_reach_songs(&tx, id)?;
        // Read without a change isn't one: for a published playlist, the
        // later time wins in the sync with Jewelcase Mobile.
        let modified = (entry_list(&tx, id)? != before).then_some(now);
        tx.execute(
            "UPDATE playlist SET snapshot_id = ?2, modified = COALESCE(?3, modified)
             WHERE id = ?1",
            params![id, snapshot_id, modified],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// After library changes: Spotify entries are matched again, so a
    /// newly imported CD takes over its entries (§9.5). The user's choices
    /// stay. Returns how many entries changed.
    pub fn rematch_spotify_items(&mut self, index: &MatchIndex) -> Result<usize> {
        // Entry, state, library song, the Spotify song, declined song,
        // suggested song.
        type Row = (
            i64,
            String,
            Option<i64>,
            RemoteTrack,
            Option<i64>,
            Option<i64>,
        );
        let rows: Vec<Row> = {
            // 'local' and 'unavailable' with a Spotify song: up to 1.4.2,
            // unlinking a playlist left its entries like that.
            let mut stmt = self.conn.prepare(
                "SELECT id, match_state, local_track_id, title, artist, album, duration_ms, isrc,
                   declined_track_id, suggested_track_id, artists
                 FROM playlist_item
                 WHERE spotify_uri IS NOT NULL AND title IS NOT NULL
                   AND (match_state IN ('matched', 'spotify_only')
                        OR (match_state IN ('user_matched', 'local', 'unavailable')
                            AND local_track_id IS NULL))",
            )?;
            stmt.query_map([], |row| {
                let artist: Option<String> = row.get(4)?;
                let artists: Option<String> = row.get(10)?;
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    RemoteTrack {
                        title: row.get(3)?,
                        artists: artists
                            .map(super::split_list)
                            .or_else(|| artist.map(|a| a.split(", ").map(str::to_owned).collect()))
                            .unwrap_or_default(),
                        album: row.get(5)?,
                        duration_ms: row.get::<_, Option<i64>>(6)?.unwrap_or(0).max(0) as u64,
                        isrc: row.get(7)?,
                    },
                    row.get(8)?,
                    row.get(9)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        let mut changed = 0;
        let tx = self.conn.transaction()?;
        for (item, state, local, remote, declined, was_suggested) in rows {
            let (new_state, new_local, suggested) = match index.find(&remote) {
                Some((track, Confidence::Sure)) => ("matched", Some(track), None),
                // Not again once answered with No.
                Some((track, Confidence::Likely)) if Some(track) == declined => {
                    ("spotify_only", None, None)
                }
                Some((track, Confidence::Likely)) => ("spotify_only", None, Some(track)),
                None => ("spotify_only", None, None),
            };
            if new_state != state || new_local != local {
                changed += 1;
            } else if suggested == was_suggested {
                // As it is: no write (thousands of entries, at every start).
                continue;
            }
            // Only if it's still as read: the reload after a scan matches on
            // another connection, and the user may have chosen meanwhile. A
            // chosen file that is gone takes the choice's time along, so the
            // sync can apply the choice again once the file is back.
            tx.execute(
                "UPDATE playlist_item SET match_state = ?2, local_track_id = ?3,
                   suggested_track_id = ?4, choice_at = NULL
                 WHERE id = ?1 AND match_state = ?5 AND local_track_id IS ?6",
                params![item, new_state, new_local, suggested, state, local],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }

    /// The user picked the library song for a Spotify entry (`None`: let
    /// matching decide again).
    pub fn choose_local_match(&mut self, item_id: i64, track_id: Option<i64>) -> Result<()> {
        // When, for the sync with Jewelcase Mobile (the latest choice wins there).
        let now = crate::db::sync::now_ms();
        match track_id {
            Some(track) => {
                self.conn.execute(
                    "UPDATE playlist_item SET local_track_id = ?2, match_state = 'user_matched',
                       suggested_track_id = NULL, choice_at = ?3 WHERE id = ?1",
                    params![item_id, track, now],
                )?;
                self.conn.execute(
                    "DELETE FROM forgotten_choice
                     WHERE uri = (SELECT spotify_uri FROM playlist_item WHERE id = ?1)",
                    [item_id],
                )?;
            }
            None => {
                self.conn.execute(
                    "UPDATE playlist_item SET local_track_id = NULL, match_state = 'spotify_only',
                       suggested_track_id = NULL, choice_at = NULL WHERE id = ?1",
                    [item_id],
                )?;
                self.conn.execute(
                    "INSERT OR REPLACE INTO forgotten_choice (uri, at)
                     SELECT spotify_uri, ?2 FROM playlist_item
                     WHERE id = ?1 AND spotify_uri IS NOT NULL",
                    params![item_id, now],
                )?;
            }
        };
        Ok(())
    }

    /// "Not this song": drops a suggestion without choosing.
    pub fn dismiss_suggestion(&mut self, item_id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE playlist_item SET declined_track_id = suggested_track_id,
               suggested_track_id = NULL, suggested_spotify = NULL
             WHERE id = ?1",
            [item_id],
        )?;
        Ok(())
    }

    /// "Always play from Spotify" (§9.5).
    pub fn pin_spotify(&mut self, item_id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE playlist_item SET local_track_id = NULL, match_state = 'user_pinned_spotify',
               suggested_track_id = NULL, choice_at = ?2 WHERE id = ?1 AND spotify_uri IS NOT NULL",
            params![item_id, crate::db::sync::now_ms()],
        )?;
        self.conn.execute(
            "DELETE FROM forgotten_choice
             WHERE uri = (SELECT spotify_uri FROM playlist_item WHERE id = ?1)",
            [item_id],
        )?;
        Ok(())
    }

    /// A library entry now has its Spotify version. `chosen`: the user
    /// accepted it, so a re-read from Spotify keeps the library song even
    /// when matching alone would only suggest it. The same pair chosen in
    /// another playlist counts as chosen here too.
    pub fn set_item_spotify(&mut self, item_id: i64, uri: &str, chosen: bool) -> Result<()> {
        self.set_items_spotify(&[(item_id, uri.to_owned(), chosen)])
    }

    /// [`Self::set_item_spotify`] for many entries (ID, URI, chosen).
    pub fn set_items_spotify(&mut self, items: &[(i64, String, bool)]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut elsewhere = tx.prepare_cached(
                "SELECT MAX(COALESCE(other.choice_at, 0)) FROM playlist_item this
                 JOIN playlist_item other ON other.local_track_id = this.local_track_id
                 WHERE this.id = ?1 AND other.spotify_uri = ?2
                   AND other.match_state = 'user_matched'",
            )?;
            let mut update = tx.prepare_cached(
                "UPDATE playlist_item SET spotify_uri = ?2, suggested_spotify = NULL,
                   match_state = CASE
                     WHEN local_track_id IS NULL THEN 'spotify_only'
                     WHEN ?3 IS NOT NULL THEN 'user_matched'
                     ELSE 'matched' END,
                   choice_at = CASE WHEN local_track_id IS NOT NULL THEN NULLIF(?3, 0) END
                 WHERE id = ?1",
            )?;
            for (item, uri, chosen) in items {
                // When it was chosen (0: before that was kept).
                let chosen_at: Option<i64> = if *chosen {
                    Some(crate::db::sync::now_ms())
                } else {
                    elsewhere.query_row(params![item, uri], |row| row.get(0))?
                };
                update.execute(params![item, uri, chosen_at])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// A Spotify track that is probably this library entry (JSON), or none.
    pub fn set_item_suggestion(&mut self, item_id: i64, suggestion: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE playlist_item SET suggested_spotify = ?2 WHERE id = ?1",
            params![item_id, suggestion],
        )?;
        Ok(())
    }

    /// What Spotify tells about a playlist's entries that are in place: the
    /// ISRC where there's none (a library song added here), and the artists
    /// one by one.
    pub fn add_details(&mut self, id: i64, entries: &[RemoteEntry]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut update = tx.prepare_cached(
                "UPDATE playlist_item SET isrc = ?3
                 WHERE playlist_id = ?1 AND spotify_uri = ?2 AND isrc IS NULL",
            )?;
            let mut list = tx.prepare_cached(
                "UPDATE playlist_item SET artists = ?3
                 WHERE playlist_id = ?1 AND spotify_uri = ?2 AND artist = ?4
                   AND artists IS NOT ?3",
            )?;
            for entry in entries {
                let (Some(uri), Some(track)) = (entry.uri.as_deref(), &entry.track) else {
                    continue;
                };
                if let Some(isrc) = track.isrc.as_deref() {
                    update.execute(params![id, uri, isrc])?;
                }
                if let Some(artists) = listed(&track.artists) {
                    list.execute(params![id, uri, artists, track.artists.join(", ")])?;
                }
            }
        }
        lists_reach_songs(&tx, id)?;
        tx.commit()?;
        Ok(())
    }

    /// Adds songs to Liked Songs (playlist `id`): at the top, where Spotify
    /// has the newest, and only those that aren't there. Returns the new
    /// entries of the Spotify songs, as `add_to_playlist`.
    pub fn like_songs(&mut self, id: i64, track_ids: &[i64], now: i64) -> Result<Vec<i64>> {
        let mut new = Vec::new();
        for &track in track_ids {
            let there = self.song_entries(track, None)?;
            if !new.contains(&track) && there.iter().all(|(playlist, _)| *playlist != id) {
                new.push(track);
            }
        }
        self.add_to_playlist(id, &new, Some(0), now)
    }

    /// The Spotify version found for a library song in Liked Songs. False
    /// when that was liked already (the entry goes, a song is there once),
    /// or when the entry was removed while its version was looked for.
    pub fn set_liked_uri(
        &mut self,
        id: i64,
        item: i64,
        uri: &str,
        by_user: bool,
        now: i64,
    ) -> Result<bool> {
        if self.remote_position(item)?.is_none() {
            return Ok(false);
        }
        if self.spotify_uris(id)?.iter().any(|u| u == uri) {
            self.remove_playlist_items(id, &[item], now)?;
            return Ok(false);
        }
        self.set_item_spotify(item, uri, by_user)?;
        Ok(true)
    }

    /// Library entries of a linked playlist without a Spotify version.
    pub fn items_without_uri(&self, playlist_id: i64) -> Result<Vec<(i64, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, local_track_id FROM playlist_item
             WHERE playlist_id = ?1 AND spotify_uri IS NULL AND local_track_id IS NOT NULL
             ORDER BY position",
        )?;
        let rows = stmt.query_map([playlist_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // The Spotify versions of library songs ---------------------------------

    pub fn spotify_version(&self, track_id: i64) -> Result<Option<SpotifyVersion>> {
        Ok(self
            .conn
            .query_row(
                "SELECT uri, confidence, title, artist, checked FROM spotify_track
                 WHERE track_id = ?1",
                [track_id],
                |row| {
                    let confidence: Option<String> = row.get(1)?;
                    Ok(SpotifyVersion {
                        uri: row.get(0)?,
                        confidence: confidence.map(|c| {
                            if c == "sure" {
                                Confidence::Sure
                            } else {
                                Confidence::Likely
                            }
                        }),
                        title: row.get(2)?,
                        artist: row.get(3)?,
                        checked: row.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn set_spotify_version(&mut self, track_id: i64, version: &SpotifyVersion) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO spotify_track (track_id, uri, confidence, title, artist, checked)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                track_id,
                version.uri,
                version.confidence.map(|c| match c {
                    Confidence::Sure => "sure",
                    Confidence::Likely => "likely",
                }),
                version.title,
                version.artist,
                version.checked
            ],
        )?;
        Ok(())
    }

    /// A URI some playlist already ties to this library song.
    pub fn known_uri(&self, track_id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT spotify_uri FROM playlist_item
                 WHERE local_track_id = ?1 AND spotify_uri LIKE 'spotify:track:%'
                   AND match_state IN ('matched', 'user_matched')
                 LIMIT 1",
                [track_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    // Songs to stream (§9.4) ----------------------------------------------------

    /// The (negative) track ID of a Spotify song, added or updated.
    pub fn stream_track_id(&mut self, info: &StreamInfo) -> Result<i64> {
        Ok(store_stream(&self.conn, info)?)
    }

    /// [`Self::stream_track_id`] of many songs, in their order.
    pub fn stream_track_ids(&mut self, infos: &[StreamInfo]) -> Result<Vec<i64>> {
        let tx = self.conn.transaction()?;
        let ids = infos
            .iter()
            .map(|info| store_stream(&tx, info))
            .collect::<rusqlite::Result<_>>()?;
        tx.commit()?;
        Ok(ids)
    }

    /// Forgets the Spotify songs that were only looked at: neither in the
    /// queue, played, nor found for one of Deezer's top songs. (A
    /// playlist's entries name their song themselves.)
    /// Only before the queue is restored: later, the player and open pages
    /// hold IDs that aren't stored. Returns how many went.
    pub fn forget_unused_streams(&mut self) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM stream_track WHERE -id NOT IN (
               SELECT track_id FROM queue_item WHERE track_id < 0
               UNION SELECT track_id FROM play_history WHERE track_id < 0
               UNION SELECT track_id FROM play_log WHERE track_id < 0)
             AND uri NOT IN (SELECT uri FROM deezer_spotify_match WHERE uri IS NOT NULL)",
            [],
        )?)
    }

    /// The length of a streamed song known without one (the phone's plays
    /// name only the song), as the player reports it. Returns the song's
    /// ID, if it's kept.
    pub fn set_stream_duration(&mut self, uri: &str, duration_ms: u64) -> Result<Option<i64>> {
        self.conn.execute(
            "UPDATE stream_track SET duration_ms = ?2 WHERE uri = ?1 AND duration_ms <= 0",
            params![uri, duration_ms as i64],
        )?;
        self.stream_track_for_uri(uri)
    }

    /// A streamed song as a track: no file, format "Spotify".
    pub(super) fn stream_track(&self, id: i64) -> Result<Option<Track>> {
        Ok(self
            .conn
            .query_row(
                // The image may only be known from a playlist entry read
                // later.
                "SELECT st.uri, st.title, st.artist, st.album, st.duration_ms, st.isrc,
                   COALESCE(st.image_url, (SELECT i.image_url FROM playlist_item i
                   WHERE i.spotify_uri = st.uri AND i.image_url IS NOT NULL LIMIT 1)),
                   st.artists
                 FROM stream_track st WHERE st.id = ?1",
                [-id],
                |row| {
                    let artist: Option<String> = row.get(2)?;
                    let artists =
                        super::split_list(row.get::<_, Option<String>>(7)?.unwrap_or_default());
                    let first = artists.first().cloned();
                    let album: Option<String> = row.get(3)?;
                    // The cover cache key of the image, once downloaded
                    // (see stream_covers).
                    let image_url: Option<String> = row.get(6)?;
                    let cover_key =
                        image_url.map(|url| crate::library::covers::cover_key('s', url.as_bytes()));
                    Ok(Track {
                        record: TrackRecord {
                            id,
                            path: std::path::PathBuf::new(),
                            tags: TrackTags {
                                title: Some(row.get(1)?),
                                artist: artist.clone(),
                                artists,
                                album: album.clone(),
                                duration_ms: row.get::<_, i64>(4)?.max(0) as u64,
                                isrc: row.get(5)?,
                                format: "Spotify".into(),
                                ..TrackTags::default()
                            },
                            cover_key: cover_key.clone(),
                            added: 0,
                        },
                        album_id: None,
                        album_title: album,
                        album_artist: first.or_else(|| {
                            artist.map(|a| a.split(", ").next().unwrap_or(&a).to_owned())
                        }),
                        album_cover_key: cover_key,
                        album_disc: None,
                    })
                },
            )
            .optional()?)
    }

    pub fn stream_uri(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT uri FROM stream_track WHERE id = ?1", [-id], |row| {
                row.get(0)
            })
            .optional()?)
    }

    /// The image URLs of streamed songs, to download their covers (cache
    /// key: `cover_key('s', url)`).
    pub fn stream_covers(&self, ids: &[i64]) -> Result<Vec<(i64, String)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT COALESCE(st.image_url, (SELECT i.image_url FROM playlist_item i
                   WHERE i.spotify_uri = st.uri AND i.image_url IS NOT NULL LIMIT 1)) FROM stream_track st WHERE st.id = ?1",
        )?;
        let mut missing = Vec::new();
        for id in ids.iter().filter(|id| **id < 0) {
            let url: Option<Option<String>> = stmt.query_row([-id], |row| row.get(0)).optional()?;
            if let Some(Some(url)) = url {
                missing.push((*id, url));
            }
        }
        Ok(missing)
    }

    /// Those of these streamed songs known without a picture (played on the
    /// phone or on another device), with their URIs.
    pub fn streams_without_image(&self, ids: &[i64]) -> Result<Vec<(i64, String)>> {
        let pictured: HashSet<i64> = self
            .stream_covers(ids)?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let mut missing = Vec::new();
        for id in ids.iter().filter(|id| **id < 0 && !pictured.contains(id)) {
            if let Some(uri) = self.stream_uri(*id)? {
                missing.push((*id, uri));
            }
        }
        Ok(missing)
    }

    /// The songs to stream for Spotify entries of playlists, by entry
    /// (without those that aren't tracks).
    pub fn stream_tracks_for_items(&mut self, item_ids: &[i64]) -> Result<HashMap<i64, i64>> {
        let tx = self.conn.transaction()?;
        let mut streams = HashMap::new();
        {
            let mut stmt = tx.prepare_cached(
                // A list the song has already may be newer than the entry's.
                "SELECT spotify_uri, title, artist, album, duration_ms, isrc, image_url,
                   CASE WHEN (SELECT artists FROM stream_track WHERE uri = spotify_uri) IS NULL
                     THEN artists END
                 FROM playlist_item
                 WHERE id = ?1 AND spotify_uri LIKE 'spotify:track:%' AND title IS NOT NULL",
            )?;
            for item in item_ids {
                let info = stmt
                    .query_row([item], |row| {
                        Ok(StreamInfo {
                            uri: row.get(0)?,
                            title: row.get(1)?,
                            artist: row.get(2)?,
                            artists: super::split_list(
                                row.get::<_, Option<String>>(7)?.unwrap_or_default(),
                            ),
                            album: row.get(3)?,
                            duration_ms: row.get::<_, Option<i64>>(4)?.unwrap_or(0).max(0) as u64,
                            isrc: row.get(5)?,
                            image_url: row.get(6)?,
                        })
                    })
                    .optional()?;
                if let Some(info) = info {
                    streams.insert(*item, store_stream(&tx, &info)?);
                }
            }
        }
        tx.commit()?;
        Ok(streams)
    }

    // ISRCs from MusicBrainz (§9.5) ---------------------------------------------

    /// Albums (MusicBrainz release IDs) with songs that have no ISRC, not
    /// asked for since `since`.
    pub fn releases_without_isrcs(&self, since: i64) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT t.mb_album_id FROM track t
             WHERE t.isrc IS NULL AND t.mb_album_id IS NOT NULL AND t.number IS NOT NULL
               AND NOT EXISTS (SELECT 1 FROM mb_isrc_release r
                               WHERE r.release = t.mb_album_id AND r.checked >= ?1)
             ORDER BY t.mb_album_id",
        )?;
        let rows = stmt.query_map([since], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A release's ISRCs: (disc, track number, ISRC).
    pub fn set_release_isrcs(
        &mut self,
        release: &str,
        isrcs: &[(u32, u32, String)],
        now: i64,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM mb_isrc WHERE release = ?1", [release])?;
        for (disc, number, isrc) in isrcs {
            tx.execute(
                "INSERT OR REPLACE INTO mb_isrc (release, disc, number, isrc)
                 VALUES (?1, ?2, ?3, ?4)",
                params![release, disc, number, isrc],
            )?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO mb_isrc_release (release, checked) VALUES (?1, ?2)",
            params![release, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The ISRCs MusicBrainz knows for a song (by its album, disc and
    /// track number), for songs whose files have none.
    pub fn musicbrainz_isrcs(&self, track_id: i64) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT m.isrc FROM track t
             JOIN mb_isrc m ON m.release = t.mb_album_id
               AND m.disc = COALESCE(t.disc, 1) AND m.number = t.number
             WHERE t.id = ?1 ORDER BY m.rowid",
        )?;
        let rows = stmt.query_map([track_id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // Outbox (§9.6) ------------------------------------------------------------

    pub fn queue_spotify_op(&mut self, playlist_id: i64, op: &str, now: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO spotify_outbox (playlist_id, op, created) VALUES (?1, ?2, ?3)",
            params![playlist_id, op, now],
        )?;
        Ok(())
    }

    /// Waiting changes of a playlist, oldest first.
    pub fn spotify_ops(&self, playlist_id: i64) -> Result<Vec<(i64, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, op FROM spotify_outbox WHERE playlist_id = ?1 ORDER BY id")?;
        let rows = stmt.query_map([playlist_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn playlists_with_ops(&self) -> Result<Vec<i64>> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT playlist_id FROM spotify_outbox ORDER BY playlist_id")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A waiting change, rewritten (e.g. marked as maybe sent).
    pub fn update_spotify_op(&mut self, op_id: i64, op: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE spotify_outbox SET op = ?2 WHERE id = ?1",
            params![op_id, op],
        )?;
        Ok(())
    }

    pub fn remove_spotify_op(&mut self, op_id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM spotify_outbox WHERE id = ?1", [op_id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{file, rebuild};
    use super::*;
    use crate::library::artists::Aliases;

    fn remote(uri: &str, title: &str, duration_s: u64) -> RemoteEntry {
        RemoteEntry {
            uri: Some(uri.into()),
            image_url: None,
            track: Some(RemoteTrack {
                title: title.into(),
                artists: vec!["Adele".into()],
                album: None,
                duration_ms: duration_s * 1000,
                isrc: None,
            }),
            added: None,
        }
    }

    fn info(id: &str) -> SpotifyPlaylistInfo {
        SpotifyPlaylistInfo {
            spotify_id: id.into(),
            name: "On Spotify".into(),
            owner: Some("Max".into()),
            editable: true,
            readable: true,
            image_url: None,
        }
    }

    fn states(db: &Database, id: i64) -> Vec<(Option<String>, String, bool)> {
        db.playlist_items(id)
            .unwrap()
            .into_iter()
            .map(|i| (i.spotify_uri, i.match_state, i.track.is_some()))
            .collect()
    }

    /// When the entries' choices were made.
    fn choice_times(db: &Database, id: i64) -> Vec<Option<i64>> {
        db.conn
            .prepare("SELECT choice_at FROM playlist_item WHERE playlist_id = ?1 ORDER BY position")
            .unwrap()
            .query_map([id], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn matching_sees_every_isrc_of_the_file_or_musicbrainz() {
        let mut db = Database::open_in_memory().unwrap();
        let mut tagged = file("/m/ok/01.flac", "OK Computer", "Airbag", 1);
        tagged.tags.isrcs = vec!["GBAYE9701274".into(), "GBBKS1700107".into()];
        tagged.tags.isrc = Some("GBAYE9701274".into());
        let mut untagged = file("/m/ok/02.flac", "OK Computer", "Paranoid Android", 2);
        untagged.tags.mb_album_id = Some("r1".into());
        untagged.tags.disc = Some(1);
        db.upsert_tracks(&[tagged, untagged], 1).unwrap();
        rebuild(&mut db);
        db.set_release_isrcs(
            "r1",
            &[(1, 2, "GBAYE9701376".into()), (1, 2, "GBBKS1700108".into())],
            3,
        )
        .unwrap();
        let tracks = db.match_tracks().unwrap();
        let isrcs: Vec<&[String]> = tracks.iter().map(|t| t.isrcs.as_slice()).collect();
        assert_eq!(isrcs.len(), 2);
        assert_eq!(isrcs[0], ["GBAYE9701274", "GBBKS1700107"]);
        let mut from_musicbrainz = isrcs[1].to_vec();
        from_musicbrainz.sort();
        assert_eq!(from_musicbrainz, ["GBAYE9701376", "GBBKS1700108"]);
        assert_eq!(
            db.musicbrainz_isrcs(tracks[1].track_id).unwrap(),
            ["GBAYE9701376", "GBBKS1700108"]
        );
        assert!(db.musicbrainz_isrcs(tracks[0].track_id).unwrap().is_empty());
    }

    /// A song Spotify has removed comes without a URI, and wasn't kept:
    /// every place after it was one too low.
    #[test]
    fn a_song_gone_from_spotify_keeps_its_place() {
        let mut db = Database::open_in_memory().unwrap();
        let id = db.upsert_spotify_playlist(&info("gap"), 1).unwrap();
        let gone = RemoteEntry {
            uri: None,
            image_url: None,
            track: None,
            added: None,
        };
        let entries = [
            remote("spotify:track:a", "A", 1),
            gone,
            remote("spotify:track:b", "B", 1),
            remote("spotify:track:c", "C", 1),
        ];
        let index = MatchIndex::new(Vec::new(), &Aliases::default());
        assert!(db.set_spotify_items(id, &entries, &index, "s", 2).unwrap());
        let items = db.playlist_items(id).unwrap();
        let gone: Vec<bool> = items.iter().map(|i| i.is_gone()).collect();
        assert_eq!(gone, [false, true, false, false]);
        assert_eq!((&items[1].title, &items[1].track), (&None, &None));
        assert_eq!(db.remote_position(items[3].id).unwrap(), Some(3));

        // Matched again after a scan, it stays what it is.
        db.rematch_spotify_items(&index).unwrap();
        db.relink_playlists().unwrap();
        assert!(db.playlist_items(id).unwrap()[1].is_gone());

        // Only a linked playlist has such places.
        db.unlink_playlist(id).unwrap();
        let left: Vec<(u32, Option<String>)> = db
            .playlist_items(id)
            .unwrap()
            .into_iter()
            .map(|i| (i.position, i.title))
            .collect();
        let title = |t: &str| Some(t.to_owned());
        assert_eq!(left, [(0, title("A")), (1, title("B")), (2, title("C"))]);
    }

    /// Liked Songs is a read-only mirror, listed before the playlists
    /// (whatever its name sorts as), its songs matched as any mirror's.
    #[test]
    fn liked_songs_comes_first_and_plays_from_the_library() {
        let mut db = Database::open_in_memory().unwrap();
        db.upsert_tracks(&[file("/m/25/1.flac", "25", "Hello", 1)], 1)
            .unwrap();
        rebuild(&mut db);
        let index = MatchIndex::new(db.match_tracks().unwrap(), &Aliases::default());
        db.create_playlist("A Local One", 1).unwrap();
        db.upsert_spotify_playlist(&info("sp1"), 1).unwrap();
        let liked = db
            .upsert_spotify_playlist(
                &SpotifyPlaylistInfo {
                    spotify_id: LIKED_SONGS.into(),
                    name: "Liked Songs".into(),
                    owner: None,
                    editable: false,
                    readable: true,
                    image_url: None,
                },
                2,
            )
            .unwrap();
        db.set_spotify_items(
            liked,
            &[remote("spotify:track:hello", "Hello", 181)],
            &index,
            "1:1700000000:spotify:track:hello",
            3,
        )
        .unwrap();
        let playlists = db.playlists().unwrap();
        let names: Vec<&str> = playlists.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Liked Songs", "A Local One", "On Spotify"]);
        // A liked song isn't "in a playlist" (the album panel's dot).
        let hello: i64 = db
            .conn
            .query_row("SELECT id FROM track", [], |row| row.get(0))
            .unwrap();
        assert!(!db.in_a_playlist(hello, None).unwrap());
        assert!(!db.in_a_playlist(0, Some("spotify:track:hello")).unwrap());
        db.add_to_playlist(playlists[1].id, &[hello], None, 4)
            .unwrap();
        assert!(db.in_a_playlist(hello, None).unwrap());
        assert!(playlists[0].is_liked_songs() && !playlists[0].editable);
        assert!(
            playlists[0].takes_songs(),
            "without a name or order to change"
        );
        assert!(!playlists[2].is_liked_songs());
        assert_eq!(
            states(&db, liked),
            [(Some("spotify:track:hello".into()), "matched".into(), true)]
        );
        // A sync that keeps it (the playlists listed, and Liked Songs).
        db.forget_spotify_playlists(&["sp1".into(), LIKED_SONGS.into()])
            .unwrap();
        assert_eq!(db.playlists().unwrap().len(), 3);
    }

    #[test]
    fn spotify_entries_are_matched_and_choices_survive_a_reread() {
        let mut db = Database::open_in_memory().unwrap();
        db.upsert_tracks(
            &[
                file("/m/25/1.flac", "25", "Hello", 1),
                file("/m/25/2.flac", "25", "Send My Love", 2),
            ],
            1,
        )
        .unwrap();
        rebuild(&mut db);
        let aliases = Aliases::default();
        let index = MatchIndex::new(db.match_tracks().unwrap(), &aliases);

        let id = db.upsert_spotify_playlist(&info("sp1"), 5).unwrap();
        assert_eq!(db.upsert_spotify_playlist(&info("sp1"), 6).unwrap(), id);
        let entries = vec![
            remote("spotify:track:hello", "Hello", 181),
            remote("spotify:track:other", "Skyfall", 286),
            remote(
                "spotify:track:love",
                "Send My Love (To Your New Lover)",
                186,
            ),
            RemoteEntry {
                uri: Some("spotify:episode:e".into()),
                image_url: None,
                track: None,
                added: None,
            },
        ];
        db.set_spotify_items(id, &entries, &index, "snap1", 7)
            .unwrap();
        let playlist = db.playlist(id).unwrap().unwrap();
        assert_eq!(playlist.source, "spotify");
        assert_eq!((playlist.item_count, playlist.local_count), (4, 1));
        assert_eq!(
            states(&db, id),
            [
                (Some("spotify:track:hello".into()), "matched".into(), true),
                (
                    Some("spotify:track:other".into()),
                    "spotify_only".into(),
                    false
                ),
                // 6 s longer: only a suggestion.
                (
                    Some("spotify:track:love".into()),
                    "spotify_only".into(),
                    false
                ),
                (
                    Some("spotify:episode:e".into()),
                    "unavailable".into(),
                    false
                ),
            ]
        );

        let items = db.playlist_items(id).unwrap();
        assert_eq!(
            items[2]
                .suggested_track
                .as_ref()
                .and_then(|t| t.record.tags.title.as_deref()),
            Some("Send My Love")
        );
        // The user confirms it and pins another to Spotify; a re-read
        // keeps both.
        let love = items[2].suggested_track.as_ref().unwrap().record.id;
        db.choose_local_match(items[2].id, Some(love)).unwrap();
        db.pin_spotify(items[0].id).unwrap();
        let chosen_at = choice_times(&db, id);
        assert!(chosen_at[0].is_some() && chosen_at[2].is_some());
        db.set_spotify_items(id, &entries, &index, "snap2", 8)
            .unwrap();
        // With their time: else an older choice of the phone would win.
        assert_eq!(choice_times(&db, id), chosen_at);
        assert_eq!(states(&db, id)[0].1, "user_pinned_spotify");
        assert_eq!(
            states(&db, id)[2],
            (
                Some("spotify:track:love".into()),
                "user_matched".into(),
                true
            )
        );
        assert_eq!(
            db.linked_playlists().unwrap()[0].snapshot_id.as_deref(),
            Some("snap2")
        );
        assert_eq!(db.spotify_uris(id).unwrap().len(), 4);
    }

    #[test]
    fn a_declined_suggestion_isnt_suggested_again() {
        let mut db = Database::open_in_memory().unwrap();
        db.upsert_tracks(&[file("/m/25/2.flac", "25", "Send My Love", 2)], 1)
            .unwrap();
        rebuild(&mut db);
        let aliases = Aliases::default();
        let index = MatchIndex::new(db.match_tracks().unwrap(), &aliases);
        let id = db.upsert_spotify_playlist(&info("sp1"), 5).unwrap();
        // 6 s longer: a suggestion, not a match.
        let entries = vec![remote(
            "spotify:track:love",
            "Send My Love (To Your New Lover)",
            186,
        )];
        db.set_spotify_items(id, &entries, &index, "snap1", 7)
            .unwrap();
        let item = db.playlist_items(id).unwrap()[0].clone();
        assert!(item.suggested_track.is_some());
        db.dismiss_suggestion(item.id).unwrap();
        // Neither a rematch (library changed) nor a re-read asks again.
        db.rematch_spotify_items(&index).unwrap();
        assert!(db.playlist_items(id).unwrap()[0].suggested_track.is_none());
        db.set_spotify_items(id, &entries, &index, "snap2", 8)
            .unwrap();
        assert!(db.playlist_items(id).unwrap()[0].suggested_track.is_none());
        db.rematch_spotify_items(&index).unwrap();
        assert!(db.playlist_items(id).unwrap()[0].suggested_track.is_none());
    }

    #[test]
    fn added_dates_survive_syncs_without_them() {
        let mut db = Database::open_in_memory().unwrap();
        let aliases = Aliases::default();
        let index = MatchIndex::new(Vec::new(), &aliases);
        let id = db.create_playlist("Old", 1).unwrap();
        db.link_playlist(id, "sp3", "s0", None).unwrap();
        let dated = |uri: &str, added: Option<i64>| RemoteEntry {
            added,
            ..remote(uri, "Song", 100)
        };
        let added = |db: &Database| -> Vec<Option<i64>> {
            db.playlist_items(id)
                .unwrap()
                .iter()
                .map(|i| i.added)
                .collect()
        };
        db.set_spotify_items(
            id,
            &[
                dated("spotify:track:a", Some(10)),
                dated("spotify:track:a", Some(20)),
            ],
            &index,
            "s1",
            2,
        )
        .unwrap();
        assert_eq!(added(&db), [Some(10), Some(20)]);
        // Spotify gives no dates now: the ones from before stay, each
        // copy its own; Spotify's own date wins when it has one.
        db.set_spotify_items(
            id,
            &[
                dated("spotify:track:a", None),
                dated("spotify:track:a", Some(30)),
            ],
            &index,
            "s2",
            3,
        )
        .unwrap();
        assert_eq!(added(&db), [Some(10), Some(30)]);
    }

    #[test]
    fn library_only_entries_keep_their_place() {
        let mut db = Database::open_in_memory().unwrap();
        db.upsert_tracks(&[file("/m/25/1.flac", "25", "Hello", 1)], 1)
            .unwrap();
        rebuild(&mut db);
        let track = db.all_tracks().unwrap()[0].id;
        let aliases = Aliases::default();
        let index = MatchIndex::new(Vec::new(), &aliases);

        // A local playlist published to Spotify: a, [Hello], b.
        let id = db.create_playlist("Mixed", 1).unwrap();
        db.link_playlist(id, "sp2", "s0", None).unwrap();
        let a = remote("spotify:track:a", "A", 100);
        let b = remote("spotify:track:b", "B", 100);
        db.set_spotify_items(id, &[a.clone(), b.clone()], &index, "s1", 2)
            .unwrap();
        db.add_to_playlist(id, &[track], Some(1), 3).unwrap();
        assert_eq!(
            db.remote_position(db.playlist_items(id).unwrap()[2].id)
                .unwrap(),
            Some(1)
        );

        // Someone added c at the front on their phone.
        let c = remote("spotify:track:c", "C", 100);
        db.set_spotify_items(id, &[c, a, b], &index, "s2", 4)
            .unwrap();
        let order: Vec<Option<String>> = db
            .playlist_items(id)
            .unwrap()
            .into_iter()
            .map(|i| i.spotify_uri.or(i.title))
            .collect();
        assert_eq!(
            order,
            [
                Some("spotify:track:c".into()),
                Some("spotify:track:a".into()),
                Some("Hello".into()),
                Some("spotify:track:b".into()),
            ]
        );
        assert_eq!(db.items_without_uri(id).unwrap().len(), 1);

        // Unlinking keeps the library song and the Spotify ones.
        let before = states(&db, id);
        assert_eq!((&*before[0].1, &*before[2].1), ("spotify_only", "local"));
        db.unlink_playlist(id).unwrap();
        let playlist = db.playlist(id).unwrap().unwrap();
        assert_eq!(playlist.spotify_id, None);
        assert_eq!(states(&db, id), before);
        // Entries an earlier version left unplayable play again; an episode
        // still can't.
        db.conn
            .execute_batch(
                "UPDATE playlist_item SET match_state = 'unavailable'
                 WHERE spotify_uri IS NOT NULL;
                 INSERT INTO playlist_item (playlist_id, position, spotify_uri, match_state)
                 SELECT id, 9, 'spotify:episode:e', 'unavailable' FROM playlist;",
            )
            .unwrap();
        assert_eq!(db.rematch_spotify_items(&index).unwrap(), 3);
        assert_eq!(states(&db, id)[..4], before);
        assert_eq!(states(&db, id)[4].1, "unavailable");
    }

    #[test]
    fn a_new_album_takes_over_spotify_entries() {
        let mut db = Database::open_in_memory().unwrap();
        let aliases = Aliases::default();
        let id = db.upsert_spotify_playlist(&info("sp3"), 1).unwrap();
        let empty = MatchIndex::new(Vec::new(), &aliases);
        db.set_spotify_items(
            id,
            &[remote("spotify:track:h", "Hello", 180)],
            &empty,
            "s",
            2,
        )
        .unwrap();
        assert_eq!(states(&db, id)[0].1, "spotify_only");

        db.upsert_tracks(&[file("/m/25/1.flac", "25", "Hello", 1)], 3)
            .unwrap();
        rebuild(&mut db);
        let index = MatchIndex::new(db.match_tracks().unwrap(), &aliases);
        assert_eq!(db.rematch_spotify_items(&index).unwrap(), 1);
        assert_eq!(
            states(&db, id)[0],
            (Some("spotify:track:h".into()), "matched".into(), true)
        );
        // Matched again with nothing changed (every start): nothing is
        // written.
        let writes = db.conn.total_changes();
        assert_eq!(db.rematch_spotify_items(&index).unwrap(), 0);
        assert_eq!(db.conn.total_changes(), writes);
        // Deleting the playlist on Spotify deletes the mirror.
        db.forget_spotify_playlists(&[]).unwrap();
        assert!(db.playlist(id).unwrap().is_none());
    }

    #[test]
    fn a_playlist_read_without_a_change_keeps_its_time() {
        let mut db = Database::open_in_memory().unwrap();
        let index = MatchIndex::new(Vec::new(), &Aliases::default());
        let id = db.create_playlist("Published", 1).unwrap();
        db.link_playlist(id, "sp1", "s0", None).unwrap();
        let (a, b) = (
            remote("spotify:track:a", "A", 100),
            remote("spotify:track:b", "B", 100),
        );
        let mut read = |entries: &[RemoteEntry], now: i64| -> i64 {
            db.set_spotify_items(id, entries, &index, "s1", now)
                .unwrap();
            db.conn
                .query_row("SELECT modified FROM playlist", [], |row| row.get(0))
                .unwrap()
        };
        assert_eq!(read(&[a.clone(), b.clone()], 5), 5);
        assert_eq!(read(&[a.clone(), b.clone()], 6), 5);
        assert_eq!(read(&[b.clone(), a.clone()], 7), 7);
        // Nor is the place of a song Spotify has removed.
        let gone = RemoteEntry {
            uri: None,
            image_url: None,
            track: None,
            added: None,
        };
        assert_eq!(read(&[b, gone, a], 8), 7);
    }

    #[test]
    fn a_choice_goes_with_its_file() {
        let mut db = Database::open_in_memory().unwrap();
        db.upsert_tracks(&[file("/m/25/1.flac", "25", "Hello", 1)], 1)
            .unwrap();
        rebuild(&mut db);
        let track = db.match_tracks().unwrap()[0].track_id;
        let empty = MatchIndex::new(Vec::new(), &Aliases::default());
        let id = db.upsert_spotify_playlist(&info("sp1"), 1).unwrap();
        let entries = [remote("spotify:track:h", "Another Title", 180)];
        db.set_spotify_items(id, &entries, &empty, "s", 2).unwrap();
        let item = db.playlist_items(id).unwrap()[0].id;
        db.choose_local_match(item, Some(track)).unwrap();
        assert!(choice_times(&db, id)[0].is_some());
        db.delete_tracks(&["/m/25/1.flac".into()]).unwrap();
        db.rematch_spotify_items(&empty).unwrap();
        assert_eq!(states(&db, id)[0].1, "spotify_only");
        assert_eq!(choice_times(&db, id), [None]);
    }

    #[test]
    fn refused_playlists_stay_hidden() {
        let mut db = Database::open_in_memory().unwrap();
        let mut theirs = info("sp5");
        theirs.editable = false;
        let id = db.upsert_spotify_playlist(&theirs, 1).unwrap();
        assert!(db.playlist(id).unwrap().unwrap().readable);
        db.mark_unreadable(id, "s1").unwrap();
        db.upsert_spotify_playlist(&theirs, 2).unwrap();
        assert!(!db.playlist(id).unwrap().unwrap().readable);
        // Made collaborative: readable again.
        theirs.editable = true;
        db.upsert_spotify_playlist(&theirs, 3).unwrap();
        assert!(db.playlist(id).unwrap().unwrap().readable);
    }

    #[test]
    fn streamed_songs_go_into_the_history() {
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
                duration_ms: 1000,
                ..StreamInfo::default()
            })
            .unwrap();
        db.add_history(local, 10).unwrap();
        db.add_history(stream, 11).unwrap();
        // Neither a library song nor a streamed one (a device's stand-in).
        db.add_history(-987_654, 12).unwrap();
        db.add_history(987_654, 13).unwrap();
        assert_eq!(db.history(10).unwrap(), [local, stream]);
        assert_eq!(db.tracks(&[stream]).unwrap().len(), 1);
        // A removed library song leaves the history.
        db.delete_tracks(&[std::path::PathBuf::from("/m/A/B/01.flac")])
            .unwrap();
        assert_eq!(db.history(10).unwrap(), [stream]);
    }

    #[test]
    fn playlists_containing_a_song_as_itself_or_on_spotify() {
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
        let id = |db: &Database, title: &str| -> i64 {
            db.conn
                .query_row(
                    "SELECT t.id FROM track t WHERE t.title = ?1",
                    [title],
                    |row| row.get(0),
                )
                .unwrap()
        };
        let (one, two) = (id(&db, "One"), id(&db, "Two"));
        // "One" is spotify:track:one for sure; "Two" only likely.
        for (track, uri, confidence) in [
            (one, "spotify:track:one", Confidence::Sure),
            (two, "spotify:track:two", Confidence::Likely),
        ] {
            db.set_spotify_version(
                track,
                &SpotifyVersion {
                    uri: Some(uri.into()),
                    confidence: Some(confidence),
                    title: None,
                    artist: None,
                    checked: 1,
                },
            )
            .unwrap();
        }
        let mine = db.create_playlist("Mine", 1).unwrap();
        let theirs = db.create_playlist("Theirs", 1).unwrap();
        let other = db.create_playlist("Other", 1).unwrap();
        db.add_to_playlist(mine, &[one], None, 1).unwrap();
        for (playlist, uri) in [(theirs, "spotify:track:one"), (other, "spotify:track:two")] {
            db.conn
                .execute(
                    "INSERT INTO playlist_item (playlist_id, position, spotify_uri, match_state)
                     VALUES (?1, 0, ?2, 'spotify_only')",
                    params![playlist, uri],
                )
                .unwrap();
        }
        let mut found = db.playlists_containing(one, None).unwrap();
        found.sort_unstable();
        assert_eq!(found, [mine, theirs]);
        // Only a likely match: the Spotify entry may be another version.
        assert!(db.playlists_containing(two, None).unwrap().is_empty());
        assert!(db.in_a_playlist(one, None).unwrap());
        assert!(!db.in_a_playlist(two, None).unwrap());
        assert!(db.in_a_playlist(0, Some("spotify:track:two")).unwrap());
        // The streamed song finds the library song's playlist too.
        let stream = db
            .stream_track_id(&StreamInfo {
                uri: "spotify:track:one".into(),
                title: "One".into(),
                duration_ms: 1000,
                ..StreamInfo::default()
            })
            .unwrap();
        let mut found = db.playlists_containing(stream, None).unwrap();
        found.sort_unstable();
        assert_eq!(found, [mine, theirs]);
        // The entries themselves, to remove them.
        let entries = db.song_entries(one, None).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
            [mine, theirs]
        );
        for (playlist, entry) in entries {
            db.remove_playlist_item(playlist, entry, 2).unwrap();
        }
        assert!(db.playlists_containing(one, None).unwrap().is_empty());
        // A device's song, known by its URI only.
        assert_eq!(
            db.playlists_containing(0, Some("spotify:track:two"))
                .unwrap(),
            [other]
        );
    }

    #[test]
    fn spotify_songs_get_negative_track_ids() {
        let mut db = Database::open_in_memory().unwrap();
        let info = StreamInfo {
            uri: "spotify:track:x".into(),
            title: "Talk to you".into(),
            artist: Some("YEONJUN".into()),
            artists: Vec::new(),
            album: Some("NO LABELS".into()),
            duration_ms: 150_000,
            isrc: None,
            image_url: Some("https://i/x".into()),
        };
        let id = db.stream_track_id(&info).unwrap();
        assert!(id < 0);
        assert_eq!(db.stream_track_id(&info).unwrap(), id);
        let track = db.tracks(&[id]).unwrap().remove(&id).unwrap();
        assert_eq!(track.record.tags.title.as_deref(), Some("Talk to you"));
        assert_eq!(track.record.tags.format, "Spotify");
        assert_eq!(
            db.stream_uri(id).unwrap().as_deref(),
            Some("spotify:track:x")
        );
        assert_eq!(
            db.stream_covers(&[id]).unwrap(),
            [(id, "https://i/x".into())]
        );
        assert_eq!(
            track.record.cover_key,
            Some(crate::library::covers::cover_key('s', b"https://i/x"))
        );
        // An image known only from a playlist entry counts too.
        let mut late = info.clone();
        late.uri = "spotify:track:late".into();
        late.image_url = None;
        let late_id = db.stream_track_id(&late).unwrap();
        assert!(db.stream_covers(&[late_id]).unwrap().is_empty());
        let playlist = db.create_playlist("P", 1).unwrap();
        db.conn
            .execute(
                "INSERT INTO playlist_item (playlist_id, position, spotify_uri, match_state, image_url)
                 VALUES (?1, 0, 'spotify:track:late', 'spotify_only', 'https://i/late')",
                [playlist],
            )
            .unwrap();
        assert_eq!(
            db.stream_covers(&[late_id]).unwrap(),
            [(late_id, "https://i/late".into())]
        );
    }

    #[test]
    fn spotify_songs_only_looked_at_are_forgotten() {
        use crate::queue::{Origin, QueueSnapshot, RepeatMode, SnapshotItem};
        let mut db = Database::open_in_memory().unwrap();
        let mut song = |uri: &str| {
            db.stream_track_id(&StreamInfo {
                uri: uri.into(),
                title: uri.into(),
                ..StreamInfo::default()
            })
            .unwrap()
        };
        let (queued, recent, logged) = (song("queued"), song("recent"), song("logged"));
        let popular = song("popular");
        song("looked at");
        db.store_deezer_spotify_match(1, "popular", 1).unwrap();
        db.save_queue(&QueueSnapshot {
            items: vec![SnapshotItem {
                track_id: queued,
                origin: Origin::Context,
                unshuffled_position: None,
            }],
            current: None,
            position_ms: 0,
            shuffle: false,
            repeat: RepeatMode::Off,
            context_album: None,
        })
        .unwrap();
        db.add_history(recent, 1).unwrap();
        db.log_play(logged, 1, 1).unwrap();
        assert_eq!(db.forget_unused_streams().unwrap(), 1);
        let kept = [queued, recent, logged, popular];
        assert_eq!(db.tracks(&kept).unwrap().len(), 4);
        assert_eq!(db.stream_track_for_uri("looked at").unwrap(), None);
    }

    #[test]
    fn songs_of_a_playlist_to_stream_are_written_once() {
        let mut db = Database::open_in_memory().unwrap();
        let index = MatchIndex::new(Vec::new(), &Aliases::default());
        let id = db.upsert_spotify_playlist(&info("sp1"), 1).unwrap();
        let mut episode = remote("spotify:episode:e", "E", 100);
        episode.track = None;
        let entries = [
            remote("spotify:track:a", "A", 100),
            episode,
            remote("spotify:track:b", "B", 100),
        ];
        db.set_spotify_items(id, &entries, &index, "s", 2).unwrap();
        let items: Vec<i64> = db
            .playlist_items(id)
            .unwrap()
            .iter()
            .map(|i| i.id)
            .collect();
        let streams = db.stream_tracks_for_items(&items).unwrap();
        assert_eq!(streams.len(), 2);
        let uri = db.stream_uri(streams[&items[2]]).unwrap();
        assert_eq!(uri.as_deref(), Some("spotify:track:b"));
        // Played again: the same songs, and nothing to write.
        let writes = db.conn.total_changes();
        assert_eq!(db.stream_tracks_for_items(&items).unwrap(), streams);
        assert_eq!(db.conn.total_changes(), writes);
        // What Spotify changed is.
        let changed = StreamInfo {
            uri: "spotify:track:b".into(),
            title: "B (Remastered)".into(),
            ..StreamInfo::default()
        };
        assert_eq!(
            db.stream_track_ids(&[changed]).unwrap(),
            [streams[&items[2]]]
        );
        let song = db.stream_track(streams[&items[2]]).unwrap().unwrap();
        assert_eq!(song.record.tags.title.as_deref(), Some("B (Remastered)"));
    }

    #[test]
    fn an_artist_with_a_comma_stays_whole() {
        let mut db = Database::open_in_memory().unwrap();
        let id = db
            .stream_track_id(&StreamInfo {
                uri: "spotify:track:x".into(),
                title: "EARFQUAKE".into(),
                artist: Some("Tyler, The Creator".into()),
                artists: vec!["Tyler, The Creator".into()],
                duration_ms: 190_000,
                ..Default::default()
            })
            .unwrap();
        let track = db.stream_track(id).unwrap().unwrap();
        assert_eq!(track.album_artist.as_deref(), Some("Tyler, The Creator"));
    }

    /// Reading a playlist brings the lists of its songs: to what was kept of
    /// them with only the joined text, and to their plays. A local
    /// playlist's older list doesn't undo it.
    #[test]
    fn a_playlists_artists_reach_its_songs_and_their_plays() {
        let mut db = Database::open_in_memory().unwrap();
        let credit = "Kali Uchis, Tyler, The Creator";
        let wrong = ["Kali Uchis", "Tyler", "The Creator"].map(str::to_owned);
        let song = db
            .stream_track_id(&StreamInfo {
                uri: "spotify:track:a".into(),
                title: "A".into(),
                artist: Some(credit.into()),
                artists: wrong.to_vec(),
                duration_ms: 1000,
                ..StreamInfo::default()
            })
            .unwrap();
        db.log_play(song, 1, 1000).unwrap();
        let local = db.create_playlist("Mine", 1).unwrap();
        let added = db.add_to_playlist(local, &[song], None, 1).unwrap();

        let id = db.upsert_spotify_playlist(&info("p"), 1).unwrap();
        let mut entry = remote("spotify:track:a", "A", 1);
        let artists = vec!["Kali Uchis".to_owned(), "Tyler, The Creator".to_owned()];
        entry.track.as_mut().unwrap().artists = artists.clone();
        let index = MatchIndex::new(Vec::new(), &Aliases::default());
        db.set_spotify_items(id, &[entry], &index, "s", 2).unwrap();
        assert_eq!(db.play_log(0, 9).unwrap()[0].artists, artists);

        db.stream_tracks_for_items(&added).unwrap();
        let track = db.stream_track(song).unwrap().unwrap();
        assert_eq!(track.record.tags.artists, artists);
        assert_eq!(db.play_log(0, 9).unwrap()[0].artists, artists);
    }

    #[test]
    fn spotify_songs_go_into_local_playlists() {
        let mut db = Database::open_in_memory().unwrap();
        let stream = db
            .stream_track_id(&StreamInfo {
                uri: "spotify:track:s".into(),
                title: "Only There".into(),
                duration_ms: 1000,
                ..StreamInfo::default()
            })
            .unwrap();
        let id = db.create_playlist("Mixed", 1).unwrap();
        let added = db.add_to_playlist(id, &[stream], None, 2).unwrap();
        assert_eq!(added.len(), 1);
        let items = db.playlist_items(id).unwrap();
        assert_eq!(items[0].spotify_uri.as_deref(), Some("spotify:track:s"));
        assert_eq!(items[0].match_state, "spotify_only");
        assert!(items[0].track.is_none());
        assert_eq!(db.remote_position(added[0]).unwrap(), Some(0));
    }

    /// A queue of files and Spotify songs, saved: all the files came first.
    #[test]
    fn songs_of_both_kinds_keep_their_order_in_a_playlist() {
        let mut db = Database::open_in_memory().unwrap();
        let files = [
            file("/m/1.flac", "Album", "One", 1),
            file("/m/2.flac", "Album", "Two", 2),
        ];
        db.upsert_tracks(&files, 1).unwrap();
        let tracks = db.all_tracks().unwrap();
        let (one, two) = (tracks[0].id, tracks[1].id);
        let mut stream = |title: &str| {
            db.stream_track_id(&StreamInfo {
                uri: format!("spotify:track:{title}"),
                title: title.into(),
                duration_ms: 1000,
                ..StreamInfo::default()
            })
            .unwrap()
        };
        let (three, four) = (stream("Three"), stream("Four"));
        let id = db.create_playlist("Mixed", 1).unwrap();
        let songs = [one, three, two, four];
        let added = db.add_to_playlist(id, &songs, None, 2).unwrap();
        let items = db.playlist_items(id).unwrap();
        let titles: Vec<_> = items.iter().filter_map(|i| i.title.as_deref()).collect();
        assert_eq!(titles, ["One", "Three", "Two", "Four"]);
        assert_eq!(added, [items[1].id, items[3].id]);
    }

    #[test]
    fn a_song_is_liked_once_and_at_the_top() {
        let mut db = Database::open_in_memory().unwrap();
        db.upsert_tracks(&[file("/m/ok/01.flac", "OK Computer", "Airbag", 1)], 1)
            .unwrap();
        rebuild(&mut db);
        let id = db.upsert_spotify_playlist(&info(LIKED_SONGS), 1).unwrap();
        let stream = |db: &mut Database, uri: &str| {
            let info = StreamInfo {
                uri: uri.into(),
                title: uri.into(),
                artist: None,
                artists: Vec::new(),
                album: None,
                duration_ms: 1000,
                isrc: None,
                image_url: None,
            };
            db.stream_track_id(&info).unwrap()
        };
        let a = stream(&mut db, "spotify:track:a");
        let b = stream(&mut db, "spotify:track:b");
        assert_eq!(db.like_songs(id, &[a], 2).unwrap().len(), 1);
        assert_eq!(db.like_songs(id, &[b, a, b], 3).unwrap().len(), 1);
        assert_eq!(
            db.spotify_uris(id).unwrap(),
            ["spotify:track:b", "spotify:track:a"]
        );

        // A library song removed again while Spotify was searched for it: it
        // isn't liked there.
        let track = db.match_tracks().unwrap()[0].track_id;
        db.like_songs(id, &[track], 4).unwrap();
        let (item, _) = db.items_without_uri(id).unwrap()[0];
        db.remove_playlist_items(id, &[item], 4).unwrap();
        let found = db.set_liked_uri(id, item, "spotify:track:d", false, 4);
        assert!(!found.unwrap());

        // One that turns out to be one of them.
        for (uri, new) in [("spotify:track:a", false), ("spotify:track:c", true)] {
            db.like_songs(id, &[track], 4).unwrap();
            let (item, _) = db.items_without_uri(id).unwrap()[0];
            assert_eq!(db.set_liked_uri(id, item, uri, false, 5).unwrap(), new);
            assert!(db.items_without_uri(id).unwrap().is_empty());
        }
        assert_eq!(db.spotify_uris(id).unwrap().len(), 3);
    }

    #[test]
    fn the_outbox_keeps_order() {
        let mut db = Database::open_in_memory().unwrap();
        let id = db.upsert_spotify_playlist(&info("sp4"), 1).unwrap();
        db.queue_spotify_op(id, r#"{"op":"rename","name":"New"}"#, 2)
            .unwrap();
        db.queue_spotify_op(id, r#"{"op":"move"}"#, 3).unwrap();
        // A waiting rename keeps the new name.
        db.rename_playlist(id, "New", 2).unwrap();
        db.upsert_spotify_playlist(&info("sp4"), 4).unwrap();
        let playlist = db.playlist(id).unwrap().unwrap();
        assert_eq!(
            (playlist.name.as_str(), playlist.pending_changes),
            ("New", 2)
        );
        let ops = db.spotify_ops(id).unwrap();
        assert!(ops[0].1.contains("rename"));
        db.remove_spotify_op(ops[0].0).unwrap();
        assert_eq!(db.playlists_with_ops().unwrap(), [id]);
    }

    #[test]
    fn a_listed_playlist_is_indexed_only_for_a_new_name() {
        let mut db = Database::open_in_memory().unwrap();
        let id = db.upsert_spotify_playlist(&info("sp1"), 1).unwrap();
        let writes = db.conn.total_changes();
        db.upsert_spotify_playlist(&info("sp1"), 2).unwrap();
        assert_eq!(db.conn.total_changes(), writes + 1);
        let mut renamed = info("sp1");
        renamed.name = "Evening".into();
        db.upsert_spotify_playlist(&renamed, 3).unwrap();
        assert_eq!(db.search("evening", 5).unwrap().playlists, [id]);
        assert!(db.search("spotify", 5).unwrap().playlists.is_empty());
    }

    #[test]
    fn an_accepted_suggestion_survives_a_reread() {
        let mut db = Database::open_in_memory().unwrap();
        db.upsert_tracks(&[file("/m/25/2.flac", "25", "Send My Love", 2)], 1)
            .unwrap();
        rebuild(&mut db);
        let aliases = Aliases::default();
        let index = MatchIndex::new(db.match_tracks().unwrap(), &aliases);
        let track = db.match_tracks().unwrap()[0].track_id;
        let id = db.create_playlist("Mine", 5).unwrap();
        db.add_to_playlist(id, &[track], None, 5).unwrap();
        db.link_playlist(id, "sp1", "snap1", Some("Max")).unwrap();
        // Spotify's version is 6 s longer: matching alone only suggests it,
        // but the user accepted it.
        let item = db.playlist_items(id).unwrap()[0].id;
        db.set_item_spotify(item, "spotify:track:love", true)
            .unwrap();
        let entries = vec![remote(
            "spotify:track:love",
            "Send My Love (To Your New Lover)",
            186,
        )];
        db.set_spotify_items(id, &entries, &index, "snap2", 8)
            .unwrap();
        assert_eq!(
            states(&db, id),
            [(
                Some("spotify:track:love".into()),
                "user_matched".into(),
                true
            )]
        );
        // The same song in another playlist, found through that choice:
        // it counts as chosen there too.
        let other = db.create_playlist("Other", 9).unwrap();
        db.add_to_playlist(other, &[track], None, 9).unwrap();
        let item = db.playlist_items(other).unwrap()[0].id;
        db.set_item_spotify(item, "spotify:track:love", false)
            .unwrap();
        assert_eq!(
            db.playlist_items(other).unwrap()[0].match_state,
            "user_matched"
        );
        let chosen_at = choice_times(&db, id);
        assert!(chosen_at[0].is_some());
        assert_eq!(choice_times(&db, other), chosen_at);
    }

    /// The phone's Spotify plays come without a length: played here, the
    /// song had 0:00 and no progress bar, every time.
    #[test]
    fn a_streamed_song_learns_its_length_once() {
        let mut db = Database::open_in_memory().unwrap();
        let info = StreamInfo {
            uri: "spotify:track:j".into(),
            title: "Jóga".into(),
            ..StreamInfo::default()
        };
        let id = db.stream_track_id(&info).unwrap();
        let length = |db: &Database| {
            db.stream_track(id)
                .unwrap()
                .unwrap()
                .record
                .tags
                .duration_ms
        };
        assert_eq!(length(&db), 0);
        assert_eq!(
            db.set_stream_duration("spotify:track:j", 305_000).unwrap(),
            Some(id)
        );
        assert_eq!(length(&db), 305_000);
        // Spotify's own length isn't overwritten.
        db.set_stream_duration("spotify:track:j", 1).unwrap();
        assert_eq!(length(&db), 305_000);
        assert_eq!(db.set_stream_duration("spotify:track:x", 1).unwrap(), None);
    }

    /// A song is removed here while the playlist is being read: what was
    /// read is older than the change.
    #[test]
    fn a_waiting_change_isnt_undone_by_what_was_read_before_it() {
        let mut db = Database::open_in_memory().unwrap();
        let index = MatchIndex::new(Vec::new(), &Aliases::default());
        let id = db.upsert_spotify_playlist(&info("sp1"), 1).unwrap();
        let before = [
            remote("spotify:track:a", "A", 100),
            remote("spotify:track:b", "B", 100),
        ];
        db.set_spotify_items(id, &before, &index, "snap1", 2)
            .unwrap();
        let item = db.playlist_items(id).unwrap()[0].id;
        db.remove_playlist_item(id, item, 3).unwrap();
        db.queue_spotify_op(id, "{}", 3).unwrap();
        // The answer, asked for before the change.
        db.set_spotify_items(id, &before, &index, "snap2", 4)
            .unwrap();
        assert_eq!(db.spotify_ops(id).unwrap().len(), 1);
        assert_eq!(db.playlist_items(id).unwrap().len(), 1);
    }

    /// After a change was sent, the songs are in place and aren't stored
    /// anew: their artists were missing for good.
    #[test]
    fn a_playlist_compared_after_a_change_gets_the_artists() {
        let mut db = Database::open_in_memory().unwrap();
        let index = MatchIndex::new(Vec::new(), &Aliases::default());
        let id = db.upsert_spotify_playlist(&info("sp1"), 1).unwrap();
        let mut entry = remote("spotify:track:a", "A", 100);
        let artists = vec!["Kali Uchis".to_owned(), "Tyler, The Creator".to_owned()];
        entry.track.as_mut().unwrap().artists = artists.clone();
        db.set_spotify_items(id, &[entry.clone()], &index, "s", 2)
            .unwrap();
        db.conn
            .execute("UPDATE playlist_item SET artists = NULL", [])
            .unwrap();
        db.stream_track_id(&StreamInfo {
            uri: "spotify:track:a".into(),
            title: "A".into(),
            artist: Some(artists.join(", ")),
            ..StreamInfo::default()
        })
        .unwrap();
        db.add_details(id, &[entry]).unwrap();
        for table in ["playlist_item", "stream_track"] {
            let list: Option<String> = db
                .conn
                .query_row(&format!("SELECT artists FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(list, listed(&artists), "{table}");
        }
    }

    #[test]
    fn an_entry_without_an_isrc_gets_spotifys() {
        let mut db = Database::open_in_memory().unwrap();
        let index = MatchIndex::new(Vec::new(), &Aliases::default());
        let id = db.upsert_spotify_playlist(&info("sp1"), 1).unwrap();
        let entry = |isrc: Option<&str>| {
            let mut entry = remote("spotify:track:a", "A", 100);
            entry.track.as_mut().unwrap().isrc = isrc.map(str::to_owned);
            entry
        };
        let isrc = |db: &Database| -> Option<String> {
            db.conn
                .query_row("SELECT isrc FROM playlist_item", [], |row| row.get(0))
                .unwrap()
        };
        db.set_spotify_items(id, &[entry(None)], &index, "snap", 2)
            .unwrap();
        assert_eq!(isrc(&db), None);
        db.add_details(id, &[entry(Some("GB1"))]).unwrap();
        assert_eq!(isrc(&db).as_deref(), Some("GB1"));
        // One that's there stays.
        db.add_details(id, &[entry(Some("GB2"))]).unwrap();
        assert_eq!(isrc(&db).as_deref(), Some("GB1"));
    }
}
