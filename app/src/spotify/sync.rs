//! Spotify playlists both ways (CONCEPT.md §9.5, §9.6): reading them into
//! the database, sending local edits through the outbox, finding library
//! songs on Spotify, and publishing local playlists.
//!
//! One job runs at a time; requests made meanwhile are merged into the
//! next run.

use std::collections::HashMap;
use std::time::Duration;

use adw::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::glib;
use gtk::subclass::prelude::*;
use jewelcase_core::db::{
    Database, GONE, LIKED_SONGS, LinkedPlaylist, RemoteEntry, SpotifyPlaylistInfo, SpotifyVersion,
    Track,
};
use jewelcase_core::matching::{self, Confidence, LocalTrack, RemoteTrack};
use jewelcase_spotify::{Client, Error, PlaylistEntry};
use serde_json::{Value, json};

use super::Spotify;
use crate::application::JewelcaseApplication;
use crate::metadata::now;

/// Local edits wait this long after the last one, so several edits in a
/// row (drags, removes, a bulk add) go out together, and a playlist is
/// rarely locked while it's being changed.
const FLUSH_DELAY: Duration = Duration::from_secs(4);
/// A playlist just created on Spotify may not be in Spotify's list yet.
const NEW_PLAYLIST_GRACE: Duration = Duration::from_secs(600);
/// After a network error, waiting changes are tried again this much later.
const RETRY_DELAY_S: u32 = 60;
/// "Not on Spotify" is believed for this long, then searched again.
const NOT_FOUND_TTL_S: i64 = 30 * 24 * 3600;
/// Pause between searches, to stay below Spotify's rate limit.
const SEARCH_PAUSE: Duration = Duration::from_millis(250);
/// A search waits this long at most when Spotify asks to wait.
const MAX_SEARCH_WAIT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct SyncState {
    running: bool,
    /// Requests for the next run.
    full: bool,
    flush: bool,
    playlists: Vec<i64>,
    /// Playlists whose library songs need their Spotify versions, and
    /// whether to say when some aren't on Spotify.
    resolve: Vec<(i64, bool)>,
    flush_timer: Option<glib::SourceId>,
    /// The waiting changes / a full sync / these playlists' searches are to
    /// be tried again (one retry each, not one per failure).
    flush_retry: Retry,
    full_retry: Retry,
    resolve_retry: std::collections::HashSet<i64>,
    /// Playlists whose changes wait until the user is done (reordering).
    held: std::collections::HashSet<i64>,
    /// Local playlists being created on Spotify ("Create on Spotify").
    publishing: std::collections::HashSet<i64>,
    /// Creations waiting for their turn: (playlist, entries found).
    create: Vec<Creation>,
    /// Spotify playlists created in this session, and when.
    created: Vec<(String, std::time::Instant)>,
    /// Playlists to remove from the Spotify library: (playlist, keep it
    /// here as a local one).
    remove: Vec<(i64, bool)>,
    /// Spotify playlists removed in this session, and when: Spotify's
    /// list may still show them for a moment.
    removed: Vec<(String, std::time::Instant)>,
}

impl SyncState {
    /// The login is gone, or another account's: what was asked for with it
    /// doesn't run with the next one.
    fn forget_requests(&mut self) {
        self.full = false;
        self.flush = false;
        self.playlists.clear();
        self.resolve.clear();
        self.create.clear();
        self.remove.clear();
        self.publishing.clear();
    }
}

/// A retry to come: its timer, and when it's due.
#[derive(Default)]
struct Retry(Option<(glib::SourceId, std::time::Instant)>);

impl Retry {
    /// Runs `retry` in `delay_s` seconds, unless one is due sooner already
    /// (a block of hours doesn't hold up what is worth trying in a minute).
    fn set(&mut self, delay_s: u32, retry: impl FnOnce() + 'static) {
        let due = std::time::Instant::now() + std::time::Duration::from_secs(delay_s.into());
        if let Some((timer, before)) = self.0.take() {
            if before <= due {
                self.0 = Some((timer, before));
                return;
            }
            timer.remove();
        }
        self.0 = Some((glib::timeout_add_seconds_local_once(delay_s, retry), due));
    }

    /// Its timer ran: called first of all by the `retry` given to `set`.
    fn done(&mut self) {
        self.0 = None;
    }
}

/// "Create on Spotify", once the user said yes.
struct Creation {
    id: i64,
    name: String,
    /// Entry, Spotify URI, and whether the user chose it (a likely match
    /// ticked in the dialog), so a re-read keeps the library song.
    found: Vec<(i64, String, bool)>,
}

/// How long to wait before trying again: what Spotify asked for (it can be
/// hours after many searches), at least a minute.
fn retry_delay(err: &Error) -> u32 {
    match err {
        Error::RateLimited(wait) => (wait.as_secs().min(6 * 3600) as u32).max(RETRY_DELAY_S),
        _ => RETRY_DELAY_S,
    }
}

/// A change waiting in the outbox; positions are Spotify's (§9.6).
///
/// Positions only hold for the snapshot they were made for, so adds and
/// moves also name the entry they follow: when the playlist changed
/// elsewhere meanwhile, that's where they go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Add {
        uris: Vec<String>,
        position: Option<u32>,
        /// The Spotify entry before it (`None`: at the start, or old ops).
        after: Option<String>,
        /// Sent, but the answer got lost (timeout, reset): checked before
        /// sending it again, so it isn't added twice.
        sent: bool,
    },
    /// Spotify removes every occurrence; `restore` puts the others back
    /// (URI and final position, ascending).
    Remove {
        uris: Vec<String>,
        restore: Vec<(String, u32)>,
    },
    Move {
        start: u32,
        before: u32,
        length: u32,
        /// The song moved and the entry it follows afterwards (`None`: at
        /// the start).
        uri: Option<String>,
        after: Option<String>,
    },
    Rename {
        name: String,
    },
    Replace {
        uris: Vec<String>,
    },
    /// A new cover (a key in the cover cache).
    Cover {
        key: String,
    },
}

/// Spotify takes covers up to 256 KB of base64: JPEGs up to this size.
const MAX_COVER_BYTES: usize = 190_000;

/// What to do with a change, given what Spotify has now.
enum Placed {
    Send(Op),
    /// Nothing to send: it's there already, or its song is gone.
    Done,
}

impl Op {
    /// Adds `uris` at `position` of `current`, the Spotify entries as they
    /// are with the addition.
    pub fn add(uris: Vec<String>, position: Option<u32>, current: &[String]) -> Self {
        let after = position
            .and_then(|p| p.checked_sub(1))
            .and_then(|p| current.get(p as usize).cloned());
        Self::Add {
            uris,
            position,
            after,
            sent: false,
        }
    }

    /// A song for Liked Songs, which have no places to choose.
    pub fn like(uri: String) -> Self {
        Self::add(vec![uri], None, &[])
    }

    /// The entry at `start` moved to `end`; `current` is the Spotify
    /// entries after the move.
    pub fn moved(start: u32, end: u32, current: &[String]) -> Self {
        Self::Move {
            start,
            // Spotify counts the place before the move.
            before: if end > start { end + 1 } else { end },
            length: 1,
            uri: current.get(end as usize).cloned(),
            after: end
                .checked_sub(1)
                .and_then(|p| current.get(p as usize).cloned()),
        }
    }

    pub fn to_json(&self) -> String {
        match self {
            Self::Add {
                uris,
                position,
                after,
                sent,
            } => {
                json!({"op": "add", "uris": uris, "position": position, "after": after, "sent": sent})
            }
            Self::Remove { uris, restore } => {
                json!({"op": "remove", "uris": uris, "restore": restore})
            }
            Self::Move {
                start,
                before,
                length,
                uri,
                after,
            } => json!({
                "op": "move", "start": start, "before": before, "length": length,
                "uri": uri, "after": after,
            }),
            Self::Rename { name } => json!({"op": "rename", "name": name}),
            Self::Replace { uris } => json!({"op": "replace", "uris": uris}),
            Self::Cover { key } => json!({"op": "cover", "key": key}),
        }
        .to_string()
    }

    fn parse(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        let uris = || -> Vec<String> {
            value["uris"]
                .as_array()
                .map(|uris| {
                    uris.iter()
                        .filter_map(|u| u.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let number = |key: &str| value[key].as_u64().map(|n| n as u32);
        let text = |key: &str| value[key].as_str().map(str::to_owned);
        Some(match value["op"].as_str()? {
            "add" => Self::Add {
                uris: uris(),
                position: number("position"),
                after: text("after"),
                sent: value["sent"].as_bool().unwrap_or(false),
            },
            "remove" => Self::Remove {
                uris: uris(),
                restore: value["restore"]
                    .as_array()
                    .map(|list| {
                        list.iter()
                            .filter_map(|pair| {
                                Some((pair[0].as_str()?.to_owned(), pair[1].as_u64()? as u32))
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            "move" => Self::Move {
                start: number("start")?,
                before: number("before")?,
                length: number("length").unwrap_or(1),
                uri: text("uri"),
                after: text("after"),
            },
            "rename" => Self::Rename {
                name: value["name"].as_str()?.to_owned(),
            },
            "replace" => Self::Replace { uris: uris() },
            "cover" => Self::Cover {
                key: value["key"].as_str()?.to_owned(),
            },
            _ => return None,
        })
    }

    /// Depends on where Spotify's entries are.
    fn is_positional(&self) -> bool {
        match self {
            Self::Add { position, .. } => position.is_some(),
            Self::Remove { restore, .. } => !restore.is_empty(),
            Self::Move { .. } => true,
            Self::Rename { .. } | Self::Replace { .. } | Self::Cover { .. } => false,
        }
    }

    /// The change for `current` (Spotify's entries now, which may differ
    /// from the snapshot the change was made for).
    fn place(self, current: &[String]) -> Placed {
        match self {
            Self::Add {
                uris,
                position,
                after,
                sent,
            } => {
                let at = locate(current, position, after.as_deref());
                let there = current.get(at..at + uris.len()) == Some(uris.as_slice())
                    || (position.is_none() && current.ends_with(&uris));
                if sent && there {
                    return Placed::Done;
                }
                Placed::Send(Self::Add {
                    uris,
                    position: position.map(|_| at as u32),
                    after,
                    sent: false,
                })
            }
            Self::Remove { uris, restore } => {
                // Spotify removes by URI; the copies put back go where
                // they fit now.
                let left = current.iter().filter(|u| !uris.contains(u)).count();
                let restore = restore
                    .into_iter()
                    .enumerate()
                    .map(|(i, (uri, p))| (uri, p.min((left + i) as u32)))
                    .collect();
                Placed::Send(Self::Remove { uris, restore })
            }
            Self::Move {
                start,
                before,
                length: 1,
                uri: Some(uri),
                after,
            } => {
                let Some(from) = nearest(current, &uri, start as usize) else {
                    // Removed elsewhere.
                    return Placed::Done;
                };
                let mut rest = current.to_vec();
                rest.remove(from);
                let wanted = if before > start { before - 1 } else { before } as usize;
                let to = match &after {
                    None => 0,
                    Some(after) => nearest(&rest, after, wanted.saturating_sub(1))
                        .map_or(wanted.min(rest.len()), |i| i + 1),
                };
                if to == from {
                    return Placed::Done;
                }
                Placed::Send(Self::Move {
                    start: from as u32,
                    before: if to > from { to + 1 } else { to } as u32,
                    length: 1,
                    uri: Some(uri),
                    after,
                })
            }
            op => Placed::Send(op),
        }
    }

    /// `current` as Spotify has it after this change.
    fn record(&self, current: &mut Vec<String>) {
        match self {
            Self::Add { uris, position, .. } => {
                let at = position.map_or(current.len(), |p| (p as usize).min(current.len()));
                current.splice(at..at, uris.iter().cloned());
            }
            Self::Remove { uris, restore } => {
                current.retain(|u| !uris.contains(u));
                for (uri, p) in restore {
                    let at = (*p as usize).min(current.len());
                    current.insert(at, uri.clone());
                }
            }
            Self::Move {
                start,
                before,
                length,
                ..
            } => {
                let (start, length) = (*start as usize, *length as usize);
                if start + length > current.len() {
                    return;
                }
                let moved: Vec<String> = current.drain(start..start + length).collect();
                let before = *before as usize;
                let at = if before > start {
                    before - length
                } else {
                    before
                };
                let at = at.min(current.len());
                current.splice(at..at, moved);
            }
            Self::Replace { uris } => *current = uris.clone(),
            Self::Rename { .. } | Self::Cover { .. } => {}
        }
    }

    /// Sends the change; the new snapshot, if the call makes one.
    fn apply(
        &self,
        client: &Client,
        id: &str,
        snapshot: Option<&str>,
    ) -> jewelcase_spotify::Result<Option<String>> {
        match self {
            // Liked Songs are Spotify's library, not a playlist.
            Self::Add { uris, .. } if id == LIKED_SONGS => {
                client.save_to_library(uris).map(|()| None)
            }
            Self::Remove { uris, .. } if id == LIKED_SONGS => {
                client.remove_from_library(uris).map(|()| None)
            }
            Self::Add { uris, position, .. } if !uris.is_empty() => {
                client.add_items(id, uris, *position).map(Some)
            }
            Self::Remove { uris, restore } if !uris.is_empty() => {
                let mut snapshot = client.remove_items(id, uris, snapshot)?;
                for (uri, position) in restore {
                    snapshot = client.add_items(id, std::slice::from_ref(uri), Some(*position))?;
                }
                Ok(Some(snapshot))
            }
            Self::Move {
                start,
                before,
                length,
                ..
            } => client
                .reorder(id, *start, *before, *length, snapshot)
                .map(Some),
            Self::Rename { name } => client.rename_playlist(id, name).map(|()| None),
            Self::Replace { uris } => client.replace_items(id, uris).map(Some),
            Self::Cover { key } => {
                let covers = crate::config::cover_cache();
                match covers.upload_jpeg(key, MAX_COVER_BYTES) {
                    Ok(jpeg) => client.upload_cover(id, &jpeg).map(|()| None),
                    // Gone from the cache (replaced again): nothing to send.
                    Err(err) => {
                        tracing::warn!("Cannot prepare the cover for Spotify: {err}");
                        Ok(None)
                    }
                }
            }
            _ => Ok(None),
        }
    }

    /// Takes from an `earlier` removal that Spotify refused the songs this
    /// one removed since: it took every copy and kept as many as are left
    /// here now. The earlier one would put back more.
    fn settles(&self, earlier: &mut Op) {
        if let (Self::Remove { uris: done, .. }, Self::Remove { uris, restore }) = (self, earlier) {
            uris.retain(|uri| !done.contains(uri));
            restore.retain(|(uri, _)| !done.contains(uri));
        }
    }

    /// Makes the change by its songs, wherever they are in `current`, after
    /// Spotify refused it by position.
    fn apply_by_uri(
        self,
        client: &Client,
        id: &str,
        current: &[String],
    ) -> jewelcase_spotify::Result<()> {
        match self {
            Self::Add { uris, .. } => {
                let missing: Vec<String> =
                    uris.into_iter().filter(|u| !current.contains(u)).collect();
                if !missing.is_empty() {
                    client.add_items(id, &missing, None)?;
                }
            }
            // Spotify removes every copy of a song; the copies the change
            // kept (`restore`) are put back, also when it was the putting
            // back that failed.
            Self::Remove { uris, restore } => {
                let mut seen = std::collections::HashSet::new();
                for uri in uris.iter().filter(|u| seen.insert(u.as_str())) {
                    let present = current.iter().filter(|u| *u == uri).count();
                    let keep = restore.iter().filter(|(u, _)| u == uri).count();
                    let one = std::slice::from_ref(uri);
                    if present > keep {
                        client.remove_items(id, one, None)?;
                    }
                    let left = if present > keep { 0 } else { present };
                    for _ in left..keep {
                        client.add_items(id, one, None)?;
                    }
                }
            }
            Self::Rename { name } => client.rename_playlist(id, &name)?,
            // The order changed elsewhere; theirs stays. A refused cover
            // isn't tried again.
            Self::Move { .. } | Self::Replace { .. } | Self::Cover { .. } => {}
        }
        Ok(())
    }
}

/// The snapshot to keep while changes still wait: the latest, if their
/// positions hold for it. Not when Spotify's entries had to be read
/// (`current`): the changes were placed by song for sending only, and are
/// stored with their old positions. Nor when one was refused, which later
/// ones went past, or the mirror is `UNREAD` (`behind`). The old snapshot
/// stays then, so they're placed again.
fn snapshot_for_waiting<'a>(
    latest: &'a Option<String>,
    current: &Option<Vec<String>>,
    behind: bool,
) -> Option<&'a String> {
    latest.as_ref().filter(|_| current.is_none() && !behind)
}

/// Drops the changes Spotify refused for good. It has nothing new then, and
/// only the mirror is wrong: it counts as unread until it's read again.
fn give_up(db: &mut Database, id: i64, op_ids: &[i64]) -> jewelcase_core::db::Result<()> {
    db.set_snapshot(id, UNREAD)?;
    for op_id in op_ids {
        db.remove_spotify_op(*op_id)?;
    }
    Ok(())
}

/// Where an addition goes in `current`: after the entry it followed (the
/// copy nearest its old place), else at its old place, else at the end.
fn locate(current: &[String], position: Option<u32>, after: Option<&str>) -> usize {
    match position {
        None => current.len(),
        Some(0) => 0,
        Some(p) => after
            .and_then(|after| nearest(current, after, p as usize - 1))
            .map_or((p as usize).min(current.len()), |i| i + 1),
    }
}

/// The occurrence of `uri` closest to `near`.
fn nearest(list: &[String], uri: &str, near: usize) -> Option<usize> {
    list.iter()
        .enumerate()
        .filter(|(_, u)| *u == uri)
        .map(|(i, _)| i)
        .min_by_key(|i| i.abs_diff(near))
}

/// What a job does.
enum Job {
    Full,
    Flush,
    Playlist(i64),
    Resolve(i64, bool),
    Create(Creation),
    Remove(i64, bool),
}

fn remote_track(track: &jewelcase_spotify::Track) -> RemoteTrack {
    RemoteTrack {
        title: track.name.clone(),
        artists: track.artists.clone(),
        album: track.album.clone(),
        duration_ms: track.duration_ms,
        isrc: track.isrc.clone(),
    }
}

fn remote_entries(entries: &[PlaylistEntry]) -> Vec<RemoteEntry> {
    entries
        .iter()
        .map(|entry| RemoteEntry {
            uri: entry.uri.clone(),
            image_url: entry.track.as_ref().and_then(|t| t.image_url.clone()),
            track: entry.track.as_ref().map(remote_track),
            added: entry.added_at,
        })
        .collect()
}

/// The entries' URIs, each at the place Spotify counts for it.
fn uris_by_place(entries: &[PlaylistEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| entry.uri.clone().unwrap_or_else(|| GONE.to_owned()))
        .collect()
}

/// A Spotify song, as it's kept to stream.
pub fn stream_info(track: &jewelcase_spotify::Track) -> jewelcase_core::db::StreamInfo {
    jewelcase_core::db::StreamInfo {
        uri: track.uri.clone(),
        title: track.name.clone(),
        artist: Some(track.artist_line()),
        artists: track.artists.clone(),
        album: track.album.clone(),
        duration_ms: track.duration_ms,
        isrc: track.isrc.clone(),
        image_url: track.image_url.clone(),
    }
}

/// A library song, as matching sees it.
pub fn local_track(track: &Track) -> LocalTrack {
    let tags = &track.record.tags;
    LocalTrack {
        track_id: track.record.id,
        title: tags.title.clone().unwrap_or_default(),
        artist: tags.artist.clone(),
        album_artist: track.album_artist.clone().or(tags.album_artist.clone()),
        album: track.album_title.clone().or(tags.album.clone()),
        duration_ms: tags.duration_ms,
        isrcs: tags.isrcs.clone(),
        format: tags.format.clone(),
    }
}

/// (URI, title, artist) of a stored suggestion.
pub fn parse_suggestion(text: &str) -> Option<(String, String, String)> {
    let value: Value = serde_json::from_str(text).ok()?;
    Some((
        value["uri"].as_str()?.to_owned(),
        value["title"].as_str().unwrap_or_default().to_owned(),
        value["artist"].as_str().unwrap_or_default().to_owned(),
    ))
}

/// Whether a Spotify playlist's picture (`key`, from Spotify's image URL)
/// is downloaded: when the playlist shows another one (`stored`), or the
/// file is gone (`has`: it's in the cover cache). Only the key was
/// compared, and a picture removed as Spotify's older data never came
/// back.
fn cover_wanted(stored: Option<&str>, key: &str, has: bool) -> bool {
    stored != Some(key) || !has
}

impl Spotify {
    fn set_syncing(&self, syncing: bool) {
        if self.imp().syncing.replace(syncing) != syncing {
            self.notify_syncing();
        }
    }

    /// Drops what the sync was still to do (see `SyncState`).
    pub(super) fn forget_requests(&self) {
        self.imp().sync.borrow_mut().forget_requests();
    }

    /// Reads the user's playlists (after connecting, on start, "Refresh").
    pub fn sync_soon(&self) {
        self.imp().sync.borrow_mut().full = true;
        self.run_jobs();
    }

    /// A playlist was opened: send its changes and read it if it changed.
    pub fn refresh_playlist(&self, id: i64) {
        let mut state = self.imp().sync.borrow_mut();
        if !state.playlists.contains(&id) {
            state.playlists.push(id);
        }
        drop(state);
        self.run_jobs();
    }

    /// Library songs were added to a linked playlist: find them on
    /// Spotify (one search at a time), then add them there.
    pub fn resolve_soon(&self, id: i64, announce: bool) {
        let mut state = self.imp().sync.borrow_mut();
        match state.resolve.iter_mut().find(|(p, _)| *p == id) {
            Some(entry) => entry.1 |= announce,
            None => state.resolve.push((id, announce)),
        }
        drop(state);
        self.run_jobs();
    }

    /// Local edits are in the outbox: send them shortly.
    pub fn changes_queued(&self) {
        let mut state = self.imp().sync.borrow_mut();
        if let Some(timer) = state.flush_timer.take() {
            timer.remove();
        }
        state.flush_timer = Some(glib::timeout_add_local_once(
            FLUSH_DELAY,
            glib::clone!(
                #[weak(rename_to = spotify)]
                self,
                move || {
                    let mut state = spotify.imp().sync.borrow_mut();
                    state.flush_timer = None;
                    state.flush = true;
                    drop(state);
                    spotify.run_jobs();
                }
            ),
        ));
    }

    /// While the user reorders a playlist, its changes wait; released,
    /// they go out shortly.
    pub fn hold_changes(&self, id: i64, hold: bool) {
        let mut state = self.imp().sync.borrow_mut();
        let changed = if hold {
            state.held.insert(id)
        } else {
            state.held.remove(&id)
        };
        drop(state);
        if changed && !hold {
            self.changes_queued();
        }
    }

    /// Changes to this playlist are on their way to Spotify: no new ones
    /// until Spotify confirmed them.
    pub fn is_sending(&self, id: i64) -> bool {
        self.sending() == id
    }

    fn set_sending(&self, id: i64) {
        if self.imp().sending.replace(id) != id {
            self.notify_sending();
        }
    }

    fn run_jobs(&self) {
        if !self.is_connected() || self.imp().sync.borrow().running {
            return;
        }
        self.imp().sync.borrow_mut().running = true;
        self.set_syncing(true);
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = spotify)]
            self,
            async move {
                loop {
                    let job = {
                        let mut state = spotify.imp().sync.borrow_mut();
                        if !state.create.is_empty() {
                            Some(Job::Create(state.create.remove(0)))
                        } else if !state.remove.is_empty() {
                            let (id, keep) = state.remove.remove(0);
                            Some(Job::Remove(id, keep))
                        } else if std::mem::take(&mut state.full) {
                            state.flush = false;
                            state.playlists.clear();
                            Some(Job::Full)
                        } else if std::mem::take(&mut state.flush) {
                            Some(Job::Flush)
                        } else if !state.playlists.is_empty() {
                            Some(Job::Playlist(state.playlists.remove(0)))
                        } else if !state.resolve.is_empty() {
                            let (id, announce) = state.resolve.remove(0);
                            Some(Job::Resolve(id, announce))
                        } else {
                            None
                        }
                    };
                    let Some(job) = job else { break };
                    if !spotify.is_connected() {
                        break;
                    }
                    match job {
                        Job::Full => spotify.sync_all().await,
                        Job::Flush => spotify.flush_all().await,
                        Job::Playlist(id) => spotify.sync_playlist(id).await,
                        Job::Resolve(id, announce) => {
                            spotify.resolve_entries(id, announce).await;
                        }
                        Job::Create(creation) => spotify.create(creation).await,
                        Job::Remove(id, keep) => spotify.remove_playlist(id, keep).await,
                    }
                }
                spotify.imp().sync.borrow_mut().running = false;
                spotify.set_syncing(false);
            }
        ));
    }

    /// Searches failed for a temporary reason: try the playlist again later.
    fn retry_resolve_later(&self, id: i64, err: &Error) {
        if !self.imp().sync.borrow_mut().resolve_retry.insert(id) {
            return;
        }
        glib::timeout_add_seconds_local_once(
            retry_delay(err),
            glib::clone!(
                #[weak(rename_to = spotify)]
                self,
                move || {
                    spotify.imp().sync.borrow_mut().resolve_retry.remove(&id);
                    spotify.resolve_soon(id, false);
                }
            ),
        );
    }

    /// Reading playlists stopped (offline, too many requests): try again.
    fn retry_later_full(&self, err: &Error) {
        self.imp().sync.borrow_mut().full_retry.set(
            retry_delay(err),
            glib::clone!(
                #[weak(rename_to = spotify)]
                self,
                move || {
                    spotify.imp().sync.borrow_mut().full_retry.done();
                    spotify.sync_soon();
                }
            ),
        );
    }

    fn retry_later(&self, err: &Error) {
        self.imp().sync.borrow_mut().flush_retry.set(
            retry_delay(err),
            glib::clone!(
                #[weak(rename_to = spotify)]
                self,
                move || {
                    let mut state = spotify.imp().sync.borrow_mut();
                    state.flush_retry.done();
                    state.flush = true;
                    drop(state);
                    spotify.run_jobs();
                }
            ),
        );
    }

    /// Everything: waiting changes, the list, changed playlists, covers,
    /// and library songs added to linked playlists.
    async fn sync_all(&self) {
        self.flush_all().await;
        let show_mirrors = self.settings().boolean("spotify-playlists");
        let library = JewelcaseApplication::get().library();
        if !self.sync_playlists(show_mirrors).await {
            return;
        }
        // Also after a block on the playlists: Spotify blocks a kind of
        // request (CONCEPT.md §9.8, the block of 20 Nov), and the client
        // answers a kept block itself; skipping would leave Liked Songs
        // unread for as long as a playlists block lasts.
        if show_mirrors && self.is_connected() {
            self.read_liked_songs(false).await;
        }
        library.reload_playlists();
        self.load_covers().await;
        let editable: Vec<i64> = library
            .db()
            .and_then(|db| db.linked_playlists().ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.editable || p.spotify_id == LIKED_SONGS)
            .map(|p| p.id)
            .collect();
        for id in editable {
            self.resolve_entries(id, false).await;
        }
        self.sync_library().await;
        self.check_new_releases();
        // For the next matches (in the background).
        library.lookup_isrcs();
    }

    /// The list of playlists and the songs of those that changed. False when
    /// nothing else of the sync can work now either (offline, logged out).
    async fn sync_playlists(&self, show_mirrors: bool) -> bool {
        let list = match self.call(|client| client.my_playlists()).await {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!("Cannot read the Spotify playlists: {err}");
                // The whole sync again (playlists, saved albums, artists),
                // not only the waiting changes.
                if err.is_temporary() {
                    self.retry_later_full(&err);
                }
                // Spotify blocks each kind of request on its own: a wait for
                // the playlists says nothing of Liked Songs and the rest.
                return matches!(err, Error::RateLimited(_) | Error::Status { .. });
            }
        };
        // Disconnected while asking: nothing of that account comes back.
        if !self.is_connected() {
            return false;
        }
        let user = self.user_id().unwrap_or_default();
        let library = JewelcaseApplication::get().library();
        let mut to_read = Vec::new();
        {
            let Some(mut db) = library.db() else {
                return false;
            };
            let linked: HashMap<String, LinkedPlaylist> = db
                .linked_playlists()
                .unwrap_or_default()
                .into_iter()
                .map(|p| (p.spotify_id.clone(), p))
                .collect();
            let mut keep = Vec::new();
            let removed: Vec<String> = {
                let mut state = self.imp().sync.borrow_mut();
                state
                    .removed
                    .retain(|(_, when)| when.elapsed() < NEW_PLAYLIST_GRACE);
                state.removed.iter().map(|(id, _)| id.clone()).collect()
            };
            for summary in &list {
                // Just removed here: Spotify's list may lag behind.
                if removed.contains(&summary.id) {
                    continue;
                }
                let existing = linked.get(&summary.id);
                let published = existing.is_some_and(|p| p.source == "local");
                if !show_mirrors && !published {
                    continue;
                }
                let editable = summary.editable_by(&user);
                let info = SpotifyPlaylistInfo {
                    spotify_id: summary.id.clone(),
                    name: summary.name.clone(),
                    owner: summary.owner_name.clone(),
                    editable,
                    readable: editable || summary.total.is_some(),
                    image_url: summary.image_url.clone(),
                };
                match db.upsert_spotify_playlist(&info, now()) {
                    Ok(id) => {
                        keep.push(summary.id.clone());
                        // Changes still waiting (held, or Spotify was
                        // unreachable): read after they're sent, else
                        // reading would undo them here.
                        let waiting = existing.is_some_and(|p| p.pending_changes > 0);
                        let stale = !waiting
                            && existing.is_none_or(|p| {
                                p.snapshot_id.as_deref() != Some(&summary.snapshot_id)
                            });
                        // Spotify refused before: don't ask again.
                        let readable = existing.map_or(info.readable, |p| p.readable || editable);
                        if readable && stale {
                            to_read.push((id, summary.id.clone(), summary.snapshot_id.clone()));
                        }
                    }
                    Err(err) => tracing::warn!("Cannot store a Spotify playlist: {err}"),
                }
            }
            // Liked Songs isn't in the list; read after the playlists.
            if show_mirrors {
                keep.push(LIKED_SONGS.to_owned());
            }
            // Just created here: Spotify's list may not have it yet.
            {
                let mut state = self.imp().sync.borrow_mut();
                state
                    .created
                    .retain(|(_, when)| when.elapsed() < NEW_PLAYLIST_GRACE);
                keep.extend(state.created.iter().map(|(id, _)| id.clone()));
            }
            if let Err(err) = db.forget_spotify_playlists(&keep) {
                tracing::warn!("Cannot remove old Spotify playlists: {err}");
            }
        }
        library.reload_playlists();
        for (id, spotify_id, snapshot) in to_read {
            if !self.is_connected() {
                return false;
            }
            match self
                .read_items(id, &spotify_id, Some(snapshot.clone()), false)
                .await
            {
                Ok(_) => {}
                // Development Mode: only own and collaborative playlists
                // show their entries (§9.5).
                Err(Error::Status { status: 403, .. }) => {
                    tracing::info!("Spotify doesn't show the songs of playlist {spotify_id}");
                    if let Some(mut db) = library.db() {
                        let _ = db.mark_unreadable(id, &snapshot);
                    }
                }
                Err(err) => {
                    tracing::warn!("Cannot read a Spotify playlist: {err}");
                    // Too many requests or offline: the rest waits.
                    if err.is_temporary() {
                        self.retry_later_full(&err);
                        break;
                    }
                }
            }
        }
        true
    }

    /// One playlist: its changes, then a re-read if Spotify's changed.
    async fn sync_playlist(&self, id: i64) {
        self.flush(id).await;
        let library = JewelcaseApplication::get().library();
        let Some(linked) = library
            .db()
            .and_then(|db| db.linked_playlist(id).ok().flatten())
        else {
            return;
        };
        if linked.spotify_id == LIKED_SONGS {
            self.read_liked_songs(false).await;
            self.resolve_entries(id, false).await;
            return;
        }
        if !linked.readable {
            return;
        }
        let spotify_id = linked.spotify_id.clone();
        let summary = match self.call(move |client| client.playlist(&spotify_id)).await {
            Ok(summary) => summary,
            Err(err) => {
                tracing::info!("Cannot check a Spotify playlist: {err}");
                return;
            }
        };
        let waiting = library
            .db()
            .is_some_and(|db| !db.spotify_ops(id).unwrap_or_default().is_empty());
        if !waiting
            && linked.snapshot_id.as_deref() != Some(&summary.snapshot_id)
            && let Err(err) = self
                .read_items(id, &linked.spotify_id, Some(summary.snapshot_id), false)
                .await
        {
            tracing::warn!("Cannot read a Spotify playlist: {err}");
        }
        if linked.editable {
            self.resolve_entries(id, false).await;
        }
    }

    /// Liked Songs: the first page (50 songs) each time, the rest only when
    /// the total or the newest song changed (`LikedPage::snapshot`), when a
    /// change was refused (`UNREAD`), or, after changes were `sent`, when
    /// the page has other songs than the mirror (their order may differ:
    /// Spotify promises none for songs liked together).
    async fn read_liked_songs(&self, sent: bool) {
        let first = match self.call(|client| client.liked_first_page()).await {
            Ok(first) => first,
            Err(err) => {
                tracing::warn!("Cannot read Liked Songs: {err}");
                if err.is_temporary() {
                    self.retry_later_full(&err);
                }
                return;
            }
        };
        if !self.is_connected() {
            return;
        }
        let library = JewelcaseApplication::get().library();
        let info = SpotifyPlaylistInfo {
            spotify_id: LIKED_SONGS.to_owned(),
            name: gettext("Liked Songs"),
            owner: None,
            editable: false,
            readable: true,
            image_url: None,
        };
        let snapshot = first.snapshot();
        let (id, read) = {
            let Some(mut db) = library.db() else { return };
            let id = match db.upsert_spotify_playlist(&info, now()) {
                Ok(id) => id,
                Err(err) => {
                    tracing::warn!("Cannot store Liked Songs: {err}");
                    return;
                }
            };
            let read = db
                .linked_playlist(id)
                .ok()
                .flatten()
                .and_then(|p| p.snapshot_id);
            (id, read)
        };
        if read.as_deref() == Some(snapshot.as_str()) {
            return;
        }
        if let Some(mut db) = library.db() {
            // Changed here and not sent yet: read again after that.
            if !db.spotify_ops(id).unwrap_or_default().is_empty() {
                return;
            }
            let mirror = db.spotify_uris(id).unwrap_or_default();
            if sent && liked_songs_hold(read.as_deref(), &mirror, &first) {
                let _ = db.add_details(id, &remote_entries(&first.entries));
                let _ = db.set_snapshot(id, &snapshot);
                drop(db);
                library.reload_playlists();
                return;
            }
        }
        let entries = if first.next.is_some() {
            let page = first.clone();
            match self.call(move |client| client.liked_rest(&page)).await {
                Ok(rest) => first.entries.into_iter().chain(rest).collect(),
                Err(err) => {
                    tracing::warn!("Cannot read Liked Songs: {err}");
                    if err.is_temporary() {
                        self.retry_later_full(&err);
                    }
                    return;
                }
            }
        } else {
            first.entries
        };
        tracing::info!("Liked Songs read: {} songs", entries.len());
        let index = library.match_index();
        if let Some(mut db) = library.db()
            && let Err(err) =
                db.set_spotify_items(id, &remote_entries(&entries), &index, &snapshot, now())
        {
            tracing::warn!("Cannot store Liked Songs: {err}");
        }
        library.reload_playlists();
    }

    /// Reads a playlist's entries into its mirror. Returns whether the
    /// result differs from what the mirror expected.
    async fn read_items(
        &self,
        id: i64,
        spotify_id: &str,
        snapshot: Option<String>,
        compare: bool,
    ) -> jewelcase_spotify::Result<bool> {
        let sid = spotify_id.to_owned();
        let (entries, snapshot) = self
            .call(move |client| {
                // The snapshot first: if the playlist changes while its songs
                // are read, it's an old one and they're read again next time.
                let snapshot = match snapshot {
                    Some(snapshot) => snapshot,
                    None => client.playlist(&sid)?.snapshot_id,
                };
                Ok((client.playlist_items(&sid)?, snapshot))
            })
            .await?;
        let library = JewelcaseApplication::get().library();
        let index = library.match_index();
        let Some(mut db) = library.db() else {
            return Ok(false);
        };
        // Changed here while Spotify answered: that's sent first, then the
        // playlist is read again.
        if !db.spotify_ops(id).unwrap_or_default().is_empty() {
            return Ok(false);
        }
        let remote = uris_by_place(&entries);
        let differs = compare && db.spotify_uris(id).ok().as_ref() != Some(&remote);
        let entries = remote_entries(&entries);
        if compare && !differs {
            let _ = db.add_details(id, &entries);
            let _ = db.set_snapshot(id, &snapshot);
            return Ok(false);
        }
        if let Err(err) = db.set_spotify_items(id, &entries, &index, &snapshot, now()) {
            tracing::warn!("Cannot store a Spotify playlist: {err}");
        }
        drop(db);
        library.reload_playlists();
        Ok(differs)
    }

    async fn flush_all(&self) {
        let ids = JewelcaseApplication::get()
            .library()
            .db()
            .and_then(|db| db.playlists_with_ops().ok())
            .unwrap_or_default();
        for id in ids {
            self.flush(id).await;
        }
    }

    /// Sends a playlist's waiting changes, then checks the result against
    /// Spotify: if someone changed it elsewhere meanwhile, Spotify's version
    /// wins and changes Spotify refused are applied again by URI (§9.6).
    /// The playlist can't be edited until that's done.
    async fn flush(&self, id: i64) {
        if self.imp().sync.borrow().held.contains(&id) {
            return;
        }
        self.set_sending(id);
        self.send_changes(id).await;
        self.set_sending(0);
    }

    async fn send_changes(&self, id: i64) {
        let library = JewelcaseApplication::get().library();
        let (linked, ops) = {
            let Some(db) = library.db() else { return };
            let Some(linked) = db.linked_playlist(id).ok().flatten() else {
                return;
            };
            (linked, db.spotify_ops(id).unwrap_or_default())
        };
        let Some(last_op) = ops.last().map(|(op_id, _)| *op_id) else {
            return;
        };
        let drop_ops = |op_ids: &[i64]| {
            if let Some(mut db) = library.db() {
                for op_id in op_ids {
                    let _ = db.remove_spotify_op(*op_id);
                }
            }
        };
        // Never read (or to be read again, after an update) counts as well.
        let mut unread = linked.snapshot_id.as_deref().is_none_or(|s| s == UNREAD);
        let mut snapshot = linked.snapshot_id.clone().filter(|_| !unread);
        // They stay in the outbox until they're applied by song.
        let mut refused = Vec::new();
        let mut refused_ids = Vec::new();
        let mut parsed = Vec::new();
        for (op_id, text) in ops {
            match Op::parse(&text) {
                Some(op) => parsed.push((vec![op_id], op)),
                None => drop_ops(&[op_id]),
            }
        }
        let merged = merge_adds(parsed);
        // Positions hold for the snapshot they were made for. If Spotify's
        // playlist changed since (elsewhere, or by an addition whose
        // answer got lost), its entries are read and the changes placed
        // by the songs they follow.
        // Liked Songs have no places, and a song liked twice is there once.
        let liked = linked.spotify_id == LIKED_SONGS;
        let positional = !liked && merged.iter().any(|(_, op)| op.is_positional());
        let unsure = !liked
            && merged
                .iter()
                .any(|(_, op)| matches!(op, Op::Add { sent: true, .. }));
        let mut current: Option<Vec<String>> = None;
        if positional || unsure {
            let (sid, known) = (linked.spotify_id.clone(), snapshot.clone());
            let checked = self
                .call(move |client| {
                    let now = client.playlist(&sid)?.snapshot_id;
                    if !unsure && known.as_deref() == Some(now.as_str()) {
                        return Ok((now, None));
                    }
                    let entries = client.playlist_items(&sid)?;
                    Ok((now, Some(uris_by_place(&entries))))
                })
                .await;
            match checked {
                Ok((now, entries)) => {
                    if entries.is_some() {
                        tracing::info!(
                            "Spotify playlist {} changed; placing changes by song",
                            linked.spotify_id
                        );
                    }
                    snapshot = Some(now);
                    current = entries;
                }
                Err(Error::LoggedOut) => return,
                Err(err) if err.is_temporary() || !refused_change(&err) => {
                    tracing::info!("Spotify is unreachable, changes wait: {err}");
                    self.retry_later(&err);
                    return;
                }
                // Refused (gone?): the next full sync sorts it out.
                Err(err) => tracing::warn!("Cannot check a Spotify playlist: {err}"),
            }
        }
        for (op_ids, op) in merged {
            let op = match &current {
                Some(entries) => match op.place(entries) {
                    Placed::Send(op) => op,
                    Placed::Done => {
                        drop_ops(&op_ids);
                        continue;
                    }
                },
                None => op,
            };
            let (sid, snap, job) = (linked.spotify_id.clone(), snapshot.clone(), op.clone());
            match self
                .call(move |client| job.apply(client, &sid, snap.as_deref()))
                .await
            {
                Ok(new_snapshot) => {
                    if new_snapshot.is_some() {
                        snapshot = new_snapshot;
                    }
                    if let Some(entries) = &mut current {
                        op.record(entries);
                    }
                    for earlier in &mut refused {
                        op.settles(earlier);
                    }
                    drop_ops(&op_ids);
                }
                Err(Error::LoggedOut) => return,
                // Only Spotify refusing this change ends its wait; a problem
                // with the login (e.g. renewing it failed) keeps it waiting.
                Err(err) if err.is_temporary() || !refused_change(&err) => {
                    tracing::info!("Spotify is unreachable, changes wait: {err}");
                    if let Some(mut db) = library.db() {
                        if let Some(snapshot) =
                            snapshot_for_waiting(&snapshot, &current, unread || !refused.is_empty())
                        {
                            let _ = db.set_snapshot(id, snapshot);
                        }
                        // It may have arrived without the answer: checked
                        // before it's sent again.
                        if let Op::Add {
                            uris,
                            position,
                            after,
                            ..
                        } = &op
                            && answer_lost(&err)
                            && let Some((first, rest)) = op_ids.split_first()
                        {
                            let unsure = Op::Add {
                                uris: uris.clone(),
                                position: *position,
                                after: after.clone(),
                                sent: true,
                            };
                            let _ = db.update_spotify_op(*first, &unsure.to_json());
                            for op_id in rest {
                                let _ = db.remove_spotify_op(*op_id);
                            }
                        }
                    }
                    library.reload_playlists();
                    self.retry_later(&err);
                    return;
                }
                Err(err) => {
                    tracing::warn!("Spotify refused a playlist change: {err}");
                    refused.push(op);
                    refused_ids.extend(op_ids);
                }
            }
        }
        if !refused.is_empty() {
            let again = if liked {
                self.message(&gettext("Spotify didn’t accept the change to Liked Songs"));
                Ok(())
            } else {
                self.reapply_by_uri(&linked.spotify_id, refused).await
            };
            match again {
                Ok(()) => {}
                Err(Error::LoggedOut) => return,
                Err(err) if !refused_change(&err) => {
                    tracing::info!("Spotify is unreachable, changes wait: {err}");
                    library.reload_playlists();
                    self.retry_later(&err);
                    return;
                }
                // The playlist itself is refused (gone?).
                Err(err) => tracing::warn!("Cannot apply playlist changes again: {err}"),
            }
            // Read back below, as Spotify has them.
            unread = true;
            if let Some(mut db) = library.db()
                && let Err(err) = give_up(&mut db, id, &refused_ids)
            {
                tracing::warn!("Cannot drop refused playlist changes: {err}");
            }
        }
        // Newer changes came in meanwhile: comparing now would take them
        // for changes made elsewhere. They're sent (and compared) next.
        let newer = library.db().is_some_and(|db| {
            db.spotify_ops(id)
                .unwrap_or_default()
                .iter()
                .any(|(op_id, _)| *op_id > last_op)
        });
        if newer {
            if let (Some(mut db), Some(snapshot)) = (
                library.db(),
                snapshot_for_waiting(&snapshot, &current, unread),
            ) {
                let _ = db.set_snapshot(id, snapshot);
            }
            library.reload_playlists();
            return;
        }
        if liked {
            self.read_liked_songs(true).await;
            return;
        }
        match self.read_items(id, &linked.spotify_id, None, true).await {
            Ok(true) => {
                let name = library
                    .playlist(id)
                    .map(|p| p.playlist().name.clone())
                    .unwrap_or_default();
                // Translators: {} is a playlist name.
                self.message(&gettext("“{}” was changed elsewhere — merged").replace("{}", &name));
            }
            Ok(false) => library.reload_playlists(),
            Err(err) => tracing::info!("Cannot check a playlist after changing it: {err}"),
        }
    }

    /// Changes Spotify refused by position (it changed meanwhile), applied
    /// to what it has now. One it refuses again is dropped; an error means
    /// that Spotify couldn't be asked.
    async fn reapply_by_uri(
        &self,
        spotify_id: &str,
        ops: Vec<Op>,
    ) -> jewelcase_spotify::Result<()> {
        let sid = spotify_id.to_owned();
        self.call(move |client| {
            let current = uris_by_place(&client.playlist_items(&sid)?);
            for op in ops {
                match op.apply_by_uri(client, &sid, &current) {
                    Err(err) if refused_change(&err) => {
                        tracing::warn!("Spotify refused a playlist change again: {err}");
                    }
                    result => result?,
                }
            }
            Ok(())
        })
        .await
    }

    /// Spotify playlists' covers, downloaded when Spotify's image changed
    /// or its picture is gone (Spotify's pictures expire, storage.rs).
    pub(crate) async fn load_covers(&self) {
        let library = JewelcaseApplication::get().library();
        let covers = crate::config::cover_cache();
        let wanted: Vec<(i64, String, String)> = library
            .db()
            .and_then(|db| db.linked_playlists().ok())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| {
                let url = p.image_url?;
                let key = jewelcase_core::library::covers::cover_key('s', url.as_bytes());
                cover_wanted(p.cover_key.as_deref(), &key, covers.has(&key))
                    .then_some((p.id, url, key))
            })
            .collect();
        if wanted.is_empty() {
            return;
        }
        let mut any = false;
        for (id, url, key) in wanted {
            let job_key = key.clone();
            let made = gtk::gio::spawn_blocking(move || {
                let covers = crate::config::cover_cache();
                if covers.has(&job_key) {
                    return true;
                }
                match jewelcase_spotify::download_image(&url) {
                    Ok(data) => covers.generate(&job_key, data).is_ok(),
                    Err(err) => {
                        tracing::info!("Cannot load a playlist cover: {err}");
                        false
                    }
                }
            })
            .await
            .unwrap_or(false);
            any |= made;
            if made && let Some(mut db) = library.db() {
                let _ = db.set_spotify_cover(id, Some(&key));
            }
        }
        if any {
            library.reload_playlist_pictures();
        } else {
            library.reload_playlists();
        }
    }

    /// The Spotify version of a library song: from the cache, another
    /// playlist, or a search (ISRC first, then title and artist).
    /// An error means Spotify couldn't be asked (offline, too many
    /// requests); nothing is remembered then, so it's tried again later.
    pub async fn find_version(&self, track_id: i64) -> jewelcase_spotify::Result<SpotifyVersion> {
        let library = JewelcaseApplication::get().library();
        // A Spotify song already (one to stream).
        if track_id < 0 {
            let uri = library
                .db()
                .and_then(|db| db.stream_uri(track_id).ok().flatten());
            return Ok(SpotifyVersion {
                uri,
                confidence: Some(Confidence::Sure),
                title: None,
                artist: None,
                checked: now(),
            });
        }
        let not_found = || SpotifyVersion {
            uri: None,
            confidence: None,
            title: None,
            artist: None,
            checked: now(),
        };
        {
            let Some(db) = library.db() else {
                return Ok(not_found());
            };
            let cached = db
                .spotify_version(track_id)
                .ok()
                .flatten()
                .filter(|v| v.uri.is_some() || now() - v.checked < NOT_FOUND_TTL_S);
            let cached = match cached {
                Some(version) if version.confidence == Some(Confidence::Sure) => {
                    return Ok(version);
                }
                other => other,
            };
            // A playlist ties it to a Spotify song already, maybe by the
            // user's choice: that beats a search's "probably".
            if let Some(uri) = db.known_uri(track_id).ok().flatten() {
                return Ok(SpotifyVersion {
                    uri: Some(uri),
                    confidence: Some(Confidence::Sure),
                    title: None,
                    artist: None,
                    checked: now(),
                });
            }
            if let Some(version) = cached {
                return Ok(version);
            }
        }
        let Some(track) = library.tracks(&[track_id]).remove(&track_id) else {
            return Ok(not_found());
        };
        let mut local = local_track(&track);
        // MusicBrainz' when the file has none (§9.5).
        if local.isrcs.is_empty() {
            local.isrcs = library
                .db()
                .and_then(|db| db.musicbrainz_isrcs(track_id).ok())
                .unwrap_or_default();
        }
        let best = self.search_spotify(local).await?;
        let version = SpotifyVersion {
            uri: best.as_ref().map(|(_, t)| t.uri.clone()),
            confidence: best.as_ref().map(|(c, _)| *c),
            title: best.as_ref().map(|(_, t)| t.name.clone()),
            artist: best.as_ref().map(|(_, t)| t.artist_line()),
            checked: now(),
        };
        if let Some(mut db) = library.db() {
            let _ = db.set_spotify_version(track_id, &version);
        }
        Ok(version)
    }

    /// `local`'s best version on Spotify, by its ISRC, then by title and
    /// artist (from the most exact query; stopping at a sure match), and
    /// how sure it is; `None` if no result agrees.
    pub(crate) async fn search_spotify(
        &self,
        local: LocalTrack,
    ) -> Result<Option<(Confidence, jewelcase_spotify::Track)>, Error> {
        let library = JewelcaseApplication::get().library();
        // One query by ISRC, the first; the results of the title queries
        // are compared with all of them.
        let isrc = local.isrcs.first().cloned();
        let queries = search_queries(&local);
        let title = local.title.clone();
        let aliases = library.aliases().clone();
        let wanted = local.clone();
        let results = self
            .call(move |client| {
                // Too many requests: wait as long as Spotify asks (on this
                // worker thread), once.
                let search = |query: &str, limit: u32| match client.search_tracks(query, limit) {
                    Err(Error::RateLimited(wait)) if wait <= MAX_SEARCH_WAIT => {
                        tracing::info!("Spotify asks to wait {wait:?} before searching");
                        std::thread::sleep(wait);
                        client.search_tracks(query, limit)
                    }
                    result => result,
                };
                // From the most exact query to the most forgiving; stop at
                // a sure match.
                let mut results = Vec::new();
                let isrc_query = isrc.map(|isrc| (format!("isrc:{isrc}"), 5));
                for (query, limit) in isrc_query
                    .into_iter()
                    .chain(queries.into_iter().map(|q| (q, 10)))
                {
                    let found = search(&query, limit)?;
                    tracing::debug!("Spotify search {query:?}: {} results", found.len());
                    std::thread::sleep(SEARCH_PAUSE);
                    let sure = found.iter().any(|t| {
                        matching::compare(&wanted, &remote_track(t), &aliases)
                            == Some(Confidence::Sure)
                    });
                    results.extend(found);
                    if sure {
                        break;
                    }
                }
                Ok(results)
            })
            .await;
        let results = match results {
            Ok(results) => results,
            Err(err) => {
                tracing::warn!("Cannot search Spotify for “{title}”: {err}");
                return Err(err);
            }
        };
        tracing::debug!("Spotify search for “{title}”: {} results", results.len());
        let aliases = library.aliases().clone();
        let best = results
            .iter()
            .filter(|t| t.is_playable && !t.is_local)
            .filter_map(|t| {
                let confidence = matching::compare(&local, &remote_track(t), &aliases)?;
                Some((
                    confidence,
                    std::cmp::Reverse(t.duration_ms.abs_diff(local.duration_ms)),
                    t,
                ))
            })
            .max_by_key(|(confidence, closeness, _)| (*confidence, *closeness))
            .map(|(confidence, _, t)| (confidence, t.clone()));
        Ok(best)
    }

    /// A song from elsewhere (an artist's popular songs on Deezer) on
    /// Spotify, ready to stream (kept like an album's streamed songs);
    /// `None` if it has no version that agrees. One search with an ISRC (more without, or when that finds none).
    pub async fn find_song(
        &self,
        title: String,
        artist: String,
        album: Option<String>,
        duration_ms: u64,
        isrc: Option<String>,
    ) -> Result<Option<crate::objects::TrackObject>, Error> {
        let local = LocalTrack {
            track_id: 0,
            title,
            artist: Some(artist.clone()),
            album_artist: Some(artist),
            album,
            duration_ms,
            isrcs: isrc.into_iter().collect(),
            format: String::new(),
        };
        let Some((_, track)) = self.search_spotify(local).await? else {
            return Ok(None);
        };
        let library = JewelcaseApplication::get().library();
        let id = library
            .db()
            .and_then(|mut db| db.stream_track_id(&stream_info(&track)).ok());
        Ok(id
            .and_then(|id| library.tracks(&[id]).remove(&id))
            .map(crate::objects::TrackObject::new))
    }

    /// Library songs in a linked playlist get their Spotify version: sure
    /// ones are added on Spotify, likely ones are suggested.
    ///
    /// Liked Songs keep none that isn't on Spotify: nobody would see there
    /// that it's only liked here.
    async fn resolve_entries(&self, id: i64, announce: bool) {
        let library = JewelcaseApplication::get().library();
        let liked = library
            .db()
            .and_then(|db| db.linked_playlist(id).ok().flatten())
            .is_some_and(|p| p.spotify_id == LIKED_SONGS);
        let entries = library
            .db()
            .and_then(|db| db.items_without_uri(id).ok())
            .unwrap_or_default();
        let mut added = 0;
        let mut missing = 0;
        let mut failed = None;
        for (item, track) in entries {
            let version = match self.find_version(track).await {
                Ok(version) => version,
                // A song that isn't there is an empty result. An error
                // about this song's query: the next one. Any other error
                // (offline, too many requests, Spotify refusing searches)
                // holds for the other songs too, and asking for each of
                // them anyway can get Jewelcase blocked for hours.
                Err(err) => {
                    let stop = !err.is_about_request();
                    failed = Some(err);
                    if stop {
                        break;
                    }
                    continue;
                }
            };
            let Some(mut db) = library.db() else { break };
            match (version.uri, version.confidence) {
                (Some(uri), Some(Confidence::Sure)) if liked => {
                    if db
                        .set_liked_uri(id, item, &uri, false, now())
                        .unwrap_or(false)
                    {
                        let _ = db.queue_spotify_op(id, &Op::like(uri).to_json(), now());
                        added += 1;
                    }
                }
                (Some(uri), Some(Confidence::Sure)) => {
                    if db.set_item_spotify(item, &uri, false).is_ok()
                        && let Ok(Some(position)) = db.remote_position(item)
                    {
                        let current = db.spotify_uris(id).unwrap_or_default();
                        let op = Op::add(vec![uri], Some(position), &current);
                        let _ = db.queue_spotify_op(id, &op.to_json(), now());
                        added += 1;
                    }
                }
                (Some(uri), Some(Confidence::Likely)) => {
                    let suggestion = json!({
                        "uri": uri,
                        "title": version.title,
                        "artist": version.artist,
                    })
                    .to_string();
                    let _ = db.set_item_suggestion(item, Some(&suggestion));
                }
                _ => {
                    missing += 1;
                    if liked {
                        let _ = db.remove_playlist_items(id, &[item], now());
                    }
                }
            }
        }
        library.reload_playlists();
        if added > 0 {
            self.changes_queued();
        }
        if let Some(err) = failed {
            if announce {
                self.message(&search_error(&err));
            }
            if err.is_temporary() {
                self.retry_resolve_later(id, &err);
            }
        } else if liked && missing > 0 {
            self.message(
                &ngettext(
                    "{} song isn’t on Spotify and wasn’t added to Liked Songs",
                    "{} songs aren’t on Spotify and weren’t added to Liked Songs",
                    missing as u32,
                )
                .replace("{}", &missing.to_string()),
            );
        } else if announce && missing > 0 {
            self.message(
                &ngettext(
                    "{} song isn't on Spotify; it stays in Jewelcase only",
                    "{} songs aren't on Spotify; they stay in Jewelcase only",
                    missing as u32,
                )
                .replace("{}", &missing.to_string()),
            );
        }
    }

    /// "Create on Spotify" (§9.6): finds the songs, shows what will be
    /// missing, then creates the Spotify playlist and links it.
    pub async fn publish(&self, id: i64, parent: &impl IsA<gtk::Widget>) {
        // Once at a time per playlist (two quick clicks).
        if !self.imp().sync.borrow_mut().publishing.insert(id) {
            return;
        }
        if !self.ask_to_publish(id, parent).await {
            self.imp().sync.borrow_mut().publishing.remove(&id);
        }
    }

    /// Finds the songs and asks; true when the creation is queued.
    async fn ask_to_publish(&self, id: i64, parent: &impl IsA<gtk::Widget>) -> bool {
        let library = JewelcaseApplication::get().library();
        let Some(playlist) = library.playlist(id) else {
            return false;
        };
        if playlist.playlist().spotify_id.is_some() {
            return false;
        }
        let name = playlist.playlist().name.clone();
        let entries = library
            .db()
            .and_then(|db| db.items_without_uri(id).ok())
            .unwrap_or_default();
        self.message(&gettext("Finding the songs on Spotify…"));
        self.set_syncing(true);
        let mut sure = Vec::new();
        let mut likely = Vec::new();
        let mut missing = Vec::new();
        let mut unchecked = Vec::new();
        let mut failure = None;
        for (item, track) in &entries {
            match self.find_version(*track).await {
                Ok(SpotifyVersion {
                    uri: Some(uri),
                    confidence: Some(Confidence::Sure),
                    ..
                }) => sure.push((*item, uri, false)),
                Ok(SpotifyVersion {
                    uri: Some(uri),
                    title,
                    artist,
                    ..
                }) => likely.push((*item, *track, uri, title, artist)),
                Ok(_) => missing.push(*track),
                Err(err) => {
                    unchecked.push(*track);
                    // Unless it's about this song's query, the rest waits
                    // (see resolve_entries).
                    let stop = !err.is_about_request();
                    failure = Some(err);
                    if !stop {
                        continue;
                    }
                    for (_, rest) in entries.iter().skip_while(|(i, _)| i != item).skip(1) {
                        unchecked.push(*rest);
                    }
                    break;
                }
            }
        }
        self.set_syncing(self.imp().sync.borrow().running);
        let tracks = library.tracks(&entries.iter().map(|(_, t)| *t).collect::<Vec<_>>());
        let title_of = |track: i64| {
            tracks
                .get(&track)
                .map(|t| {
                    let title = t.record.tags.title.clone().unwrap_or_default();
                    match t
                        .record
                        .tags
                        .artist
                        .as_deref()
                        .or(t.album_artist.as_deref())
                    {
                        Some(artist) => format!("{title} — {artist}"),
                        None => title,
                    }
                })
                .unwrap_or_default()
        };

        let dialog = adw::AlertDialog::builder()
            // Translators: {} is a playlist name.
            .heading(gettext("Create “{}” on Spotify?").replace("{}", &name))
            .body(
                ngettext(
                    "{found} of {total} song was found on Spotify.",
                    "{found} of {total} songs were found on Spotify.",
                    entries.len() as u32,
                )
                .replace("{found}", &sure.len().to_string())
                .replace("{total}", &entries.len().to_string()),
            )
            .close_response("cancel")
            .default_response("create")
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();
        let mut checks = Vec::new();
        if !likely.is_empty() {
            content.append(&small_heading(&gettext("Probably the Same Song")));
            let list = boxed_list();
            for (_, track, _, title, artist) in &likely {
                let check = gtk::CheckButton::builder()
                    .valign(gtk::Align::Center)
                    .build();
                let row = {
                    let row = adw::ActionRow::builder()
                        .use_markup(false)
                        .activatable_widget(&check)
                        .build();
                    row.set_title(&title_of(*track));
                    row.set_subtitle(
                        &(
                            // Translators: a Spotify search result, "Song — Artist".
                            gettext("On Spotify: {}").replace(
                                "{}",
                                &[title.clone(), artist.clone()]
                                    .into_iter()
                                    .flatten()
                                    .collect::<Vec<_>>()
                                    .join(" — "),
                            )
                        ),
                    );
                    row
                };
                row.add_prefix(&check);
                list.append(&row);
                checks.push(check);
            }
            content.append(&list);
        }
        if let Some(err) = &failure {
            content.append(&small_heading(&gettext("Not Checked Yet")));
            content.append(
                &gtk::Label::builder()
                    .label(format!(
                        "{} {}",
                        search_error(err),
                        gettext("These songs stay in Jewelcase for now and are added on Spotify once they're found.")
                    ))
                    .wrap(true)
                    .xalign(0.0)
                    .css_classes(["dim-label", "caption"])
                    .build(),
            );
            let list = boxed_list();
            for track in &unchecked {
                list.append(&{
                    let row = adw::ActionRow::builder().use_markup(false).build();
                    row.set_title(&title_of(*track));
                    row
                });
            }
            content.append(&list);
        }
        if !missing.is_empty() {
            content.append(&small_heading(&gettext(
                "Not on Spotify — Stay in Jewelcase Only",
            )));
            let list = boxed_list();
            for track in &missing {
                list.append(&{
                    let row = adw::ActionRow::builder().use_markup(false).build();
                    row.set_title(&title_of(*track));
                    row
                });
            }
            content.append(&list);
        }
        if content.first_child().is_some() {
            let scrolled = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(320)
                .child(&content)
                .build();
            dialog.set_extra_child(Some(&scrolled));
        }
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("create", &gettext("C_reate")),
        ]);
        dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);
        // Development aid: headless tests can't click.
        let ask =
            !(cfg!(debug_assertions) && std::env::var_os("JEWELCASE_SCREENSHOT_PUBLISH").is_some());
        if ask && dialog.choose_future(Some(parent)).await != "create" {
            return false;
        }
        // Disconnected while the dialog was open.
        if !self.is_connected() {
            self.message(&answer_error(&Error::LoggedOut));
            return false;
        }
        for (check, (item, _, uri, _, _)) in checks.iter().zip(&likely) {
            if check.is_active() {
                sure.push((*item, uri.clone(), true));
            }
        }
        // Created between the sync's other jobs: a sync that read the
        // list of playlists before can't unlink it.
        self.imp().sync.borrow_mut().create.push(Creation {
            id,
            name,
            found: sure,
        });
        self.run_jobs();
        true
    }

    /// "Delete on Spotify…" or "Unfollow…": the playlist leaves the user's
    /// Spotify library (one's own is deleted, restorable on Spotify's
    /// account page for a while). Here it stays as a local playlist
    /// (`keep`, always for one published from here) or goes. Changes still
    /// waiting for it are dropped.
    pub fn remove_from_spotify(&self, id: i64, keep: bool) {
        self.imp().sync.borrow_mut().remove.push((id, keep));
        self.run_jobs();
    }

    async fn remove_playlist(&self, id: i64, keep: bool) {
        let library = JewelcaseApplication::get().library();
        let Some(linked) = library
            .db()
            .and_then(|db| db.linked_playlist(id).ok().flatten())
        else {
            return;
        };
        let name = library
            .playlist(id)
            .map(|p| p.playlist().name.clone())
            .unwrap_or_default();
        let sid = linked.spotify_id.clone();
        match self
            .call(move |client| client.remove_playlist_from_library(&sid))
            .await
        {
            Ok(()) => {
                self.imp()
                    .sync
                    .borrow_mut()
                    .removed
                    .push((linked.spotify_id.clone(), std::time::Instant::now()));
                if let Some(mut db) = library.db() {
                    let result = if keep || linked.source == "local" {
                        db.unlink_playlist(id)
                    } else {
                        db.delete_playlist(id)
                    };
                    if let Err(err) = result {
                        tracing::warn!("Cannot update the removed playlist: {err}");
                    }
                }
                library.reload_playlists();
                // Translators: {} is a playlist name.
                self.message(&gettext("Removed “{}” from Spotify").replace("{}", &name));
            }
            Err(err) => {
                tracing::warn!("Cannot remove a playlist from Spotify: {err}");
                self.message(&match err {
                    Error::Status { status: 403, .. } => gettext(
                        "Spotify didn't allow it; connect again in Preferences → Spotify (Jewelcase needs one more permission), then try again",
                    ),
                    err => answer_error(&err),
                });
            }
        }
    }

    /// Creates the Spotify playlist and links it (a sync job).
    async fn create(&self, creation: Creation) {
        let Creation { id, name, found } = creation;
        self.created_playlist(id, &name, &found).await;
        self.imp().sync.borrow_mut().publishing.remove(&id);
    }

    async fn created_playlist(&self, id: i64, name: &str, sure: &[(i64, String, bool)]) {
        let library = JewelcaseApplication::get().library();
        // Linked meanwhile, or deleted.
        if library
            .playlist(id)
            .is_none_or(|p| p.playlist().spotify_id.is_some())
        {
            return;
        }
        let playlist_name = name.to_owned();
        let created = self
            .call(move |client| client.create_playlist(&playlist_name, "Made with Jewelcase"))
            .await;
        let summary = match created {
            Ok(summary) => summary,
            Err(err) => {
                tracing::warn!("Cannot create the Spotify playlist: {err}");
                self.message(&gettext("The playlist couldn't be created on Spotify"));
                return;
            }
        };
        self.imp()
            .sync
            .borrow_mut()
            .created
            .push((summary.id.clone(), std::time::Instant::now()));
        {
            let Some(mut db) = library.db() else { return };
            let owner = self.imp().account_name.borrow().clone();
            if let Err(err) =
                db.link_playlist(id, &summary.id, &summary.snapshot_id, owner.as_deref())
            {
                tracing::warn!("Cannot link the playlist: {err}");
                return;
            }
            if let Err(err) = db.set_items_spotify(sure) {
                tracing::warn!("Cannot store the playlist's Spotify songs: {err}");
            }
            let uris = db.spotify_uris(id).unwrap_or_default();
            let _ = db.queue_spotify_op(id, &Op::Replace { uris }.to_json(), now());
        }
        library.reload_playlists();
        // Translators: {} is a playlist name.
        self.message(&gettext("Created “{}” on Spotify").replace("{}", name));
        // Sent next (this runs as a job).
        self.imp().sync.borrow_mut().flush = true;
    }
}

/// Songs added one after another (each queued on its own) go as one call
/// of up to 100: at the end, or at positions that follow each other.
fn merge_adds(ops: Vec<(Vec<i64>, Op)>) -> Vec<(Vec<i64>, Op)> {
    const MAX_URIS: usize = 100;
    let mut merged: Vec<(Vec<i64>, Op)> = Vec::new();
    for (ids, op) in ops {
        if let (
            Some((
                last_ids,
                Op::Add {
                    uris: last,
                    position: last_position,
                    sent: false,
                    ..
                },
            )),
            Op::Add {
                uris,
                position,
                sent: false,
                ..
            },
        ) = (merged.last_mut(), &op)
        {
            let follows = match (*last_position, *position) {
                (None, None) => true,
                (Some(a), Some(b)) => b as usize == a as usize + last.len(),
                _ => false,
            };
            if follows && last.len() + uris.len() <= MAX_URIS {
                last.extend(uris.iter().cloned());
                last_ids.extend(ids);
                continue;
            }
        }
        merged.push((ids, op));
    }
    merged
}

/// The snapshot of a playlist whose mirror is known to be wrong: none of
/// Spotify's, so it's read again, also if that fails at first.
const UNREAD: &str = "";

/// Whether the mirror has as many songs as Spotify and those of its first
/// page, in whatever order. Not one that was never read, or had a refused
/// change (`UNREAD`): what differs may be further down.
fn liked_songs_hold(
    snapshot: Option<&str>,
    mirror: &[String],
    first: &jewelcase_spotify::LikedPage,
) -> bool {
    if snapshot.is_none_or(|s| s == UNREAD) {
        return false;
    }
    let mut page = uris_by_place(&first.entries);
    let mut mine = mirror[..page.len().min(mirror.len())].to_vec();
    page.sort_unstable();
    mine.sort_unstable();
    mirror.len() == first.total as usize && mine == page
}

/// The request may have arrived though its answer didn't (a timeout, a
/// reset, Spotify failing on its side).
fn answer_lost(err: &Error) -> bool {
    matches!(err, Error::Http(_)) || err.status().is_some_and(|s| s >= 500)
}

/// Spotify said no to the change itself (not to the login, not busy).
fn refused_change(err: &Error) -> bool {
    matches!(
        err,
        Error::Status {
            status: 400..=499,
            ..
        }
    ) && !matches!(
        err,
        Error::Status {
            status: 401 | 429,
            ..
        }
    )
}

/// Why Spotify couldn't be searched, for the user.
pub fn search_error(err: &Error) -> String {
    request_error(err).unwrap_or_else(|| {
        // Translators: {} is Spotify's own error message.
        gettext("Spotify couldn't be searched ({}).").replace("{}", &err.to_string())
    })
}

/// Why Spotify didn't answer, for the user (an artist's releases, an
/// album).
pub fn answer_error(err: &Error) -> String {
    request_error(err).unwrap_or_else(|| {
        // Translators: {} is Spotify's own error message.
        gettext("Spotify said no ({}).").replace("{}", &err.to_string())
    })
}

/// The reasons that read the same for every request; `None` for
/// Spotify's own error messages.
fn request_error(err: &Error) -> Option<String> {
    Some(match err {
        // Spotify limits how much an app may search; after many searches
        // (matching a large library) it can ask to wait for hours.
        Error::RateLimited(wait) if wait.as_secs() >= 90 => {
            // Translators: {} is a time, e.g. "3 h" or "20 min".
            gettext("Spotify asks Jewelcase to wait {} (too many requests).")
                .replace("{}", &wait_text(*wait))
        }
        Error::RateLimited(_) => {
            gettext("Spotify is busy (too many requests); Jewelcase tries again later.")
        }
        Error::LoggedOut => gettext("Not connected to Spotify; connect in Preferences."),
        Error::Http(_) => gettext("Spotify can't be reached; Jewelcase tries again later."),
        _ => return None,
    })
}

/// "3 h", "20 min".
fn wait_text(wait: std::time::Duration) -> String {
    let minutes = wait.as_secs().div_ceil(60);
    if minutes >= 90 {
        // Translators: hours, e.g. "3 h".
        gettext("{} h").replace("{}", &minutes.div_ceil(60).to_string())
    } else {
        // Translators: minutes, e.g. "20 min".
        gettext("{} min").replace("{}", &minutes.to_string())
    }
}

/// Searches for a library song, most exact first: title and artist as
/// fields, then as plain words (forgiving with punctuation and
/// spellings), then the title alone.
fn search_queries(local: &LocalTrack) -> Vec<String> {
    let title = matching::search_title(&local.title);
    let artists: Vec<String> = [local.artist.as_deref(), local.album_artist.as_deref()]
        .into_iter()
        .flatten()
        .filter_map(|a| {
            jewelcase_core::library::artists::track_artist_names(a)
                .into_iter()
                .next()
        })
        .fold(Vec::new(), |mut list, name| {
            if !list.iter().any(|n: &String| n.eq_ignore_ascii_case(&name)) {
                list.push(name);
            }
            list
        });
    let artist = artists.first().cloned().unwrap_or_default();
    let mut queries = vec![
        format!("track:{} artist:{}", quote(&title), quote(&artist)),
        format!("{title} {artist}"),
    ];
    // "TOMORROW X TOGETHER" on the album, "Yeonjun" on the track.
    if let Some(other) = artists.get(1) {
        queries.push(format!("{title} {other}"));
    }
    queries.push(title);
    queries.dedup();
    queries
}

/// A field value for Spotify's search: quoted when it has spaces.
fn quote(value: &str) -> String {
    let value = value.replace('"', "");
    if value.contains(' ') {
        format!("\"{value}\"")
    } else {
        value
    }
}

fn small_heading(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .css_classes(["heading"])
        .build()
}

fn boxed_list() -> gtk::ListBox {
    gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A playlist's picture is downloaded when Spotify's image changed,
    /// and also when its file is gone under the same key (removed as
    /// Spotify's older data, it never came back).
    #[test]
    fn a_playlist_picture_that_went_is_downloaded_again() {
        assert!(cover_wanted(None, "s1", false));
        assert!(cover_wanted(Some("s0"), "s1", true));
        assert!(cover_wanted(Some("s1"), "s1", false));
        assert!(!cover_wanted(Some("s1"), "s1", true));
    }

    /// "Create on Spotify" did nothing for a playlist whose creation was
    /// still waiting when the account was disconnected.
    #[test]
    fn a_disconnect_forgets_what_was_asked_for() {
        let mut state = SyncState {
            full: true,
            playlists: vec![1],
            ..Default::default()
        };
        state.publishing.insert(2);
        state.create.push(Creation {
            id: 2,
            name: "Trip".into(),
            found: Vec::new(),
        });
        state.remove.push((3, true));
        state.forget_requests();
        assert!(!state.full && state.playlists.is_empty());
        assert!(state.create.is_empty() && state.remove.is_empty());
        assert!(state.publishing.insert(2));
    }

    /// Songs liked together may come back in another order: that's no
    /// reason to read all Liked Songs again.
    #[test]
    fn liked_songs_are_compared_without_their_order() {
        let uris = |ids: &[&str]| ids.iter().map(|i| (*i).to_owned()).collect::<Vec<_>>();
        let page = |ids: &[&str], total| jewelcase_spotify::LikedPage {
            entries: ids
                .iter()
                .map(|id| PlaylistEntry {
                    uri: Some((*id).to_owned()),
                    added_at: None,
                    track: None,
                })
                .collect(),
            total,
            next: None,
        };
        let mine = uris(&["b", "a", "old", "older"]);
        let hold = |page: &_| liked_songs_hold(Some("3:x"), &mine, page);
        assert!(hold(&page(&["a", "b", "old"], 4)));
        assert!(!hold(&page(&["c", "b", "a"], 4)));
        assert!(!hold(&page(&["a", "b", "old"], 5)));
        // Spotify refused a change: the page looks the same, and the mirror
        // may be wrong further down.
        let same = page(&["a", "b", "old"], 4);
        assert!(!liked_songs_hold(Some(UNREAD), &mine, &same));
        // To be read again after an update.
        assert!(!liked_songs_hold(None, &mine, &same));
        assert_ne!(same.snapshot(), UNREAD);
    }

    /// A song Spotify has removed has no URI, but Spotify counts its place.
    #[test]
    fn a_song_behind_a_removed_one_moves_where_spotify_has_it() {
        let entry = |uri: Option<&str>| PlaylistEntry {
            uri: uri.map(str::to_owned),
            added_at: None,
            track: None,
        };
        let remote = [
            entry(Some("spotify:track:a")),
            entry(None),
            entry(Some("spotify:track:b")),
            entry(Some("spotify:track:c")),
        ];
        let mut db = Database::open_in_memory().unwrap();
        let info = SpotifyPlaylistInfo {
            spotify_id: "p".into(),
            name: "P".into(),
            owner: None,
            editable: true,
            readable: true,
            image_url: None,
        };
        let id = db.upsert_spotify_playlist(&info, 1).unwrap();
        let index = matching::MatchIndex::new(Vec::new(), &Default::default());
        db.set_spotify_items(id, &remote_entries(&remote), &index, "s", 2)
            .unwrap();
        assert_eq!(db.spotify_uris(id).unwrap(), uris_by_place(&remote));

        // The last one goes before "b", right behind the gap.
        let (item, _) = db.item_at(id, 3).unwrap().unwrap();
        let start = db.remote_position(item).unwrap().unwrap();
        db.move_playlist_item(id, 3, 2, 3).unwrap();
        let end = db.remote_position(item).unwrap().unwrap();
        let op = Op::moved(start, end, &db.spotify_uris(id).unwrap());
        let expected = Op::Move {
            start: 3,
            before: 2,
            length: 1,
            uri: Some("spotify:track:c".into()),
            after: Some(GONE.into()),
        };
        assert_eq!(op, expected);
        // Placed by song, it's the same place.
        assert_eq!(placed(op, &uris_by_place(&remote)), Some(expected));
    }

    #[test]
    fn songs_added_one_after_another_go_together() {
        let add = |uri: &str, position| Op::Add {
            uris: vec![uri.to_owned()],
            position,
            after: None,
            sent: false,
        };
        let merged = merge_adds(vec![
            (vec![1], add("a", None)),
            (vec![2], add("b", None)),
            (vec![3], add("c", Some(5))),
            (vec![4], add("d", Some(6))),
            (vec![5], add("e", Some(9))),
            (vec![6], Op::Rename { name: "x".into() }),
            (vec![7], add("f", None)),
        ]);
        let shapes: Vec<(Vec<i64>, Vec<String>)> = merged
            .into_iter()
            .map(|(ids, op)| match op {
                Op::Add { uris, .. } => (ids, uris),
                _ => (ids, Vec::new()),
            })
            .collect();
        assert_eq!(
            shapes,
            [
                (vec![1, 2], vec!["a".to_owned(), "b".to_owned()]),
                (vec![3, 4], vec!["c".to_owned(), "d".to_owned()]),
                (vec![5], vec!["e".to_owned()]),
                (vec![6], vec![]),
                (vec![7], vec!["f".to_owned()]),
            ]
        );
    }

    #[test]
    fn only_spotify_refusing_a_change_drops_it() {
        let status = |status| Error::Status {
            status,
            message: String::new(),
            reason: None,
        };
        assert!(refused_change(&status(400)));
        assert!(refused_change(&status(403)));
        assert!(!refused_change(&status(401)));
        assert!(!refused_change(&status(429)));
        assert!(!refused_change(&status(503)));
        assert!(!refused_change(&Error::Auth("server_error".into())));
    }

    #[test]
    fn ops_round_trip() {
        for op in [
            Op::Add {
                uris: vec!["spotify:track:a".into()],
                position: Some(3),
                after: Some("spotify:track:z".into()),
                sent: true,
            },
            Op::Add {
                uris: vec!["spotify:track:a".into()],
                position: None,
                after: None,
                sent: false,
            },
            Op::Remove {
                uris: vec!["spotify:track:b".into()],
                restore: vec![("spotify:track:b".into(), 4)],
            },
            Op::Move {
                start: 1,
                before: 5,
                length: 1,
                uri: Some("spotify:track:c".into()),
                after: None,
            },
            Op::Rename { name: "New".into() },
            Op::Replace { uris: vec![] },
            Op::Cover { key: "cabc".into() },
        ] {
            assert_eq!(Op::parse(&op.to_json()), Some(op));
        }
    }

    fn list(names: &str) -> Vec<String> {
        names.split_whitespace().map(str::to_owned).collect()
    }

    fn placed(op: Op, current: &[String]) -> Option<Op> {
        match op.place(current) {
            Placed::Send(op) => Some(op),
            Placed::Done => None,
        }
    }

    #[test]
    fn an_addition_follows_its_song_when_the_playlist_changed() {
        // Made for "a b c" (x after b); meanwhile "z" was put first.
        let op = Op::add(list("x"), Some(2), &list("a b x c"));
        let current = list("z a b c");
        let op = placed(op, &current).unwrap();
        let mut result = current.clone();
        op.record(&mut result);
        assert_eq!(result, list("z a b x c"));
        // The song it followed is gone: its old place.
        let op = Op::add(list("x"), Some(2), &list("a b x c"));
        let mut result = list("a c");
        placed(op, &result).unwrap().record(&mut result);
        assert_eq!(result, list("a c x"));
    }

    #[test]
    fn an_addition_whose_answer_got_lost_is_not_sent_twice() {
        let unsure = |position| Op::Add {
            uris: list("x"),
            position,
            after: Some("b".into()),
            sent: true,
        };
        assert!(placed(unsure(Some(2)), &list("a b x c")).is_none());
        assert!(placed(unsure(None), &list("a b c x")).is_none());
        // Not there: sent again.
        assert!(placed(unsure(Some(2)), &list("a b c")).is_some());
    }

    #[test]
    fn a_move_follows_its_songs_when_the_playlist_changed() {
        // "a b c d": d moved after a, made for that list.
        let op = Op::moved(3, 1, &list("a d b c"));
        // Meanwhile "z" came first: d still goes after a.
        let current = list("z a b c d");
        let op = placed(op, &current).unwrap();
        let mut result = current.clone();
        op.record(&mut result);
        assert_eq!(result, list("z a d b c"));
        // Moved down: a after c.
        let op = Op::moved(0, 2, &list("b c a d"));
        let current = list("a b c d e");
        let mut result = current.clone();
        placed(op, &current).unwrap().record(&mut result);
        assert_eq!(result, list("b c a d e"));
        // The song is gone, or already there: nothing to send.
        assert!(placed(Op::moved(3, 1, &list("a d b c")), &list("a b c")).is_none());
        assert!(placed(Op::moved(3, 1, &list("a d b c")), &list("a d b c")).is_none());
    }

    /// The first copy's removal was refused, the second's went through and
    /// took both: the first isn't put back.
    #[test]
    fn a_later_removal_settles_a_refused_one() {
        let remove = |uris: &[&str], restore: &[&str]| Op::Remove {
            uris: uris.iter().map(|u| (*u).to_owned()).collect(),
            restore: restore.iter().map(|u| ((*u).to_owned(), 1)).collect(),
        };
        let mut refused = remove(&["a", "b"], &["a", "b"]);
        remove(&["a"], &[]).settles(&mut refused);
        let Op::Remove { uris, restore } = refused else {
            unreachable!()
        };
        assert_eq!(uris, ["b"]);
        assert_eq!(restore, [("b".to_owned(), 1)]);
    }

    /// Refused, and then not read back: Spotify's snapshot hadn't changed, so
    /// the song it never took stayed here.
    #[test]
    fn a_playlist_with_a_refused_change_counts_as_unread() {
        let mut db = Database::open_in_memory().unwrap();
        let id = db
            .upsert_spotify_playlist(
                &SpotifyPlaylistInfo {
                    spotify_id: "p".into(),
                    name: "Mine".into(),
                    owner: None,
                    editable: true,
                    readable: true,
                    image_url: None,
                },
                1,
            )
            .unwrap();
        db.set_snapshot(id, "known").unwrap();
        db.queue_spotify_op(id, "refused", 2).unwrap();
        db.queue_spotify_op(id, "newer", 3).unwrap();
        let refused = db.spotify_ops(id).unwrap()[0].0;
        give_up(&mut db, id, &[refused]).unwrap();
        let linked = db.linked_playlist(id).unwrap().unwrap();
        assert_eq!(linked.snapshot_id.as_deref(), Some(UNREAD));
        let waiting = db.spotify_ops(id).unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].1, "newer");
        // Nor does a later change that goes through make it a read one.
        let latest = Some("new".to_owned());
        assert_eq!(snapshot_for_waiting(&latest, &None, true), None);
    }

    /// A move placed by song couldn't be sent: stored with the new snapshot,
    /// its old position went out at the retry and moved another song.
    #[test]
    fn a_change_that_waits_again_is_placed_again() {
        let latest = Some("new".to_owned());
        let placed = Some(list("z a b"));
        assert_eq!(snapshot_for_waiting(&latest, &placed, false), None);
        assert_eq!(snapshot_for_waiting(&latest, &None, true), None);
        // Nothing changed elsewhere: the positions are those of the latest.
        assert_eq!(snapshot_for_waiting(&latest, &None, false), latest.as_ref());
    }

    #[test]
    fn recording_a_move_matches_spotifys_reorder() {
        let mut current = list("a b c d");
        // Spotify: range_start 0, insert_before 3 → "b c a d".
        Op::Move {
            start: 0,
            before: 3,
            length: 1,
            uri: None,
            after: None,
        }
        .record(&mut current);
        assert_eq!(current, list("b c a d"));
        Op::Move {
            start: 3,
            before: 0,
            length: 1,
            uri: None,
            after: None,
        }
        .record(&mut current);
        assert_eq!(current, list("d b c a"));
    }
}
