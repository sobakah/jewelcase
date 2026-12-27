//! Saved albums, followed artists and discographies from Spotify
//! (CONCEPT.md §9.8). They're shown apart from the library: a shelf above
//! the album and artist grids, an "On Spotify" part on artist pages, and
//! album panels whose songs play from the library when it has them and
//! stream otherwise.

use std::cell::RefCell;
use std::collections::HashMap;

use gettextrs::gettext;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use jewelcase_core::db::{NewRelease, SpotifyAlbum, SpotifyArtist, StoredDiscography};
use jewelcase_core::matching::{Confidence, RemoteTrack};
use jewelcase_spotify::{Client, Error};

use super::Spotify;
use crate::application::JewelcaseApplication;
use crate::objects::TrackObject;

/// The stored first page and the rest, each release once (a release new
/// since the first page moves the others along).
fn after_first_page(first: &[SpotifyAlbum], rest: Vec<SpotifyAlbum>) -> Vec<SpotifyAlbum> {
    let mut albums = first.to_vec();
    for album in rest {
        if !albums.iter().any(|a| a.spotify_id == album.spotify_id) {
            albums.push(album);
        }
    }
    albums
}

/// Discographies are read again after this long: a week, as Spotify
/// counts requests to artists over a day (for all apps on the account),
/// and all of a prolific artist's releases take several (10 each).
const DISCOGRAPHY_AGE_S: i64 = 7 * 24 * 3600;
/// An album's songs are read again after this long (they hardly ever
/// change; the stored ones play meanwhile).
const ALBUM_TRACKS_AGE_S: i64 = 90 * 24 * 3600;
/// An artist name Spotify didn't know is asked again after this long; a
/// found one is kept (*Kept on This Computer* clears it).
const ARTIST_MISS_AGAIN_S: i64 = 30 * 24 * 3600;

/// A kept answer still holds: `limit` seconds, or for ever with `None`.
/// One from the future (a clock set back) doesn't.
fn still_holds(checked: i64, limit: Option<i64>, now: i64) -> bool {
    let age = now - checked;
    age >= 0 && limit.is_none_or(|limit| age < limit)
}

/// A kept name match: found ones for good, misses a month.
fn artist_match_holds(found: bool, checked: i64, now: i64) -> bool {
    still_holds(checked, (!found).then_some(ARTIST_MISS_AGAIN_S), now)
}

/// A song's links as kept: [[artist ID, name], …].
fn links_to_json(links: &TrackLinks) -> String {
    serde_json::to_string(&links.artists).unwrap_or_else(|_| "[]".into())
}

fn links_from_json(album_id: Option<String>, artists: &str) -> Option<TrackLinks> {
    Some(TrackLinks {
        album_id,
        artists: serde_json::from_str(artists).ok()?,
    })
}

/// An artist's releases on Spotify, and when Spotify said so.
pub struct Discography {
    pub albums: Vec<SpotifyAlbum>,
    /// When they were read (Unix seconds).
    pub read: i64,
    /// Spotify couldn't be asked anew (why); these are the stored ones.
    pub problem: Option<String>,
    /// Spotify's count of them all while only the first are here (Show
    /// All reads the rest).
    pub total: Option<u32>,
}

impl Discography {
    fn stored(stored: StoredDiscography, problem: Option<String>) -> Self {
        Self {
            albums: stored.albums,
            read: stored.read,
            problem,
            total: stored.total,
        }
    }
}

/// How much of an artist's releases a page asks Spotify for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Ask {
    /// The stored ones while younger than a week, else the first page.
    #[default]
    Stored,
    /// Ask Spotify Again: as many as the page shows (the first page, or
    /// all of them).
    Again,
    /// Show All: the rest after the first page.
    All,
}

/// What a discography takes from Spotify.
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    /// Nothing: the stored ones do.
    Keep,
    /// The first page (one request).
    Start,
    /// All pages from this offset on; after the first page, added to the
    /// stored ones.
    From(u32),
}

fn plan(stored: Option<&StoredDiscography>, ask: Ask, now: i64) -> Plan {
    const START: u32 = jewelcase_spotify::ARTIST_ALBUMS_START;
    let fresh = stored.filter(|s| now - s.read < DISCOGRAPHY_AGE_S);
    match ask {
        Ask::Stored if fresh.is_some() => Plan::Keep,
        Ask::Stored => Plan::Start,
        Ask::Again => match stored {
            Some(s) if s.total.is_none() && s.albums.len() > START as usize => Plan::From(0),
            _ => Plan::Start,
        },
        Ask::All => match fresh {
            Some(s) if s.total.is_some() => Plan::From(START),
            Some(_) => Plan::Keep,
            None => Plan::From(0),
        },
    }
}

/// Something that can be in the user's Spotify library: a saved album,
/// a followed artist.
#[derive(Debug, Clone)]
pub enum LibraryItem {
    Album(SpotifyAlbum),
    Artist { id: String, name: String },
}

impl LibraryItem {
    fn uri(&self) -> String {
        match self {
            Self::Album(album) => format!("spotify:album:{}", album.spotify_id),
            Self::Artist { id, .. } => format!("spotify:artist:{id}"),
        }
    }

    fn done_text(&self, on: bool) -> String {
        match (self, on) {
            // Translators: {} is an album title.
            (Self::Album(album), true) => {
                gettext("Saved “{}” on Spotify").replace("{}", &album.name)
            }
            (Self::Album(album), false) => {
                gettext("Removed “{}” from your Spotify albums").replace("{}", &album.name)
            }
            // Translators: {} is an artist name.
            (Self::Artist { name, .. }, true) => {
                gettext("Following {} on Spotify").replace("{}", name)
            }
            (Self::Artist { name, .. }, false) => {
                gettext("Unfollowed {} on Spotify").replace("{}", name)
            }
        }
    }
}

#[derive(Default)]
pub struct LibraryState {
    /// Saves and follows on their way (by URI).
    pending: std::collections::HashSet<String>,
    /// How many went through this session: an answer asked for before one
    /// of them doesn't have it.
    changes: u64,
    /// Spotify refused to show saved albums or followed artists: the login
    /// predates those permissions; connecting again grants them.
    pub needs_permission: bool,
    /// Songs of albums opened this session.
    albums: HashMap<String, Vec<jewelcase_spotify::AlbumTrack>>,
    /// Spotify IDs found by name for library artists (`None`: not found).
    artist_ids: HashMap<String, Option<String>>,
    /// Where the pages of songs played this session are, by URI.
    links: HashMap<String, TrackLinks>,
}

/// A Spotify song's album and artists, for the player's links.
#[derive(Debug, Clone, Default)]
pub struct TrackLinks {
    pub album_id: Option<String>,
    /// (Spotify ID, name), the main artist first.
    pub artists: Vec<(String, String)>,
}

/// An album's songs kept this session, else `stored` (the database's),
/// then kept for the session too. The session's list is no longer borrowed
/// when `stored` runs or its answer is put in.
fn kept_album(
    state: &RefCell<LibraryState>,
    album_id: &str,
    stored: impl FnOnce() -> Option<Vec<jewelcase_spotify::AlbumTrack>>,
) -> Option<Vec<jewelcase_spotify::AlbumTrack>> {
    let in_session = state.borrow().albums.get(album_id).cloned();
    if in_session.is_some() {
        return in_session;
    }
    let tracks = stored()?;
    state
        .borrow_mut()
        .albums
        .insert(album_id.to_owned(), tracks.clone());
    Some(tracks)
}

/// What `read` answers, asked again if `changes` went up meanwhile: the
/// answer may be from before that change.
async fn read_unchanged<T, E>(
    changes: impl Fn() -> u64,
    read: impl AsyncFn() -> Result<T, E>,
) -> Result<T, E> {
    loop {
        let before = changes();
        let answer = read().await;
        if answer.is_err() || changes() == before {
            return answer;
        }
    }
}

pub fn album_from(album: &jewelcase_spotify::Album) -> SpotifyAlbum {
    SpotifyAlbum {
        spotify_id: album.id.clone(),
        name: album.name.clone(),
        artist: album.artist_line(),
        artist_ids: album
            .artists
            .iter()
            .filter_map(|(id, _)| id.clone())
            .collect(),
        album_type: album.album_type.clone(),
        year: album.year,
        total_tracks: album.total_tracks,
        image_url: album.image_url.clone(),
        upc: album.upc.clone(),
    }
}

fn artist_from(artist: &jewelcase_spotify::Artist) -> SpotifyArtist {
    SpotifyArtist {
        spotify_id: artist.id.clone(),
        name: artist.name.clone(),
        image_url: artist.image_url.clone(),
        genres: artist.genres.clone(),
    }
}

fn now() -> i64 {
    crate::metadata::now()
}

impl Spotify {
    /// Forgets the answers kept for this session (Preferences → Kept on
    /// This Computer cleared them in the database).
    pub fn forget_kept(&self) {
        let mut library = self.imp().library.borrow_mut();
        library.albums.clear();
        library.artist_ids.clear();
        library.links.clear();
    }

    /// Saved albums and followed artists need a newer login.
    pub fn needs_library_permission(&self) -> bool {
        self.imp().library.borrow().needs_permission
    }

    /// Reads the saved albums and followed artists (with each sync).
    pub(super) async fn sync_library(&self) {
        let library = JewelcaseApplication::get().library();
        let mut urls = Vec::new();
        let albums = self.library_list(Client::saved_albums).await;
        if !self.is_connected() {
            return;
        }
        match &albums {
            Ok(albums) => {
                let albums: Vec<SpotifyAlbum> = albums.iter().map(album_from).collect();
                urls.extend(albums.iter().filter_map(|a| a.image_url.clone()));
                if let Some(mut db) = library.db()
                    && let Err(err) = db.replace_saved_albums(&albums)
                {
                    tracing::warn!("Cannot store the saved Spotify albums: {err}");
                }
            }
            Err(err) => tracing::info!("Cannot read the saved Spotify albums: {err}"),
        }
        let artists = self.library_list(Client::followed_artists).await;
        if !self.is_connected() {
            return;
        }
        match &artists {
            Ok(artists) => {
                let artists: Vec<SpotifyArtist> = artists.iter().map(artist_from).collect();
                urls.extend(artists.iter().filter_map(|a| a.image_url.clone()));
                if let Some(mut db) = library.db()
                    && let Err(err) = db.replace_followed_artists(&artists)
                {
                    tracing::warn!("Cannot store the followed Spotify artists: {err}");
                }
            }
            Err(err) => tracing::info!("Cannot read the followed Spotify artists: {err}"),
        }
        let denied = |err: Option<&Error>| matches!(err, Some(Error::Status { status: 403, .. }));
        let needs_permission = denied(albums.as_ref().err()) || denied(artists.as_ref().err());
        self.imp().library.borrow_mut().needs_permission = needs_permission;
        self.emit_by_name::<()>("library-changed", &[]);
        self.fetch_library_covers(urls);
    }

    /// All of the saved albums or followed artists, as they are after the
    /// saves and follows made here.
    async fn library_list<T: Send + 'static>(
        &self,
        read: fn(&Client) -> jewelcase_spotify::Result<Vec<T>>,
    ) -> jewelcase_spotify::Result<Vec<T>> {
        read_unchanged(|| self.library_changes(), async || self.call(read).await).await
    }

    /// Saves and follows that Spotify took, this session.
    fn library_changes(&self) -> u64 {
        self.imp().library.borrow().changes
    }

    /// Downloads the pictures of these saved albums and followed artists
    /// that aren't there, and shows the sections again as they arrive.
    fn fetch_library_covers(&self, mut urls: Vec<String>) {
        // Only covers not downloaded yet: each batch that arrives shows the
        // sections again, which is wasted work for covers already there.
        let covers = crate::config::cover_cache();
        urls.retain(|url| !covers.has(&super::image_cover_key(url)));
        let spotify = self.downgrade();
        super::fetch_covers_in_batches(urls, move |_| {
            if let Some(spotify) = spotify.upgrade() {
                spotify.emit_by_name::<()>("library-changed", &[]);
            }
        });
    }

    /// Spotify's pictures were removed (expired, or cleared in
    /// Preferences): those the grids show are downloaded again now, not at
    /// the next sync (the playlists' never came back).
    pub fn reload_pictures(&self) {
        self.emit_by_name::<()>("pictures-removed", &[]);
        JewelcaseApplication::get().player().want_covers();
        let urls: Vec<String> = JewelcaseApplication::get()
            .library()
            .db()
            .map(|db| {
                let albums = db.saved_albums().unwrap_or_default();
                let artists = db.followed_artists().unwrap_or_default();
                albums
                    .into_iter()
                    .filter_map(|a| a.image_url)
                    .chain(artists.into_iter().filter_map(|a| a.image_url))
                    .collect()
            })
            .unwrap_or_default();
        self.fetch_library_covers(urls);
        if self.is_connected() {
            let spotify = self.clone();
            glib::spawn_future_local(async move { spotify.load_covers().await });
        }
    }

    /// An artist's releases on Spotify: the stored ones while younger than
    /// a week, else the first page of them anew; Spotify Again and Show All
    /// as `ask` says. Stored ones also stand in when Spotify can't be
    /// asked.
    pub async fn discography(&self, artist_id: &str, ask: Ask) -> Result<Discography, String> {
        let library = JewelcaseApplication::get().library();
        let cached = library
            .db()
            .and_then(|db| db.discography(artist_id).ok().flatten());
        let plan = plan(cached.as_ref(), ask, now());
        if plan == Plan::Keep
            && let Some(cached) = cached
        {
            return Ok(Discography::stored(cached, None));
        }
        let stored = |problem: String| match &cached {
            Some(cached) => Ok(Discography::stored(cached.clone(), Some(problem))),
            None => Err(problem),
        };
        if !self.is_connected() {
            return stored(gettext("Not connected to Spotify; connect in Preferences."));
        }
        let id = artist_id.to_owned();
        let answer = match plan {
            Plan::From(offset) => self
                .call(move |client| client.artist_albums_from(&id, offset))
                .await
                .map(|albums| (albums, None)),
            _ => {
                self.call(move |client| client.artist_albums_start(&id))
                    .await
            }
        };
        match answer {
            Ok((albums, total)) => {
                let mut albums: Vec<SpotifyAlbum> = albums.iter().map(album_from).collect();
                if let (Plan::From(offset), Some(cached)) = (&plan, &cached)
                    && *offset > 0
                {
                    albums = after_first_page(&cached.albums, albums);
                }
                let read = now();
                if let Some(mut db) = library.db()
                    && let Err(err) = db.store_discography(artist_id, &albums, read, total)
                {
                    tracing::warn!("Cannot store a discography: {err}");
                }
                Ok(Discography {
                    albums,
                    read,
                    problem: None,
                    total,
                })
            }
            Err(err) => {
                tracing::warn!("Cannot read the releases of {artist_id}: {err}");
                stored(super::answer_error(&err))
            }
        }
    }

    /// A Spotify artist: stored, else asked for (a page for an artist that
    /// isn't followed).
    pub async fn spotify_artist(&self, artist_id: &str) -> Option<SpotifyArtist> {
        let library = JewelcaseApplication::get().library();
        if let Some(artist) = library
            .db()
            .and_then(|db| db.spotify_artist(artist_id).ok().flatten())
        {
            return Some(artist);
        }
        let id = artist_id.to_owned();
        let artist = artist_from(&self.call(move |client| client.artist(&id)).await.ok()?);
        if let Some(mut db) = library.db() {
            let _ = db.store_spotify_artist(&artist);
        }
        Some(artist)
    }

    /// The Spotify ID of a library artist: from the online lookup
    /// (Wikidata), else a search by name, kept (found ones for good,
    /// "not found" a month).
    pub async fn artist_id_for(
        &self,
        name: &str,
        known: Option<&str>,
    ) -> Result<Option<String>, String> {
        if let Some(id) = known {
            return Ok(Some(id.to_owned()));
        }
        if let Some(found) = self.imp().library.borrow().artist_ids.get(name) {
            return Ok(found.clone());
        }
        let library = JewelcaseApplication::get().library();
        if let Some((found, checked)) = library
            .db()
            .and_then(|db| db.spotify_artist_match(name).ok().flatten())
            && artist_match_holds(found.is_some(), checked, now())
        {
            self.imp()
                .library
                .borrow_mut()
                .artist_ids
                .insert(name.to_owned(), found.clone());
            return Ok(found);
        }
        if !self.is_connected() {
            return Ok(None);
        }
        let query = name.to_owned();
        let found = match self.call(move |client| client.search_artists(&query)).await {
            Ok(artists) => {
                let aliases = JewelcaseApplication::get().library().aliases().clone();
                let wanted = aliases.identity(name).to_lowercase();
                let artist = artists
                    .into_iter()
                    .find(|a| aliases.identity(&a.name).to_lowercase() == wanted);
                // Kept with the picture: no request of its own for it.
                if let Some(artist) = &artist
                    && let Some(mut db) = library.db()
                    && let Err(err) = db.store_spotify_artist(&artist_from(artist))
                {
                    tracing::warn!("Cannot keep the Spotify artist: {err}");
                }
                artist.map(|a| a.id)
            }
            // Asked again next time.
            Err(err) => {
                tracing::info!("Cannot search Spotify for the artist {name}: {err}");
                return Err(super::answer_error(&err));
            }
        };
        if let Some(mut db) = library.db()
            && let Err(err) = db.store_spotify_artist_match(name, found.as_deref(), now())
        {
            tracing::warn!("Cannot keep the artist's Spotify ID: {err}");
        }
        self.imp()
            .library
            .borrow_mut()
            .artist_ids
            .insert(name.to_owned(), found.clone());
        Ok(found)
    }

    /// An album's songs, ready to play: library songs where the library has
    /// them, Spotify songs to stream otherwise. `None` if Spotify can't be
    /// asked.
    pub async fn album_tracks(&self, album_id: &str) -> Option<Vec<TrackObject>> {
        let cached = kept_album(&self.imp().library, album_id, || {
            self.stored_album_tracks(album_id)
        });
        let tracks = match cached {
            Some(tracks) => tracks,
            None => {
                let id = album_id.to_owned();
                match self.call(move |client| client.album(&id)).await {
                    Ok((_, tracks)) => {
                        self.keep_album_tracks(album_id, &tracks);
                        tracks
                    }
                    Err(err) => {
                        tracing::info!("Cannot read the Spotify album {album_id}: {err}");
                        return None;
                    }
                }
            }
        };
        let library = JewelcaseApplication::get().library();
        let index = library.match_index();
        let local: Vec<Option<i64>> = tracks
            .iter()
            .map(|entry| {
                let track = &entry.track;
                index
                    .find(&RemoteTrack {
                        title: track.name.clone(),
                        artists: track.artists.clone(),
                        album: track.album.clone(),
                        duration_ms: track.duration_ms,
                        isrc: track.isrc.clone(),
                    })
                    .filter(|(_, confidence)| *confidence == Confidence::Sure)
                    .map(|(id, _)| id)
            })
            .collect();
        let streamed: Vec<_> = tracks
            .iter()
            .zip(&local)
            .filter(|(_, local)| local.is_none())
            .map(|(entry, _)| crate::spotify::stream_info(&entry.track))
            .collect();
        let mut streamed = library
            .db()?
            .stream_track_ids(&streamed)
            .unwrap_or_default()
            .into_iter();
        let ids: Vec<(i64, &jewelcase_spotify::AlbumTrack)> = tracks
            .iter()
            .zip(local)
            .filter_map(|(entry, local)| Some((local.or_else(|| streamed.next())?, entry)))
            .collect();
        let mut found = library.tracks(&ids.iter().map(|(id, _)| *id).collect::<Vec<_>>());
        Some(
            ids.into_iter()
                .filter_map(|(id, entry)| {
                    let mut track = found
                        .remove(&id)
                        .or_else(|| library.tracks(&[id]).remove(&id))?;
                    // Streamed songs show their place on the album.
                    if id < 0 {
                        track.record.tags.number = Some(entry.number);
                        track.record.tags.disc = Some(entry.disc);
                    }
                    Some(TrackObject::new(track))
                })
                .collect(),
        )
    }

    /// An album's songs as kept in the database, while they hold.
    fn stored_album_tracks(&self, album_id: &str) -> Option<Vec<jewelcase_spotify::AlbumTrack>> {
        let library = JewelcaseApplication::get().library();
        let (json, read) = library.db()?.spotify_album_tracks(album_id).ok()??;
        if !still_holds(read, Some(ALBUM_TRACKS_AGE_S), now()) {
            return None;
        }
        // Written by another version: read anew.
        serde_json::from_str(&json).ok()
    }

    /// Keeps an album's songs for the session and in the database.
    fn keep_album_tracks(&self, album_id: &str, tracks: &[jewelcase_spotify::AlbumTrack]) {
        self.imp()
            .library
            .borrow_mut()
            .albums
            .insert(album_id.to_owned(), tracks.to_vec());
        let library = JewelcaseApplication::get().library();
        if let (Some(mut db), Ok(json)) = (library.db(), serde_json::to_string(tracks))
            && let Err(err) = db.store_spotify_album_tracks(album_id, &json, now())
        {
            tracing::warn!("Cannot keep the album's songs: {err}");
        }
    }

    /// Where a Spotify song's album and artist pages are: kept (they don't
    /// change), else asked once. `None` if Spotify can't be asked.
    pub async fn track_links(&self, uri: &str) -> Option<TrackLinks> {
        if let Some(links) = self.imp().library.borrow().links.get(uri) {
            return Some(links.clone());
        }
        let library = JewelcaseApplication::get().library();
        if let Some(links) = library
            .db()
            .and_then(|db| db.spotify_track_links(uri).ok().flatten())
            .and_then(|(album_id, artists)| links_from_json(album_id, &artists))
        {
            self.imp()
                .library
                .borrow_mut()
                .links
                .insert(uri.to_owned(), links.clone());
            return Some(links);
        }
        let id = uri.strip_prefix("spotify:track:")?.to_owned();
        let track = match self.call(move |client| client.track(&id)).await {
            Ok(track) => track,
            Err(err) => {
                tracing::warn!("Cannot read the Spotify song {uri}: {err}");
                return None;
            }
        };
        let links = TrackLinks {
            album_id: track.album_id.clone(),
            artists: track
                .artist_ids
                .iter()
                .zip(&track.artists)
                .filter_map(|(id, name)| Some((id.clone()?, name.clone())))
                .collect(),
        };
        if let Some(mut db) = library.db()
            && let Err(err) = db.store_spotify_track_links(
                uri,
                links.album_id.as_deref(),
                &links_to_json(&links),
                now(),
            )
        {
            tracing::warn!("Cannot keep the song's links: {err}");
        }
        self.imp()
            .library
            .borrow_mut()
            .links
            .insert(uri.to_owned(), links.clone());
        Some(links)
    }

    /// A Spotify album by ID: stored (saved albums, discographies), else
    /// asked for; its songs are kept for playing it.
    pub async fn album_by_id(&self, album_id: &str) -> Option<SpotifyAlbum> {
        if let Some(album) = self.stored_album(album_id) {
            return Some(album);
        }
        let id = album_id.to_owned();
        match self.call(move |client| client.album(&id)).await {
            Ok((album, tracks)) => {
                self.keep_album_tracks(album_id, &tracks);
                Some(album_from(&album))
            }
            Err(err) => {
                tracing::warn!("Cannot read the Spotify album {album_id}: {err}");
                None
            }
        }
    }

    /// Saved or followed, as Jewelcase last knew.
    pub fn in_library(&self, item: &LibraryItem) -> bool {
        JewelcaseApplication::get()
            .library()
            .db()
            .and_then(|db| match item {
                LibraryItem::Album(album) => db.is_album_saved(&album.spotify_id).ok(),
                LibraryItem::Artist { id, .. } => db.is_artist_followed(id).ok(),
            })
            .unwrap_or(false)
    }

    /// A save or follow on its way to Spotify (its button waits).
    pub fn library_pending(&self, item: &LibraryItem) -> bool {
        self.imp().library.borrow().pending.contains(&item.uri())
    }

    /// Asks Spotify whether the item is saved or followed (it may have
    /// changed in the Spotify app since the last sync).
    pub async fn check_in_library(&self, item: LibraryItem) {
        let uri = item.uri();
        let read = async || {
            let uri = uri.clone();
            self.call(move |client| client.library_contains(&uri)).await
        };
        let Ok(on) = read_unchanged(|| self.library_changes(), read).await else {
            return;
        };
        // One on its way says itself how it ended.
        if !self.library_pending(&item) && on != self.in_library(&item) {
            self.store_in_library(&item, on);
            self.emit_by_name::<()>("library-changed", &[]);
        }
    }

    /// Saves an album or follows an artist, or the other way round; says
    /// so with Undo (which `undo` leaves out, being the undo).
    pub async fn set_in_library(&self, item: LibraryItem, on: bool, undo: bool) {
        let uri = item.uri();
        if !self.imp().library.borrow_mut().pending.insert(uri.clone()) {
            return;
        }
        self.emit_by_name::<()>("library-changed", &[]);
        let call_uri = uri.clone();
        let result = self
            .call(move |client| {
                if on {
                    client.save_to_library(&[call_uri])
                } else {
                    client.remove_from_library(&[call_uri])
                }
            })
            .await;
        self.imp().library.borrow_mut().pending.remove(&uri);
        if let Err(err) = result {
            tracing::warn!("Cannot change {uri} in the Spotify library: {err}");
            self.emit_by_name::<()>("library-changed", &[]);
            self.library_error(&err);
            return;
        }
        self.imp().library.borrow_mut().changes += 1;
        self.store_in_library(&item, on);
        self.emit_by_name::<()>("library-changed", &[]);
        let text = item.done_text(on);
        if !undo {
            self.message(&text);
            return;
        }
        let spotify = self.clone();
        crate::window::undo_toast(&text, move || {
            let spotify = spotify.clone();
            let item = item.clone();
            glib::spawn_future_local(async move { spotify.set_in_library(item, !on, false).await });
        });
    }

    fn store_in_library(&self, item: &LibraryItem, on: bool) {
        let library = JewelcaseApplication::get().library();
        let Some(mut db) = library.db() else {
            return;
        };
        let stored = match item {
            LibraryItem::Album(album) => db.set_album_saved(album, on),
            LibraryItem::Artist { id, name } => db.set_artist_followed(id, name, on),
        };
        if let Err(err) = stored {
            tracing::warn!("Cannot store a change of the Spotify library: {err}");
        }
    }

    /// Spotify albums by Spotify ID, from the database.
    pub fn stored_album(&self, album_id: &str) -> Option<SpotifyAlbum> {
        JewelcaseApplication::get()
            .library()
            .db()
            .and_then(|db| db.spotify_album(album_id).ok().flatten())
    }

    pub fn saved_albums(&self) -> Vec<SpotifyAlbum> {
        JewelcaseApplication::get()
            .library()
            .db()
            .and_then(|db| db.saved_albums().ok())
            .unwrap_or_default()
    }

    pub fn followed_artists(&self) -> Vec<SpotifyArtist> {
        JewelcaseApplication::get()
            .library()
            .db()
            .and_then(|db| db.followed_artists().ok())
            .unwrap_or_default()
    }

    /// Recent releases of the followed artists (from Deezer, §9.8),
    /// newest first.
    pub fn new_releases(&self) -> Vec<NewRelease> {
        let since = jewelcase_metadata::date_string(now() - crate::metadata::NEW_RELEASES_KEPT_S);
        JewelcaseApplication::get()
            .library()
            .db()
            .and_then(|db| db.new_releases(&since).ok())
            .unwrap_or_default()
    }

    /// Looks for new releases (once a day, see `Library`), then shows
    /// them and downloads their covers.
    pub fn check_new_releases(&self) {
        if !self.is_connected() {
            return;
        }
        let spotify = self.downgrade();
        JewelcaseApplication::get()
            .library()
            .check_new_releases(move || {
                let Some(spotify) = spotify.upgrade() else {
                    return;
                };
                spotify.emit_by_name::<()>("library-changed", &[]);
                let covers = crate::config::cover_cache();
                let urls: Vec<String> = spotify
                    .new_releases()
                    .into_iter()
                    .filter_map(|r| r.image_url)
                    .filter(|url| !covers.has(&super::image_cover_key(url)))
                    .collect();
                let spotify = spotify.downgrade();
                super::fetch_covers_in_batches(urls, move |_| {
                    if let Some(spotify) = spotify.upgrade() {
                        spotify.emit_by_name::<()>("library-changed", &[]);
                    }
                });
            });
    }

    /// A new release on Spotify (by barcode, else by title and artist),
    /// remembered once found; one not there yet is asked for again next
    /// time. `Err` when Spotify can't be asked.
    pub async fn new_release_album(
        &self,
        release: &NewRelease,
    ) -> Result<Option<SpotifyAlbum>, String> {
        let library = JewelcaseApplication::get().library();
        if let Some(id) = &release.spotify_album_id
            && let Some(album) = library
                .db()
                .and_then(|db| db.spotify_album(id).ok().flatten())
        {
            return Ok(Some(album));
        }
        let (upc, title, artist) = (
            release.upc.clone(),
            release.title.clone(),
            release.artist.clone(),
        );
        let found = self
            .call(move |client| client.find_album(upc.as_deref(), &title, &artist))
            .await
            .map_err(|err| {
                tracing::info!("Cannot look for a new release on Spotify: {err}");
                super::answer_error(&err)
            })?;
        let album = found.as_ref().map(album_from);
        if let Some(album) = &album
            && let Some(mut db) = library.db()
        {
            if let Err(err) = db.store_spotify_album(album) {
                tracing::warn!("Cannot store a Spotify album: {err}");
            }
            let _ = db.set_new_release_spotify(release.deezer_id, &album.spotify_id);
        }
        Ok(album)
    }
}

impl Spotify {
    /// Why saving or following didn't work, for the user; a login from
    /// before Jewelcase asked for the permission can connect again.
    fn library_error(&self, err: &Error) {
        if matches!(err, Error::Status { status: 403, .. }) {
            let spotify = self.clone();
            crate::window::button_toast(
                &gettext("Spotify needs you to connect again to allow this"),
                &gettext("_Connect Again"),
                10,
                move || {
                    let spotify = spotify.clone();
                    glib::spawn_future_local(async move { spotify.connect().await });
                },
            );
        } else {
            self.message(&super::sync::answer_error(err));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album_track(id: &str) -> jewelcase_spotify::AlbumTrack {
        jewelcase_spotify::AlbumTrack {
            track: jewelcase_spotify::Track {
                id: Some(id.into()),
                ..Default::default()
            },
            disc: 1,
            number: 1,
        }
    }

    #[test]
    fn an_album_from_the_database_is_kept_for_the_session() {
        // Read from the database while the session's list was still
        // borrowed, it panicked (already borrowed).
        let state = RefCell::new(LibraryState::default());
        let songs = kept_album(&state, "a", || {
            assert!(state.try_borrow_mut().is_ok(), "still borrowed");
            Some(vec![album_track("t")])
        });
        assert_eq!(songs.map(|songs| songs.len()), Some(1));
        assert!(state.borrow().albums.contains_key("a"));
        // Next time from the session, the database isn't asked.
        let again = kept_album(&state, "a", || panic!("asked the database"));
        assert!(again.is_some());
        assert_eq!(kept_album(&state, "b", || None), None);
    }

    /// An album saved while the saved ones were being read went from the
    /// grid again: the answer didn't have it yet.
    #[test]
    fn a_list_read_during_a_change_is_read_again() {
        let changes = std::cell::Cell::new(0);
        let reads = std::cell::Cell::new(0);
        let list = futures_lite::future::block_on(read_unchanged(
            || changes.get(),
            async || {
                reads.set(reads.get() + 1);
                if reads.get() == 1 {
                    changes.set(1);
                    return Ok::<_, ()>(vec!["old"]);
                }
                Ok(vec!["saved", "old"])
            },
        ));
        assert_eq!(list, Ok(vec!["saved", "old"]));
        assert_eq!(reads.get(), 2);
    }

    fn album(id: &str) -> SpotifyAlbum {
        SpotifyAlbum {
            spotify_id: id.into(),
            name: id.into(),
            artist: "Stray Kids".into(),
            artist_ids: vec!["skz".into()],
            album_type: "album".into(),
            year: Some(2023),
            total_tracks: 8,
            image_url: None,
            upc: None,
        }
    }

    fn stored(count: usize, read: i64, total: Option<u32>) -> StoredDiscography {
        StoredDiscography {
            albums: (0..count).map(|n| album(&n.to_string())).collect(),
            read,
            total,
        }
    }

    /// An artist page takes one request, not one per 10 releases: 25 pages
    /// took 85 and used up a day's allowance for the whole account.
    #[test]
    fn an_artist_page_reads_one_page_of_releases() {
        let now = 1_000_000_000;
        let week = DISCOGRAPHY_AGE_S;
        assert_eq!(plan(None, Ask::Stored, now), Plan::Start);
        // Read all before (older versions): kept for the week, then
        // only the first page.
        let all = stored(52, now - 60, None);
        assert_eq!(plan(Some(&all), Ask::Stored, now), Plan::Keep);
        let old = stored(52, now - week, None);
        assert_eq!(plan(Some(&old), Ask::Stored, now), Plan::Start);
        // Ask Spotify Again: as many as the page shows.
        assert_eq!(plan(Some(&all), Ask::Again, now), Plan::From(0));
        let first = stored(10, now - 60, Some(52));
        assert_eq!(plan(Some(&first), Ask::Again, now), Plan::Start);
        assert_eq!(
            plan(Some(&stored(4, now, None)), Ask::Again, now),
            Plan::Start
        );
        // Show All: the rest after the first page, unless it's old.
        assert_eq!(plan(Some(&first), Ask::All, now), Plan::From(10));
        let first_old = stored(10, now - week, Some(52));
        assert_eq!(plan(Some(&first_old), Ask::All, now), Plan::From(0));
        assert_eq!(plan(Some(&all), Ask::All, now), Plan::Keep);
    }

    /// Asked once, not every session: albums' songs, songs' links and
    /// artists found by name were forgotten at quit.
    #[test]
    fn kept_answers_hold_their_time() {
        let now = 1_000_000_000;
        let day = 24 * 3600;
        assert!(still_holds(now - 89 * day, Some(ALBUM_TRACKS_AGE_S), now));
        assert!(!still_holds(now - 91 * day, Some(ALBUM_TRACKS_AGE_S), now));
        assert!(still_holds(now - 3000 * day, None, now));
        assert!(!still_holds(now + day, None, now), "a clock set back");
        // A found artist for good, a miss a month.
        assert!(artist_match_holds(true, now - 3000 * day, now));
        assert!(artist_match_holds(false, now - 29 * day, now));
        assert!(!artist_match_holds(false, now - 31 * day, now));
    }

    #[test]
    fn a_songs_links_are_kept_as_json() {
        let links = TrackLinks {
            album_id: Some("al".into()),
            artists: vec![("1".into(), "RM".into()), ("2".into(), "eAeon".into())],
        };
        let back = links_from_json(links.album_id.clone(), &links_to_json(&links)).unwrap();
        assert_eq!(back.artists, links.artists);
        assert_eq!(back.album_id.as_deref(), Some("al"));
        assert!(links_from_json(None, "not json").is_none());
    }

    #[test]
    fn an_albums_songs_are_kept_as_json() {
        let tracks = vec![jewelcase_spotify::AlbumTrack {
            track: jewelcase_spotify::Track {
                uri: "spotify:track:x".into(),
                name: "Song".into(),
                artists: vec!["A".into()],
                artist_ids: vec![Some("a".into())],
                duration_ms: 1000,
                is_playable: true,
                ..Default::default()
            },
            disc: 1,
            number: 2,
        }];
        let json = serde_json::to_string(&tracks).unwrap();
        let back: Vec<jewelcase_spotify::AlbumTrack> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, tracks);
        // A field a later version adds or drops doesn't lose the row.
        let older = r#"[{"track":{"uri":"spotify:track:x","name":"Song"},"disc":1,"number":2}]"#;
        let read: Vec<jewelcase_spotify::AlbumTrack> = serde_json::from_str(older).unwrap();
        assert_eq!(read[0].track.name, "Song");
    }

    #[test]
    fn the_rest_follows_the_first_page_once() {
        let first = vec![album("a"), album("b")];
        // A new release moved "b" to the second page.
        let rest = vec![album("b"), album("c")];
        let ids: Vec<String> = after_first_page(&first, rest)
            .into_iter()
            .map(|a| a.spotify_id)
            .collect();
        assert_eq!(ids, ["a", "b", "c"]);
    }
}
