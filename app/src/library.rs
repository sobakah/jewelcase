//! The library as the UI sees it: albums in a list model, scans on a
//! background thread, and folder watching (CONCEPT.md §3.1).

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use adw::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::glib::subclass::Signal;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use jewelcase_core::db::LinkedPlaylist;
use jewelcase_core::db::{Album, Database, GONE, PlaylistItem, SearchResults, Track};
use jewelcase_core::library::artists::AlbumRole;
use jewelcase_core::library::artists::Aliases;
use jewelcase_core::library::scanner::{self, ScanProgress, ScanSummary};
use jewelcase_core::library::watch::LibraryWatcher;
use jewelcase_core::playlist_files::{self, Entry as PlaylistFileEntry, Format};
use jewelcase_metadata::{Candidate, PortraitCandidate, Providers};

use crate::application::JewelcaseApplication;
use crate::config::{self, APP_ID};
use crate::library_folders;
use crate::metadata::{self, ArtistChanged, Job, MetadataService};
use crate::objects::{AlbumObject, ArtistObject, PlaylistObject, TrackObject};

/// Changes are collected this long before an incremental scan starts.
const WATCH_DEBOUNCE: Duration = Duration::from_secs(3);

/// The library's albums by artist and barcode, to find a Spotify album's
/// library copy quickly (§9.8).
#[derive(Debug, Default)]
pub struct AlbumIndex {
    entries: Vec<AlbumEntry>,
    by_artist: HashMap<String, Vec<usize>>,
    by_barcode: HashMap<String, Vec<usize>>,
}

#[derive(Debug)]
struct AlbumEntry {
    group: AlbumObject,
    title: String,
    artist: String,
    year: Option<i32>,
    tracks: u32,
    barcode: Option<String>,
}

enum ScanMessage {
    /// lyrembed's aliases, before scanning: the library read again during
    /// the scan matches with them.
    Aliases(Aliases),
    Progress(ScanProgress),
    Done(Result<ScanSummary, String>),
}

/// What the grids show, read from the database (on any thread).
struct LoadedLibrary {
    albums: Vec<jewelcase_core::db::Album>,
    genres: HashMap<i64, Vec<String>>,
    barcodes: HashMap<i64, String>,
    artists: Vec<jewelcase_core::db::Artist>,
    index: jewelcase_core::matching::MatchIndex,
}

/// Once: custom playlist covers from the cache folder, where earlier
/// versions kept them, into the data folder (`config::cover_cache`).
fn move_chosen_covers(db: &mut Database) {
    const KEY: &str = "chosen-covers-moved";
    if db.app_state(KEY).ok().flatten().is_some() {
        return;
    }
    match config::cover_cache().move_chosen_from_cache() {
        Ok(moved) => {
            if moved > 0 {
                tracing::info!("Moved {moved} custom playlist covers out of the cache");
            }
            let _ = db.set_app_state(KEY, "1");
        }
        // Tried again next start.
        Err(err) => tracing::warn!("Cannot move custom playlist covers: {err}"),
    }
}

/// Reads the library and matches the Spotify playlist entries to it again
/// (§9.5), in one place for the main thread and a worker.
fn load_library(db: &mut Database, aliases: &Aliases) -> jewelcase_core::db::Result<LoadedLibrary> {
    let index = jewelcase_core::matching::MatchIndex::new(db.match_tracks()?, aliases);
    rematch_spotify(db, &index);
    Ok(LoadedLibrary {
        albums: db.albums()?,
        genres: db.album_genres()?,
        barcodes: db.album_barcodes()?,
        artists: db.artists()?,
        index,
    })
}

/// Matches the Spotify songs of all playlists again (local ones have some
/// too).
fn rematch_spotify(db: &mut Database, index: &jewelcase_core::matching::MatchIndex) {
    match db.rematch_spotify_items(index) {
        Ok(0) => {}
        Ok(changed) => tracing::info!("{changed} Spotify playlist entries matched again"),
        Err(err) => tracing::warn!("Cannot match Spotify entries: {err}"),
    }
}

/// How long a scan that reads songs or makes covers runs before the banner
/// shows its progress: most scans (the periodic check, a file a tool
/// wrote) end sooner, and a banner shown for a moment pushed the library
/// down and up again with nothing to read.
const SCAN_BANNER_DELAY: Duration = Duration::from_millis(1500);

/// Whether the scan banner shows: `Some(ZERO)` now, `Some(wait)` maybe
/// after `wait` more, `None` not (no scan, or one that only looks for
/// changes: `working` is false until it reads songs or makes covers).
fn scan_banner_due(scanning: bool, working: bool, running: Duration) -> Option<Duration> {
    if !scanning || !working {
        return None;
    }
    Some(SCAN_BANNER_DELAY.saturating_sub(running))
}

/// Whether two genres differ at most in upper and lower case.
pub fn same_genre(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Each genre once, the most frequent first, in its most frequent spelling
/// ("K-Pop" or "K-POP"). Ties go by name: the order must not depend on the
/// order they come in, which changes at every load.
fn merge_genres<'a>(genres: impl Iterator<Item = &'a String>) -> Vec<String> {
    // Lower case → spelling → count.
    let mut counts: HashMap<String, HashMap<&str, u32>> = HashMap::new();
    for genre in genres {
        *counts
            .entry(genre.to_lowercase())
            .or_default()
            .entry(genre)
            .or_default() += 1;
    }
    let mut merged: Vec<(u32, &str)> = counts
        .into_values()
        .filter_map(|spellings| {
            let count = spellings.values().sum();
            let (spelling, _) = spellings
                .into_iter()
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(a.0)))?;
            Some((count, spelling))
        })
        .collect();
    merged.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    merged.into_iter().map(|(_, g)| g.to_owned()).collect()
}

/// How many of the files a scan couldn't read to tell the user about: all
/// after "Rescan Library" (`asked`), else those not told before. A scan
/// tries them again each time, and most scans start by themselves.
fn unread_to_tell(unread: &HashSet<PathBuf>, told: &HashSet<PathBuf>, asked: bool) -> usize {
    if asked {
        unread.len()
    } else {
        unread.difference(told).count()
    }
}

/// How often the library folders are checked without a watcher event.
const PERIODIC_SCAN_S: u32 = 30 * 60;

mod imp {
    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::Library)]
    pub struct Library {
        /// True while a scan runs.
        #[property(get)]
        pub scanning: Cell<bool>,
        /// Shown in the scan banner.
        #[property(get)]
        pub scan_status: RefCell<String>,
        /// When the running scan started, and whether it found work (songs
        /// to read, covers to make): the banner waits for both.
        pub scan_started: Cell<Option<std::time::Instant>>,
        pub scan_working: Cell<bool>,
        /// The files the last scan couldn't read.
        pub unread: RefCell<HashSet<PathBuf>>,

        pub albums: OnceCell<gio::ListStore>,
        pub artists: OnceCell<gio::ListStore>,
        pub playlists: OnceCell<gio::ListStore>,
        pub metadata: OnceCell<Metadata>,
        /// ISRCs are being looked up on MusicBrainz.
        pub isrc_lookup: Cell<bool>,
        /// Counts reloads; an older background reload is dropped.
        pub reload_generation: Cell<u64>,
        /// Related artists are being asked for on ListenBrainz.
        pub related_lookup: Cell<bool>,
        /// New releases are being read from Deezer.
        pub release_check: Cell<bool>,
        /// ListenBrainz asked to wait until then.
        pub related_paused: Cell<Option<std::time::Instant>>,
        pub lookups: RefCell<HashSet<i64>>,
        /// Each album's genres, most common first (filter, album panel).
        pub album_genres: RefCell<HashMap<i64, Vec<String>>>,
        /// The next scan regroups even if nothing changed ("Rescan Library").
        pub force_rescan: Cell<bool>,
        /// See `album_index()`; dropped when the library is read again.
        pub album_index: RefCell<Option<std::rc::Rc<super::AlbumIndex>>>,
        /// See `match_index()`; dropped when the library is read again.
        pub match_index: RefCell<Option<std::rc::Rc<jewelcase_core::matching::MatchIndex>>>,
        /// Barcodes by album, to recognize albums on Spotify (§9.8).
        pub album_barcodes: RefCell<HashMap<i64, String>>,
        /// lyrembed's alias groups, from the last scan (search, artist pages).
        pub aliases: RefCell<Aliases>,
        pub db: OnceCell<RefCell<Database>>,
        pub settings: OnceCell<gio::Settings>,
        pub rescan_pending: Cell<bool>,
        /// Pictures came back under keys the playlists had already: the
        /// next reload makes their objects (and tiles) anew.
        pub playlist_pictures_changed: Cell<bool>,
        pub watcher: RefCell<Option<WatcherHandle>>,
        /// Counts the watchers started; an older one is dropped.
        pub watch_generation: Cell<u64>,
        /// Drives coming and going (a library folder on a USB drive or a
        /// network share mounted later).
        pub volumes: std::cell::OnceCell<gio::VolumeMonitor>,
        pub watch_timeout: RefCell<Option<glib::SourceId>>,
    }

    pub struct WatcherHandle(#[allow(dead_code)] pub LibraryWatcher);

    pub struct Metadata(pub MetadataService);

    impl std::fmt::Debug for Metadata {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("MetadataService")
        }
    }

    impl std::fmt::Debug for WatcherHandle {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("LibraryWatcher")
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Library {
        const NAME: &'static str = "JewelcaseLibrary";
        type Type = super::Library;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Library {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    // Albums were reloaded from the database.
                    Signal::builder("reloaded").build(),
                    // A playlist was created, renamed, changed or deleted.
                    Signal::builder("playlists-changed").build(),
                    // An artist's portrait, links or bio changed.
                    Signal::builder("artist-changed")
                        .param_types([i64::static_type()])
                        .build(),
                    // A message for the user (toast).
                    Signal::builder("message")
                        .param_types([String::static_type()])
                        .build(),
                ]
            })
        }

        fn constructed(&self) {
            self.parent_constructed();
            self.albums
                .set(gio::ListStore::new::<AlbumObject>())
                .expect("set once");
            self.artists
                .set(gio::ListStore::new::<ArtistObject>())
                .expect("set once");
            self.playlists
                .set(gio::ListStore::new::<PlaylistObject>())
                .expect("set once");
        }
    }
}

glib::wrapper! {
    pub struct Library(ObjectSubclass<imp::Library>);
}

impl Library {
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// Opens the database, shows what's in it and starts a scan.
    pub fn start(&self) -> jewelcase_core::db::Result<()> {
        let imp = self.imp();
        // Also there when the database isn't: others ask for them.
        let settings = imp.settings.get_or_init(|| gio::Settings::new(APP_ID));
        let mut db = Database::open(&config::database_path())?;
        move_chosen_covers(&mut db);
        // Here, before the player restores the queue.
        match db.forget_unused_streams() {
            Ok(0) => {}
            Ok(gone) => tracing::info!("Forgot {gone} Spotify songs that were only looked at"),
            Err(err) => tracing::warn!("Cannot forget unused Spotify songs: {err}"),
        }
        assert!(imp.db.set(RefCell::new(db)).is_ok(), "started once");

        settings.connect_changed(
            Some("library-folders"),
            glib::clone!(
                #[weak(rename_to = library)]
                self,
                move |_, _| {
                    library.watch_folders();
                    library.rescan();
                }
            ),
        );
        settings.connect_changed(
            Some("online-metadata"),
            glib::clone!(
                #[weak(rename_to = library)]
                self,
                move |_, _| {
                    // Fresh objects rebind the visible tiles, which then
                    // request their (now online) lookups.
                    library.imp().lookups.borrow_mut().clear();
                    library.reload_artists();
                    // -1: every artist (open pages show or hide links).
                    library.emit_by_name::<()>("artist-changed", &[&-1i64]);
                }
            ),
        );

        let (updates, changes) = async_channel::unbounded::<ArtistChanged>();
        let service = MetadataService::start(updates);
        let _ = imp.metadata.set(imp::Metadata(service));
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = library)]
            self,
            async move {
                while let Ok(ArtistChanged(id)) = changes.recv().await {
                    library.artist_changed(id);
                }
            }
        ));

        self.reload();
        self.watch_folders();
        self.watch_mounts();
        self.rescan();
        // Now and then without a hint from inotify: changes another
        // machine made on a network share aren't reported. A scan that
        // finds nothing changed only compares file times.
        glib::timeout_add_seconds_local(
            PERIODIC_SCAN_S,
            glib::clone!(
                #[weak(rename_to = library)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    library.schedule_rescan();
                    glib::ControlFlow::Continue
                }
            ),
        );
        Ok(())
    }

    /// A drive mounted or unmounted: its folders are watched (inotify can't
    /// watch what wasn't there), and a rescan picks up its songs.
    fn watch_mounts(&self) {
        let monitor = gio::VolumeMonitor::get();
        let changed = glib::clone!(
            #[weak(rename_to = library)]
            self,
            move || {
                library.watch_folders();
                library.schedule_rescan();
            }
        );
        let on_added = changed.clone();
        monitor.connect_mount_added(move |_, _| on_added());
        monitor.connect_mount_removed(move |_, _| changed());
        let _ = self.imp().volumes.set(monitor);
    }

    /// Album groups, in database order (the window sorts them).
    pub fn albums(&self) -> &gio::ListStore {
        self.imp().albums.get().expect("set in constructed()")
    }

    pub fn db(&self) -> Option<std::cell::RefMut<'_, Database>> {
        self.imp().db.get().map(RefCell::borrow_mut)
    }

    pub fn album_tracks(&self, album_id: i64) -> Vec<TrackObject> {
        let Some(db) = self.db() else {
            return Vec::new();
        };
        match db.album_tracks(album_id) {
            Ok(tracks) => tracks.into_iter().map(TrackObject::new).collect(),
            Err(err) => {
                tracing::warn!("Cannot load tracks of album {album_id}: {err}");
                Vec::new()
            }
        }
    }

    pub fn tracks(&self, ids: &[i64]) -> HashMap<i64, Track> {
        let Some(db) = self.db() else {
            return HashMap::new();
        };
        db.tracks(ids).unwrap_or_else(|err| {
            tracing::warn!("Cannot load tracks: {err}");
            HashMap::new()
        })
    }

    /// Reads the library and shows it (on start, where nothing else runs).
    fn reload(&self) {
        let aliases = self.aliases().clone();
        let loaded = match self.db() {
            Some(mut db) => load_library(&mut db, &aliases),
            None => return,
        };
        match loaded {
            Ok(loaded) => self.show_library(loaded),
            Err(err) => tracing::warn!("Cannot load the library: {err}"),
        }
    }

    /// After a scan: the library is read on a worker thread with its own
    /// connection (the window doesn't wait for the queries, nor for
    /// matching Spotify entries again), then shown. A newer reload wins.
    fn reload_in_background(&self) {
        let imp = self.imp();
        let generation = imp.reload_generation.get() + 1;
        imp.reload_generation.set(generation);
        let aliases = self.aliases().clone();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = library)]
            self,
            async move {
                let loaded = gio::spawn_blocking(move || {
                    let mut db =
                        Database::open(&config::database_path()).map_err(|e| e.to_string())?;
                    load_library(&mut db, &aliases).map_err(|e| e.to_string())
                })
                .await
                .unwrap_or_else(|_| Err("the library job failed".into()));
                if library.imp().reload_generation.get() != generation {
                    return;
                }
                match loaded {
                    Ok(loaded) => library.show_library(loaded),
                    Err(err) => tracing::warn!("Cannot load the library: {err}"),
                }
            }
        ));
    }

    /// Puts what `load_library` read into the grids (main thread).
    fn show_library(&self, loaded: LoadedLibrary) {
        let LoadedLibrary {
            albums,
            genres,
            barcodes,
            artists,
            index,
        } = loaded;
        // Group editions, keeping the first-seen order.
        let mut order: Vec<String> = Vec::new();
        let mut groups: HashMap<String, Vec<_>> = HashMap::new();
        for album in albums {
            if !groups.contains_key(&album.group_key) {
                order.push(album.group_key.clone());
            }
            groups
                .entry(album.group_key.clone())
                .or_default()
                .push(album);
        }
        let objects: Vec<AlbumObject> = order
            .into_iter()
            .filter_map(|key| groups.remove(&key))
            .map(|mut versions| {
                // The group's own key is the preferred version (grouping.rs).
                versions.sort_by_key(|a| (a.edition.is_some(), a.edition.clone(), a.id));
                AlbumObject::new(versions)
            })
            .collect();
        self.imp().album_genres.replace(genres);
        self.imp().album_barcodes.replace(barcodes);

        crate::covers::clear();
        // Songs or aliases changed: matched afresh (done in load_library).
        self.imp()
            .match_index
            .replace(Some(std::rc::Rc::new(index)));
        self.imp().album_index.replace(None);
        let artists: Vec<ArtistObject> = artists.into_iter().map(ArtistObject::new).collect();
        let store = self.artists();
        store.splice(0, store.n_items(), &artists);
        self.reload_playlists();
        let store = self.albums();
        store.splice(0, store.n_items(), &objects);
        self.emit_by_name::<()>("reloaded", &[]);
    }

    // Artists (CONCEPT.md §3.3, §4.2, §8) -----------------------------------

    /// An album group's genres (all its versions), most common first.
    pub fn genres_of(&self, album: &AlbumObject) -> Vec<String> {
        let all = self.imp().album_genres.borrow();
        let mut genres: Vec<String> = Vec::new();
        for version in album.versions() {
            for genre in all.get(&version.id).into_iter().flatten() {
                if !genres.iter().any(|g| same_genre(g, genre)) {
                    genres.push(genre.clone());
                }
            }
        }
        genres
    }

    /// All genres in the library, by how many albums have them.
    pub fn all_genres(&self) -> Vec<String> {
        merge_genres(self.imp().album_genres.borrow().values().flatten())
    }

    /// The library indexed for matching Spotify songs (§9.5): built once
    /// per library load, not for every search, album or remote song. Get
    /// it before borrowing the database (building it reads the songs).
    pub fn match_index(&self) -> std::rc::Rc<jewelcase_core::matching::MatchIndex> {
        if let Some(index) = self.imp().match_index.borrow().as_ref() {
            return index.clone();
        }
        let tracks = self
            .db()
            .and_then(|db| db.match_tracks().ok())
            .unwrap_or_default();
        let index = std::rc::Rc::new(jewelcase_core::matching::MatchIndex::new(
            tracks,
            &self.aliases(),
        ));
        self.imp().match_index.replace(Some(index.clone()));
        index
    }

    /// lyrembed's alias groups (empty without lyrembed).
    pub fn aliases(&self) -> std::cell::Ref<'_, Aliases> {
        self.imp().aliases.borrow()
    }

    /// Album artists, by sort name.
    pub fn artists(&self) -> &gio::ListStore {
        self.imp().artists.get().expect("set in constructed()")
    }

    fn reload_artists(&self) {
        let artists = match self.db().map(|db| db.artists()) {
            Some(Ok(artists)) => artists,
            Some(Err(err)) => {
                tracing::warn!("Cannot load artists: {err}");
                return;
            }
            None => return,
        };
        let objects: Vec<ArtistObject> = artists.into_iter().map(ArtistObject::new).collect();
        let store = self.artists();
        store.splice(0, store.n_items(), &objects);
    }

    /// A fresh copy of an artist from the database.
    pub fn artist(&self, id: i64) -> Option<ArtistObject> {
        let artist = self.db()?.artist(id).ok()??;
        Some(ArtistObject::new(artist))
    }

    pub fn artist_albums(&self, artist_id: i64) -> Vec<(Album, AlbumRole)> {
        self.db()
            .and_then(|db| db.artist_albums(artist_id).ok())
            .unwrap_or_default()
    }

    pub fn appears_on(&self, artist_id: i64) -> Vec<TrackObject> {
        self.db()
            .and_then(|db| db.artist_appears_on(artist_id).ok())
            .unwrap_or_default()
            .into_iter()
            .map(TrackObject::new)
            .collect()
    }

    /// The library's album artist for a Spotify artist: by Spotify ID,
    /// else by name (lyrembed's aliases count).
    pub fn artist_for_spotify(&self, spotify_id: &str, name: &str) -> Option<i64> {
        let aliases = self.aliases();
        let wanted = aliases.identity(name);
        let store = self.artists();
        let mut by_name = None;
        for i in 0..store.n_items() {
            let Some(artist) = store.item(i).and_downcast::<ArtistObject>() else {
                continue;
            };
            let artist = artist.artist();
            if artist.meta.spotify_id.as_deref() == Some(spotify_id) {
                return Some(artist.id);
            }
            if by_name.is_none() && aliases.identity(&artist.name) == wanted {
                by_name = Some(artist.id);
            }
        }
        by_name
    }

    /// The album artists of an album: (artist id, name).
    pub fn album_artists(&self, album_id: i64) -> Vec<(i64, String)> {
        self.db()
            .and_then(|db| db.album_artists(album_id).ok())
            .unwrap_or_default()
    }

    /// The library's copy of an album on Spotify, if it has one (§9.8).
    pub fn local_album_for(&self, album: &jewelcase_core::db::SpotifyAlbum) -> Option<AlbumObject> {
        use jewelcase_core::matching::{AlbumFacts, artist_keys, barcode_key, same_album};
        let remote_artists: Vec<String> = album.artist.split(", ").map(str::to_owned).collect();
        let remote = AlbumFacts {
            title: &album.name,
            artists: &remote_artists,
            year: album.year,
            tracks: album.total_tracks,
            barcode: album.upc.as_deref(),
        };
        let index = self.album_index();
        let aliases = self.aliases();
        // Only albums by the same artist (or with the same barcode) are
        // compared, not all of them for every Spotify album.
        let mut candidates: Vec<usize> = artist_keys(&remote_artists, &aliases)
            .iter()
            .filter_map(|key| index.by_artist.get(key))
            .flatten()
            .copied()
            .collect();
        if let Some(code) = album.upc.as_ref().filter(|c| !barcode_key(c).is_empty()) {
            candidates.extend(
                index
                    .by_barcode
                    .get(&barcode_key(code))
                    .into_iter()
                    .flatten(),
            );
        }
        candidates.sort_unstable();
        candidates.dedup();
        let same = candidates.into_iter().filter_map(|i| {
            let entry = &index.entries[i];
            let local = AlbumFacts {
                title: &entry.title,
                artists: std::slice::from_ref(&entry.artist),
                year: entry.year,
                tracks: entry.tracks,
                barcode: entry.barcode.as_deref(),
            };
            Some((same_album(&local, &remote, &aliases)?, entry))
        });
        // The surest, and of those the first.
        same.min_by_key(|(by, _)| std::cmp::Reverse(*by))
            .map(|(_, entry)| entry.group.clone())
    }

    /// The library's albums indexed for `local_album_for` (per reload).
    fn album_index(&self) -> std::rc::Rc<AlbumIndex> {
        use jewelcase_core::matching::{artist_keys, barcode_key};
        if let Some(index) = self.imp().album_index.borrow().as_ref() {
            return index.clone();
        }
        let aliases = self.aliases();
        let barcodes = self.imp().album_barcodes.borrow();
        let mut index = AlbumIndex::default();
        let store = self.albums();
        for group in
            (0..store.n_items()).filter_map(|i| store.item(i).and_downcast::<AlbumObject>())
        {
            for version in group.versions() {
                let position = index.entries.len();
                let barcode = barcodes.get(&version.id).cloned();
                for key in artist_keys(std::slice::from_ref(&version.artist_credit), &aliases) {
                    index.by_artist.entry(key).or_default().push(position);
                }
                if let Some(code) = barcode.as_ref().filter(|c| !barcode_key(c).is_empty()) {
                    index
                        .by_barcode
                        .entry(barcode_key(code))
                        .or_default()
                        .push(position);
                }
                index.entries.push(AlbumEntry {
                    group: group.clone(),
                    title: version.title.clone(),
                    artist: version.artist_credit.clone(),
                    year: version.year,
                    tracks: version.track_count,
                    barcode,
                });
            }
        }
        let index = std::rc::Rc::new(index);
        self.imp().album_index.replace(Some(index.clone()));
        index
    }

    /// The album group containing the album with this ID.
    pub fn album_group(&self, album_id: i64) -> Option<AlbumObject> {
        let store = self.albums();
        (0..store.n_items())
            .filter_map(|i| store.item(i).and_downcast::<AlbumObject>())
            .find(|a| a.versions().iter().any(|v| v.id == album_id))
    }

    fn settings(&self) -> &gio::Settings {
        self.imp().settings.get().expect("set in start()")
    }

    pub fn online_enabled(&self) -> bool {
        self.settings().boolean("online-metadata")
    }

    fn providers(&self) -> Providers {
        let settings = self.settings();
        Providers {
            musicbrainz: true,
            wikidata: settings.boolean("metadata-wikidata"),
            deezer: settings.boolean("metadata-deezer"),
        }
    }

    /// The Spotify account for portraits, when connected and allowed.
    fn portrait_spotify(&self) -> metadata::SpotifyClient {
        if !self.settings().boolean("metadata-spotify") {
            return None;
        }
        let spotify = JewelcaseApplication::get().spotify();
        spotify.is_connected().then(|| spotify.client()).flatten()
    }

    fn send_job(&self, job: Job) {
        if let Some(metadata) = self.imp().metadata.get() {
            metadata.0.send(job);
        }
    }

    /// ISRCs from MusicBrainz for albums whose songs have none, so Spotify
    /// entries match them surely (§9.5). With online lookups on;
    /// one request per album, asked again after half a year. Spotify
    /// entries are matched again afterwards.
    pub fn lookup_isrcs(&self) {
        const AGAIN: i64 = 180 * 24 * 3600;
        if !self.online_enabled() || self.imp().isrc_lookup.get() {
            return;
        }
        let releases = self
            .db()
            .and_then(|db| db.releases_without_isrcs(metadata::now() - AGAIN).ok())
            .unwrap_or_default();
        if releases.is_empty() {
            return;
        }
        self.imp().isrc_lookup.set(true);
        tracing::info!(
            "Looking up ISRCs of {} albums on MusicBrainz",
            releases.len()
        );
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = library)]
            self,
            async move {
                let mut found = 0;
                // One at a time: the worker's other jobs (an open artist
                // page) go in between.
                for release in releases {
                    let (reply, answer) = async_channel::bounded(1);
                    library.send_job(Job::ReleaseIsrcs { release, reply });
                    match answer.recv().await {
                        Ok(Ok(count)) => found += count,
                        Ok(Err(err)) => {
                            // Offline or MusicBrainz busy: the rest waits
                            // for the next sync.
                            tracing::info!("Cannot look up ISRCs: {err}");
                            break;
                        }
                        Err(_) => break,
                    }
                }
                library.imp().isrc_lookup.set(false);
                tracing::info!("MusicBrainz gave {found} ISRCs");
                if found > 0 {
                    library.imp().match_index.replace(None);
                    library.rematch_spotify();
                    library.reload_playlists();
                }
            }
        ));
    }

    /// New releases of the followed Spotify artists from Deezer (§9.8):
    /// with online lookups and `new-releases` on, once a day (after a
    /// check that stopped, at the next try); one artist at a time, so an
    /// open artist page's lookup goes in between. `done` runs when the
    /// check ends.
    pub fn check_new_releases(&self, done: impl FnOnce() + 'static) {
        const KEY: &str = "new-releases-checked";
        const EVERY_S: i64 = 24 * 3600;
        if !self.online_enabled()
            || !self.settings().boolean("new-releases")
            || self.imp().release_check.get()
        {
            return;
        }
        let Some((artists, last)) = self.db().map(|db| {
            (
                db.followed_artists().unwrap_or_default(),
                db.app_state(KEY)
                    .ok()
                    .flatten()
                    .and_then(|v| v.parse::<i64>().ok())
                    .unwrap_or(0),
            )
        }) else {
            return;
        };
        if artists.is_empty() || metadata::now() - last < EVERY_S {
            return;
        }
        self.imp().release_check.set(true);
        tracing::info!(
            "Looking on Deezer for new releases of {} followed artists",
            artists.len()
        );
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = library)]
            self,
            async move {
                let mut found = 0;
                let mut stopped = None;
                for artist in artists {
                    let (reply, answer) = async_channel::bounded(1);
                    library.send_job(Job::ArtistReleases {
                        spotify_id: artist.spotify_id,
                        name: artist.name,
                        reply,
                    });
                    match answer.recv().await {
                        Ok(Ok(count)) => found += count,
                        Ok(Err(err)) => {
                            stopped = Some(err);
                            break;
                        }
                        Err(_) => {
                            stopped = Some("the worker stopped".to_owned());
                            break;
                        }
                    }
                }
                if stopped.is_none() {
                    let (reply, answer) = async_channel::bounded(1);
                    library.send_job(Job::ReleaseBarcodes { reply });
                    stopped = match answer.recv().await {
                        Ok(Ok(())) => None,
                        Ok(Err(err)) => Some(err),
                        Err(_) => Some("the worker stopped".to_owned()),
                    };
                }
                match stopped {
                    Some(err) => tracing::info!("Cannot ask Deezer for new releases now: {err}"),
                    None => {
                        tracing::info!("Deezer has {found} new releases of followed artists");
                        if let Some(mut db) = library.db() {
                            let _ = db.set_app_state(KEY, &metadata::now().to_string());
                        }
                    }
                }
                library.imp().release_check.set(false);
                done();
            }
        ));
    }

    /// Related artists from ListenBrainz for the library's artists (by
    /// MusicBrainz ID), for smart shuffle's "same artist" (§7). With
    /// online lookups and that criterion on; one artist at a time (one
    /// request a second at most), each again after 90 days; after
    /// ListenBrainz asks to wait, an hour at least. Smart shuffle uses
    /// them once they're in.
    pub fn lookup_related_artists(&self) {
        const AGAIN: i64 = 90 * 24 * 3600;
        const BUSY_PAUSE: std::time::Duration = std::time::Duration::from_secs(3600);
        let imp = self.imp();
        if !self.online_enabled()
            || !self.settings().boolean("mix-artist")
            || imp.related_lookup.get()
            || imp
                .related_paused
                .get()
                .is_some_and(|until| std::time::Instant::now() < until)
        {
            return;
        }
        let artists = self
            .db()
            .and_then(|db| db.artists_without_related(metadata::now() - AGAIN).ok())
            .unwrap_or_default();
        if artists.is_empty() {
            return;
        }
        imp.related_lookup.set(true);
        tracing::info!(
            "Asking ListenBrainz for artists related to {}",
            artists.len()
        );
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = library)]
            self,
            async move {
                let mut found = 0;
                for mbid in artists {
                    let (reply, answer) = async_channel::bounded(1);
                    library.send_job(Job::RelatedArtists { mbid, reply });
                    match answer.recv().await {
                        Ok(Ok(count)) => found += count,
                        Ok(Err(metadata::RelatedError::Busy(wait))) => {
                            tracing::info!("ListenBrainz asks to wait; not asking for a while");
                            library
                                .imp()
                                .related_paused
                                .set(Some(std::time::Instant::now() + wait.max(BUSY_PAUSE)));
                            break;
                        }
                        Ok(Err(metadata::RelatedError::Other(err))) => {
                            tracing::info!("Cannot ask ListenBrainz: {err}");
                            break;
                        }
                        Err(_) => break,
                    }
                }
                library.imp().related_lookup.set(false);
                tracing::info!("ListenBrainz gave {found} related artists");
                if found > 0 {
                    JewelcaseApplication::get().player().similarity_changed();
                }
            }
        ));
    }

    /// Looks the artist up (lazily, when shown) unless that was done recently.
    pub fn request_lookup(&self, artist: &ArtistObject) {
        self.request_lookup_with(artist, false);
    }

    /// The artist whose page is open: before the lookups tiles queued.
    pub fn request_lookup_now(&self, artist: &ArtistObject) {
        self.request_lookup_with(artist, true);
    }

    fn request_lookup_with(&self, artist: &ArtistObject, urgent: bool) {
        let meta = &artist.artist().meta;
        let online = self.online_enabled();
        let age = metadata::now() - meta.looked_up.unwrap_or(0);
        let due = match meta.lookup_state.as_deref() {
            None => true,
            Some("offline") => online,
            // A source couldn't answer ("spotify-later": an old name of
            // the same state).
            Some("partial" | "spotify-later") => online && age > metadata::PARTIAL_AGAIN,
            // (Lookups from before Spotify and Deezer had portraits were
            // made due once by migration 019.)
            Some("done") => online && age > metadata::REFRESH_DONE,
            Some(_) => online && age > metadata::REFRESH_FAILED,
        };
        // Queued already (by its tile): an urgent request goes ahead of it.
        let new = self.imp().lookups.borrow_mut().insert(artist.id());
        if due && (new || urgent) {
            self.send_job(Job::Lookup {
                artist_id: artist.id(),
                online,
                providers: self.providers(),
                spotify: self.portrait_spotify(),
                language: metadata::language(),
                urgent,
                again: false,
            });
        }
    }

    /// Looks the artist up again now, optionally as a chosen MusicBrainz artist.
    pub fn lookup_again(&self, artist_id: i64, mbid: Option<&str>) {
        if let Some(mut db) = self.db()
            && let Err(err) = db.reset_artist_lookup(artist_id, mbid)
        {
            tracing::warn!("Cannot reset the lookup of artist {artist_id}: {err}");
        }
        self.imp().lookups.borrow_mut().insert(artist_id);
        self.send_job(Job::Lookup {
            artist_id,
            online: self.online_enabled(),
            providers: self.providers(),
            spotify: self.portrait_spotify(),
            language: metadata::language(),
            urgent: true,
            again: true,
        });
    }

    pub async fn search_artists(&self, name: &str) -> Result<Vec<Candidate>, String> {
        let (reply, answer) = async_channel::bounded(1);
        self.send_job(Job::Search {
            name: name.to_owned(),
            reply,
        });
        answer.recv().await.map_err(|e| e.to_string())?
    }

    /// An artist's most popular songs on Deezer (see Job::PopularSongs).
    pub async fn popular_songs(
        &self,
        key: String,
        name: String,
        titles: Vec<String>,
    ) -> Result<Vec<jewelcase_metadata::DeezerTrack>, String> {
        let (reply, answer) = async_channel::bounded(1);
        self.send_job(Job::PopularSongs {
            key,
            name,
            titles,
            reply,
        });
        answer.recv().await.map_err(|e| e.to_string())?
    }

    /// A Spotify artist's biography: kept (a month, "not found" a week),
    /// else asked for. `None` with online lookups or Wikidata off; the one
    /// kept, however old, when it can't be asked now.
    pub async fn spotify_artist_bio(
        &self,
        spotify_id: &str,
    ) -> Option<jewelcase_core::db::SpotifyArtistBio> {
        if !self.online_enabled() || !self.providers().wikidata {
            return None;
        }
        let language = metadata::language();
        let kept = self
            .db()
            .and_then(|db| db.spotify_artist_bio(spotify_id).ok().flatten());
        if let Some(kept) = &kept
            && metadata::bio_is_fresh(kept, &language, metadata::now())
        {
            return kept.clone().into();
        }
        let (reply, answer) = async_channel::bounded(1);
        self.send_job(Job::SpotifyBio {
            spotify_id: spotify_id.to_owned(),
            language,
            reply,
        });
        match answer.recv().await {
            Ok(Ok(bio)) => Some(bio),
            Ok(Err(err)) => {
                tracing::info!("Cannot look up the biography of {spotify_id}: {err}");
                kept
            }
            Err(_) => kept,
        }
    }

    /// Whether a Spotify artist sings in Cantonese (their genres on
    /// Wikidata): kept (half a year, "not on Wikidata" a month), else asked
    /// for. False with online lookups or Wikidata off, unless kept; the one
    /// kept, however old, when it can't be asked now.
    pub async fn spotify_artist_cantonese(&self, spotify_id: &str) -> bool {
        let kept = self
            .db()
            .and_then(|db| db.spotify_artist_cantonese(spotify_id).ok().flatten());
        if let Some((cantonese, checked)) = kept
            && (metadata::cantonese_is_fresh(cantonese, checked, metadata::now())
                || !self.online_enabled()
                || !self.providers().wikidata)
        {
            return cantonese.unwrap_or(false);
        }
        if !self.online_enabled() || !self.providers().wikidata {
            return false;
        }
        let (reply, answer) = async_channel::bounded(1);
        self.send_job(Job::SpotifyCantonese {
            spotify_id: spotify_id.to_owned(),
            reply,
        });
        match answer.recv().await {
            Ok(Ok(cantonese)) => cantonese.unwrap_or(false),
            Ok(Err(err)) => {
                tracing::info!("Cannot ask Wikidata about {spotify_id}: {err}");
                kept.and_then(|(cantonese, _)| cantonese).unwrap_or(false)
            }
            Err(_) => kept.and_then(|(cantonese, _)| cantonese).unwrap_or(false),
        }
    }

    /// A Deezer song's ISRC.
    pub async fn deezer_isrc(&self, track_id: u64) -> Result<Option<String>, String> {
        let (reply, answer) = async_channel::bounded(1);
        self.send_job(Job::DeezerIsrc { track_id, reply });
        answer.recv().await.map_err(|e| e.to_string())?
    }

    /// An artist's songs you played most: (song, plays).
    pub fn most_played(
        &self,
        artist_id: Option<i64>,
        name: &str,
        limit: usize,
    ) -> Vec<(TrackObject, u32)> {
        let Some(found) = self
            .db()
            .and_then(|db| db.artist_most_played(artist_id, name, limit).ok())
        else {
            return Vec::new();
        };
        let mut tracks = self.tracks(&found.iter().map(|(id, _)| *id).collect::<Vec<_>>());
        found
            .into_iter()
            .filter_map(|(id, plays)| Some((TrackObject::new(tracks.remove(&id)?), plays)))
            .collect()
    }

    /// Portrait candidates from every provider: (portrait key, candidate).
    pub async fn portrait_candidates(
        &self,
        artist_id: i64,
    ) -> Result<Vec<(String, PortraitCandidate)>, String> {
        let (reply, answer) = async_channel::bounded(1);
        self.send_job(Job::Candidates {
            artist_id,
            providers: self.providers(),
            spotify: self.portrait_spotify(),
            reply,
        });
        answer.recv().await.map_err(|e| e.to_string())?
    }

    /// Uses an image file's contents as the artist's portrait.
    pub async fn set_custom_portrait(&self, artist_id: i64, data: Vec<u8>) -> Result<(), String> {
        let (reply, answer) = async_channel::bounded(1);
        self.send_job(Job::SetCustom {
            artist_id,
            data,
            reply,
        });
        answer.recv().await.map_err(|e| e.to_string())?
    }

    /// Uses an already cached portrait (a candidate), or `None` for automatic.
    pub fn choose_portrait(&self, artist_id: i64, key: Option<&str>) {
        if let Some(mut db) = self.db()
            && let Err(err) = db.set_custom_portrait(artist_id, key)
        {
            tracing::warn!("Cannot save the portrait choice: {err}");
        }
        self.artist_changed(artist_id);
    }

    fn artist_changed(&self, id: i64) {
        self.imp().lookups.borrow_mut().remove(&id);
        if let Some(artist) = self.artist(id) {
            let store = self.artists();
            if let Some(position) = (0..store.n_items()).find(|&i| {
                store
                    .item(i)
                    .and_downcast::<ArtistObject>()
                    .is_some_and(|a| a.id() == id)
            }) {
                store.splice(position, 1, &[artist]);
            }
        }
        self.emit_by_name::<()>("artist-changed", &[&id]);
    }

    // Playlists (CONCEPT.md §4.1, §9.5) -------------------------------------

    pub fn playlists(&self) -> &gio::ListStore {
        self.imp().playlists.get().expect("set in constructed()")
    }

    pub fn reload_playlists(&self) {
        let playlists = match self.db().map(|db| db.playlists()) {
            Some(Ok(playlists)) => playlists,
            Some(Err(err)) => {
                tracing::warn!("Cannot load playlists: {err}");
                return;
            }
            None => return,
        };
        let covers = config::cover_cache();
        let mut missing_mosaics = Vec::new();
        let store = self.playlists();
        let old: Vec<PlaylistObject> = (0..store.n_items())
            .filter_map(|i| store.item(i).and_downcast::<PlaylistObject>())
            .collect();
        let mut unchanged: std::collections::HashMap<i64, PlaylistObject> =
            old.iter().map(|p| (p.id(), p.clone())).collect();
        if self.imp().playlist_pictures_changed.take() {
            unchanged.clear();
        }
        let objects: Vec<PlaylistObject> = playlists
            .into_iter()
            .map(|playlist| {
                // Spotify playlists show Spotify's cover (its own image, or
                // its mosaic of the whole playlist), not a mosaic of the
                // few songs that are in the library; so do published ones
                // without a cover of their own (one changed on the phone or
                // on Spotify shows here).
                let spotify = spotify_cover(
                    &playlist.source,
                    playlist.spotify_id.is_some(),
                    playlist.spotify_cover_key.clone(),
                );
                let cover = playlist.custom_cover_key.clone().or(spotify).or_else(|| {
                    let ready = covers.with_thumbnails(&playlist.cover_keys);
                    match ready.len() {
                        // Not loaded yet: Spotify's, if there is one.
                        0 => playlist
                            .spotify_cover_key
                            .clone()
                            .or_else(|| playlist.cover_keys.first().cloned()),
                        1 => ready.into_iter().next(),
                        _ => {
                            let mosaic = covers.mosaic_key(&ready);
                            if covers.has(&mosaic) {
                                Some(mosaic)
                            } else {
                                let first = ready.first().cloned();
                                missing_mosaics.push(ready);
                                first
                            }
                        }
                    }
                });
                // Unchanged: the same object, so its tile stays.
                match unchanged.remove(&playlist.id) {
                    Some(kept) if *kept.playlist() == playlist && kept.cover_key() == cover => kept,
                    _ => PlaylistObject::new(playlist, cover),
                }
            })
            .collect();
        // Only the playlists that changed get new tiles (a sync reloads
        // them often).
        let (start, removed, added) = crate::diff::changed_range(&old, &objects, |a, b| a == b);
        store.splice(start as u32, removed as u32, &objects[start..start + added]);
        self.emit_by_name::<()>("playlists-changed", &[]);

        if !missing_mosaics.is_empty() {
            glib::spawn_future_local(glib::clone!(
                #[weak(rename_to = library)]
                self,
                async move {
                    let made = gio::spawn_blocking(move || {
                        missing_mosaics
                            .iter()
                            .filter(|keys| covers.mosaic(keys).is_ok())
                            .count()
                    })
                    .await
                    .unwrap_or(0);
                    if made > 0 {
                        library.reload_playlists();
                    }
                }
            ));
        }
    }

    /// Reloads the playlists with their tiles made anew: pictures were
    /// downloaded again under the keys they had.
    pub fn reload_playlist_pictures(&self) {
        self.imp().playlist_pictures_changed.set(true);
        self.reload_playlists();
    }

    /// New or removed songs: Spotify entries are matched again (§9.5).
    fn rematch_spotify(&self) {
        let index = self.match_index();
        if let Some(mut db) = self.db() {
            rematch_spotify(&mut db, &index);
        }
    }

    pub fn playlist(&self, id: i64) -> Option<PlaylistObject> {
        let store = self.playlists();
        (0..store.n_items())
            .filter_map(|i| store.item(i).and_downcast::<PlaylistObject>())
            .find(|p| p.id() == id)
    }

    pub fn playlist_items(&self, id: i64) -> Vec<PlaylistItem> {
        self.db()
            .and_then(|db| db.playlist_items(id).ok())
            .unwrap_or_default()
    }

    fn playlist_op(&self, op: impl FnOnce(&mut Database, i64) -> jewelcase_core::db::Result<()>) {
        self.playlist_op_quiet(op);
        self.reload_playlists();
    }

    /// A playlist change without reloading the playlists: for edits that
    /// also queue Spotify changes and reload once afterwards (with "1
    /// change waiting to be sent" in it).
    fn playlist_op_quiet(
        &self,
        op: impl FnOnce(&mut Database, i64) -> jewelcase_core::db::Result<()>,
    ) {
        let result = match self.db() {
            Some(mut db) => op(&mut db, metadata::now()),
            None => return,
        };
        if let Err(err) = result {
            tracing::warn!("Playlist change failed: {err}");
            self.emit_by_name::<()>("message", &[&gettext("The playlist couldn't be changed")]);
        }
    }

    /// Creates a playlist, optionally with tracks; returns its ID.
    pub fn create_playlist(&self, name: &str, tracks: &[i64]) -> Option<i64> {
        let mut created = None;
        self.playlist_op(|db, now| {
            let id = db.create_playlist(name, now)?;
            created = Some(id);
            db.add_to_playlist(id, tracks, None, now)?;
            Ok(())
        });
        created
    }

    /// The playlists that have this song, local or Spotify ones, as itself
    /// or as its Spotify version.
    pub fn playlists_containing(&self, track: &TrackObject) -> Vec<i64> {
        let device_uri = JewelcaseApplication::get()
            .spotify()
            .device_song_uri(track.id());
        // A device's stand-in ID means nothing to the database.
        let id = if device_uri.is_some() { 0 } else { track.id() };
        self.db()
            .and_then(|db| db.playlists_containing(id, device_uri.as_deref()).ok())
            .unwrap_or_default()
    }

    /// Whether a playlist other than Liked Songs has this song (the album
    /// panel's dot), found as in `playlists_containing`.
    pub fn in_a_playlist(&self, track: &TrackObject) -> bool {
        let device_uri = JewelcaseApplication::get()
            .spotify()
            .device_song_uri(track.id());
        let id = if device_uri.is_some() { 0 } else { track.id() };
        self.db()
            .and_then(|db| db.in_a_playlist(id, device_uri.as_deref()).ok())
            .unwrap_or(false)
    }

    /// The playlist's Spotify link, when edits go to Spotify too (§9.6).
    fn spotify_link(&self, id: i64) -> Option<LinkedPlaylist> {
        self.db()?.linked_playlist(id).ok().flatten()
    }

    /// Others' Spotify playlists can't be changed; says so.
    fn refuse_read_only(&self, id: i64) -> bool {
        if self.spotify_link(id).is_none_or(|p| p.editable) {
            return false;
        }
        let message = gettext("Only its owner can change this Spotify playlist");
        self.emit_by_name::<()>("message", &[&message]);
        true
    }

    /// Liked Songs takes and gives songs, but has no name, order or cover
    /// to change (so it isn't `editable`).
    fn is_liked_songs(&self, id: i64) -> bool {
        self.spotify_link(id)
            .is_some_and(|p| p.spotify_id == jewelcase_core::db::LIKED_SONGS)
    }

    /// As `refuse_read_only`, for changes to which songs there are.
    fn refuse_song_change(&self, id: i64) -> bool {
        !self.is_liked_songs(id) && self.refuse_read_only(id)
    }

    /// While a playlist's changes are on their way to Spotify, it waits
    /// for Spotify's answer before taking new ones; says so.
    fn refuse_while_sending(&self, id: i64) -> bool {
        let sending = JewelcaseApplication::get().spotify().is_sending(id);
        if sending {
            let name = self
                .playlist(id)
                .map(|p| p.playlist().name.clone())
                .unwrap_or_default();
            self.emit_by_name::<()>(
                "message",
                // Translators: {} is a playlist name.
                &[
                    &gettext("“{}” is being sent to Spotify; try again in a moment")
                        .replace("{}", &name),
                ],
            );
        }
        sending
    }

    /// An addition at `position` of a linked playlist, as it is now.
    fn spotify_add(&self, id: i64, uris: Vec<String>, position: u32) -> crate::spotify::Op {
        let current = self
            .db()
            .and_then(|db| db.spotify_uris(id).ok())
            .unwrap_or_default();
        crate::spotify::Op::add(uris, Some(position), &current)
    }

    fn queue_spotify_op(&self, id: i64, op: crate::spotify::Op) {
        if let Some(mut db) = self.db()
            && let Err(err) = db.queue_spotify_op(id, &op.to_json(), metadata::now())
        {
            tracing::warn!("Cannot queue a Spotify change: {err}");
        }
        // The caller reloads the playlists once ("1 change waiting").
        JewelcaseApplication::get().spotify().changes_queued();
    }

    /// `announce`: confirm with a toast (not needed where the list shows it).
    pub fn add_to_playlist(&self, id: i64, tracks: &[i64], announce: bool) {
        if self.refuse_song_change(id) || self.refuse_while_sending(id) {
            return;
        }
        let liked = self.is_liked_songs(id);
        let mut added_streams = Vec::new();
        self.playlist_op_quiet(|db, now| {
            added_streams = if liked {
                db.like_songs(id, tracks, now)?
            } else {
                db.add_to_playlist(id, tracks, None, now)?
            };
            Ok(())
        });
        if self.spotify_link(id).is_some() {
            // Spotify songs go to Spotify right away…
            for item in added_streams {
                let found = self.db().and_then(|db| {
                    Some((db.item_uri(item).ok()??, db.remote_position(item).ok()??))
                });
                if let Some((uri, position)) = found {
                    let op = if liked {
                        crate::spotify::Op::like(uri)
                    } else {
                        self.spotify_add(id, vec![uri], position)
                    };
                    self.queue_spotify_op(id, op);
                }
            }
            // …library songs once their Spotify versions are found.
            if tracks.iter().any(|t| *t > 0) {
                JewelcaseApplication::get().spotify().resolve_soon(id, true);
            }
        }
        self.reload_playlists();
        if !announce {
            return;
        }
        let name = self
            .playlist(id)
            .map(|p| p.playlist().name.clone())
            .unwrap_or_default();
        // Translators: {} is a playlist name.
        self.emit_by_name::<()>("message", &[&gettext("Added to “{}”").replace("{}", &name)]);
    }

    pub fn rename_playlist(&self, id: i64, name: &str) {
        if self.refuse_read_only(id) || self.refuse_while_sending(id) {
            self.reload_playlists();
            return;
        }
        self.playlist_op_quiet(|db, now| db.rename_playlist(id, name, now));
        if self.spotify_link(id).is_some() {
            self.queue_spotify_op(
                id,
                crate::spotify::Op::Rename {
                    name: name.to_owned(),
                },
            );
        }
        self.reload_playlists();
    }

    pub fn delete_playlist(&self, id: i64) {
        self.playlist_op(|db, _| db.delete_playlist(id));
    }

    pub fn remove_playlist_item(&self, id: i64, item: i64) {
        if self.refuse_song_change(id) || self.refuse_while_sending(id) {
            return;
        }
        let uri = self
            .spotify_link(id)
            .and_then(|_| self.db()?.item_uri(item).ok().flatten());
        // Spotify removes by URI, and would keep it.
        if uri.as_deref() == Some(GONE) {
            return;
        }
        self.playlist_op_quiet(|db, now| db.remove_playlist_item(id, item, now));
        if let Some(uri) = uri {
            // Spotify removes every occurrence; the others go back in.
            let restore = self
                .db()
                .and_then(|db| db.spotify_uris(id).ok())
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .filter(|(_, u)| *u == uri)
                .map(|(position, u)| (u, position as u32))
                .collect();
            self.queue_spotify_op(
                id,
                crate::spotify::Op::Remove {
                    uris: vec![uri],
                    restore,
                },
            );
        }
        self.reload_playlists();
    }

    /// Removes these entries ("Add to Playlist…" for songs the playlist
    /// has already) at once: Spotify gets one removal per song.
    pub fn remove_playlist_items(&self, id: i64, items: &[i64]) {
        if items.is_empty() || self.refuse_song_change(id) || self.refuse_while_sending(id) {
            return;
        }
        // Spotify removes by URI, and would keep those without one.
        let items: Vec<i64> = {
            let Some(db) = self.db() else { return };
            let gone = |item: &i64| db.item_uri(*item).ok().flatten().as_deref() == Some(GONE);
            items.iter().copied().filter(|item| !gone(item)).collect()
        };
        if items.is_empty() {
            return;
        }
        let uris: Vec<String> = match self.spotify_link(id) {
            Some(_) => {
                let mut uris: Vec<String> = self
                    .db()
                    .map(|db| {
                        items
                            .iter()
                            .filter_map(|item| db.item_uri(*item).ok().flatten())
                            .collect()
                    })
                    .unwrap_or_default();
                uris.sort_unstable();
                uris.dedup();
                uris
            }
            None => Vec::new(),
        };
        self.playlist_op_quiet(|db, now| db.remove_playlist_items(id, &items, now));
        if !uris.is_empty() {
            // Spotify removes every occurrence; entries left go back in.
            let current = self
                .db()
                .and_then(|db| db.spotify_uris(id).ok())
                .unwrap_or_default();
            let restore = current
                .into_iter()
                .enumerate()
                .filter(|(_, u)| uris.contains(u))
                .map(|(position, u)| (u, position as u32))
                .collect();
            self.queue_spotify_op(id, crate::spotify::Op::Remove { uris, restore });
        }
        self.reload_playlists();
        let name = self
            .playlist(id)
            .map(|p| p.playlist().name.clone())
            .unwrap_or_default();
        // Translators: {} is a playlist name.
        self.emit_by_name::<()>(
            "message",
            &[&gettext("Removed from “{}”").replace("{}", &name)],
        );
    }

    pub fn move_playlist_item(&self, id: i64, from: u32, to: u32) {
        if self.refuse_read_only(id) || self.refuse_while_sending(id) {
            self.reload_playlists();
            return;
        }
        // Where Spotify has it, before and after.
        let moved = self.spotify_link(id).and_then(|_| {
            let db = self.db()?;
            let (item, uri) = db.item_at(id, from).ok().flatten()?;
            uri?;
            Some((item, db.remote_position(item).ok().flatten()?))
        });
        self.playlist_op_quiet(|db, now| db.move_playlist_item(id, from, to, now));
        if let Some((item, start)) = moved
            && let Some(end) = self
                .db()
                .and_then(|db| db.remote_position(item).ok().flatten())
            && start != end
        {
            let current = self
                .db()
                .and_then(|db| db.spotify_uris(id).ok())
                .unwrap_or_default();
            self.queue_spotify_op(id, crate::spotify::Op::moved(start, end, &current));
        }
        self.reload_playlists();
    }

    /// A Spotify entry plays this library song (or, `None`, whatever
    /// matching finds) (§9.5).
    pub fn choose_local_match(&self, item: i64, track: Option<i64>) {
        self.playlist_op(|db, _| db.choose_local_match(item, track));
    }

    /// "Always Play from Spotify".
    pub fn pin_spotify(&self, item: i64) {
        self.playlist_op(|db, _| db.pin_spotify(item));
    }

    /// The suggested Spotify track is right: the entry goes to Spotify.
    pub fn accept_spotify_suggestion(&self, id: i64, item: i64, uri: &str) {
        if self.refuse_song_change(id) || self.refuse_while_sending(id) {
            return;
        }
        if self.is_liked_songs(id) {
            let mut added = false;
            self.playlist_op_quiet(|db, now| {
                added = db.set_liked_uri(id, item, uri, true, now)?;
                Ok(())
            });
            if added {
                self.queue_spotify_op(id, crate::spotify::Op::like(uri.to_owned()));
            }
            self.reload_playlists();
            return;
        }
        let linked = self.spotify_link(id).is_some();
        let mut position = None;
        self.playlist_op_quiet(|db, _| {
            // Where it goes on Spotify first: if that can't be read,
            // nothing is changed (not the entry without its add).
            let at = db.remote_position(item)?;
            db.set_item_spotify(item, uri, true)?;
            position = at;
            Ok(())
        });
        if linked && let Some(position) = position {
            let op = self.spotify_add(id, vec![uri.to_owned()], position);
            self.queue_spotify_op(id, op);
        }
        self.reload_playlists();
    }

    /// Drops a suggestion; for Spotify suggestions, the song counts as
    /// not on Spotify from now on.
    pub fn dismiss_suggestion(&self, item: i64, track: Option<i64>, spotify: bool) {
        self.playlist_op(|db, now| {
            db.dismiss_suggestion(item)?;
            if spotify && let Some(track) = track {
                db.set_spotify_version(
                    track,
                    &jewelcase_core::db::SpotifyVersion {
                        uri: None,
                        confidence: None,
                        title: None,
                        artist: None,
                        checked: now,
                    },
                )?;
            }
            Ok(())
        });
    }

    pub fn reset_playlist_cover(&self, id: i64) {
        self.playlist_op(|db, now| db.set_playlist_cover(id, None, now));
    }

    /// Uses an image file as the playlist's cover (decoded by glycin).
    pub async fn set_playlist_cover(&self, id: i64, data: Vec<u8>) -> Result<(), String> {
        if self.refuse_read_only(id) || self.refuse_while_sending(id) {
            return Ok(());
        }
        let key = jewelcase_core::library::covers::cover_key('c', &data);
        let job_key = key.clone();
        gio::spawn_blocking(move || {
            let covers = config::cover_cache();
            if covers.has(&job_key) {
                Ok(())
            } else {
                covers.generate(&job_key, data).map_err(|e| e.to_string())
            }
        })
        .await
        .map_err(|_| "the cover job failed".to_owned())??;
        // Asked again: sending may have started while the image decoded.
        if self.refuse_while_sending(id) {
            return Ok(());
        }
        self.playlist_op_quiet(|db, now| db.set_playlist_cover(id, Some(&key), now));
        // Spotify gets it too, for playlists that are synced and editable.
        if self.spotify_link(id).is_some_and(|p| p.editable) {
            self.queue_spotify_op(id, crate::spotify::Op::Cover { key });
        }
        self.reload_playlists();
        Ok(())
    }

    /// Uses a cover already in the cache as the playlist's cover (one of
    /// its albums' covers, *Change Cover…*); Spotify gets it too, as with
    /// an image file.
    pub fn use_playlist_cover(&self, id: i64, key: &str) {
        if self.refuse_read_only(id) || self.refuse_while_sending(id) {
            return;
        }
        self.playlist_op_quiet(|db, now| db.set_playlist_cover(id, Some(key), now));
        if self.spotify_link(id).is_some_and(|p| p.editable) {
            self.queue_spotify_op(
                id,
                crate::spotify::Op::Cover {
                    key: key.to_owned(),
                },
            );
        }
        self.reload_playlists();
    }

    /// Imports an M3U/M3U8/XSPF file as a new playlist. Returns its ID and
    /// how many entries matched library tracks, of how many.
    pub async fn import_playlist(&self, path: PathBuf) -> Result<(i64, usize, usize), String> {
        let (name, entries) = gio::spawn_blocking(move || playlist_files::read(&path))
            .await
            .map_err(|_| "the import failed".to_owned())?
            .map_err(|e| e.to_string())?;
        let total = entries.len();
        let mut db = self.db().ok_or("no database")?;
        let now = metadata::now();
        let id = db.create_playlist(&name, now).map_err(|e| e.to_string())?;
        let matched = db
            .import_entries(id, &entries, now)
            .map_err(|e| e.to_string())?;
        drop(db);
        self.reload_playlists();
        Ok((id, matched, total))
    }

    /// Writes a playlist as M3U8 or XSPF (by the file's extension).
    pub async fn export_playlist(&self, id: i64, path: PathBuf) -> Result<(), String> {
        let name = self
            .playlist(id)
            .map(|p| p.playlist().name.clone())
            .unwrap_or_default();
        let entries: Vec<PlaylistFileEntry> = self
            .playlist_items(id)
            .into_iter()
            .filter(|item| !item.is_gone())
            .map(|item| PlaylistFileEntry {
                location: item.track.as_ref().map(|t| t.record.path.clone()),
                title: item.title,
                artist: item.artist,
                album: item.album,
                duration_ms: item.duration_ms,
            })
            .collect();
        gio::spawn_blocking(move || {
            let text = match Format::from_path(&path) {
                Format::Xspf => playlist_files::write_xspf(&name, &entries),
                Format::M3u8 => playlist_files::write_m3u8(&entries),
            };
            std::fs::write(&path, text).map_err(|e| e.to_string())
        })
        .await
        .map_err(|_| "the export failed".to_owned())?
    }

    /// Full-text search (FTS5, §4.1).
    pub fn search(&self, query: &str, limit: usize) -> SearchResults {
        self.db()
            .and_then(|db| db.search(query, limit).ok())
            .unwrap_or_default()
    }

    fn folders(&self) -> Vec<PathBuf> {
        self.imp()
            .settings
            .get()
            .map(library_folders::load)
            .unwrap_or_default()
    }

    /// "Rescan Library": everything regrouped, also if no file changed.
    pub fn rescan_all(&self) {
        self.imp().force_rescan.set(true);
        self.rescan();
    }

    /// Starts an incremental scan, or queues one if a scan is running.
    pub fn rescan(&self) {
        let imp = self.imp();
        // The database couldn't be opened (the user was told).
        if imp.db.get().is_none() {
            return;
        }
        if imp.scanning.get() {
            imp.rescan_pending.set(true);
            return;
        }
        imp.scanning.set(true);
        imp.scan_started.set(Some(std::time::Instant::now()));
        imp.scan_working.set(false);
        self.notify_scanning();
        self.set_scan_status(&gettext("Looking for music…"));

        let folders = self.folders();
        let force = imp.force_rescan.take();
        let lyrembed_override = self.settings().string("lyrembed-path").to_string();
        // lyrembed on a server, when it answered (none before the first
        // detection: the cached aliases serve then).
        let server = JewelcaseApplication::get().tools().server();
        let (tx, rx) = async_channel::unbounded();
        std::thread::spawn(move || {
            // Not just PATH: from the GNOME menu, ~/.local/bin is often
            // missing there (§10.0).
            let lyrembed = jewelcase_tools::find_program(
                "lyrembed",
                Some(std::path::Path::new(&lyrembed_override)),
            )
            .or_else(|| jewelcase_tools::find_program("lyrembed", None));
            // lyrembed's service when it's set up (also from a Flatpak),
            // else the program, else lyrembed on a server.
            let text = crate::tools::lyrembed_aliases_over_dbus()
                .or_else(|| lyrembed.as_deref().and_then(Aliases::list_from_program))
                .or_else(|| {
                    let groups = server?.aliases().ok()?;
                    Some(Aliases::groups_to_text(&groups))
                });
            let aliases = Aliases::from_text_cached(text, &config::aliases_cache_path());
            let _ = tx.send_blocking(ScanMessage::Aliases(aliases.clone()));
            let result = Database::open(&config::database_path())
                .map_err(|e| e.to_string())
                .and_then(|mut db| {
                    let covers = config::cover_cache();
                    let progress = |p| {
                        let _ = tx.send_blocking(ScanMessage::Progress(p));
                    };
                    scanner::scan(&mut db, &folders, &aliases, &covers, force, &progress)
                        .map_err(|e| e.to_string())
                });
            let _ = tx.send_blocking(ScanMessage::Done(result));
        });

        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = library)]
            self,
            async move {
                let mut reloaded = false;
                let mut done = false;
                while let Ok(message) = rx.recv().await {
                    match message {
                        ScanMessage::Aliases(aliases) => {
                            let old = library.imp().aliases.replace(aliases);
                            if old != *library.aliases() {
                                // Matched with the new ones from now on.
                                library.imp().match_index.replace(None);
                                library.imp().album_index.replace(None);
                            }
                        }
                        ScanMessage::Progress(ScanProgress::AlbumsReady) => {
                            library.reload_in_background();
                            reloaded = true;
                        }
                        ScanMessage::Progress(progress) => library.show_progress(progress),
                        ScanMessage::Done(result) => {
                            done = true;
                            library.scan_done(result, reloaded, force);
                            break;
                        }
                    }
                }
                // The scan thread ended without a result (it panicked):
                // not left "scanning" for good, which would hold back
                // every later scan.
                if !done {
                    library.scan_done(Err("the scan stopped unexpectedly".into()), reloaded, force);
                }
            }
        ));
    }

    fn show_progress(&self, progress: ScanProgress) {
        let status = match progress {
            // Translators: {done} and {total} are numbers of files.
            ScanProgress::Reading { done, total } => gettext("Reading songs… {done} of {total}")
                .replace("{done}", &done.to_string())
                .replace("{total}", &total.to_string()),
            // Translators: {done} and {total} are numbers of covers.
            ScanProgress::Covers { done, total } => gettext("Preparing covers… {done} of {total}")
                .replace("{done}", &done.to_string())
                .replace("{total}", &total.to_string()),
            ScanProgress::AlbumsReady => return,
        };
        self.imp().scan_working.set(true);
        self.set_scan_status(&status);
    }

    /// Whether the scan banner shows (see `scan_banner_due`).
    pub fn scan_banner_due(&self) -> Option<Duration> {
        let imp = self.imp();
        let running = imp
            .scan_started
            .get()
            .map_or(Duration::ZERO, |started| started.elapsed());
        scan_banner_due(imp.scanning.get(), imp.scan_working.get(), running)
    }

    fn set_scan_status(&self, status: &str) {
        self.imp().scan_status.replace(status.to_owned());
        self.notify_scan_status();
    }

    /// `reloaded`: the regrouped albums are shown already. `asked`: the user
    /// started the scan.
    fn scan_done(&self, result: Result<ScanSummary, String>, reloaded: bool, asked: bool) {
        let imp = self.imp();
        // Read the library again only if the scan changed something (or
        // failed): most scans find nothing new.
        let changed = match &result {
            Ok(summary) => (summary.regrouped && !reloaded) || summary.covers_made > 0,
            Err(_) => true,
        };
        match result {
            Ok(summary) => {
                tracing::info!("Scan finished: {summary:?}");
                let unread = HashSet::from_iter(summary.unread);
                let count = unread_to_tell(&unread, &imp.unread.borrow(), asked);
                imp.unread.replace(unread);
                if count > 0 {
                    // Translators: {} is a number of files.
                    let message = ngettext(
                        "{} file couldn't be read",
                        "{} files couldn't be read",
                        count as u32,
                    )
                    .replace("{}", &count.to_string());
                    self.emit_by_name::<()>("message", &[&message]);
                }
            }
            Err(err) => {
                tracing::warn!("Scan failed: {err}");
                self.emit_by_name::<()>("message", &[&gettext("The library couldn't be scanned")]);
            }
        }
        if changed {
            self.reload_in_background();
        }
        imp.scanning.set(false);
        self.notify_scanning();
        if imp.rescan_pending.take() {
            self.rescan();
        }
    }

    /// Watches the library folders. Setting it up reads every folder in
    /// them, so it's done in the background; a rescan afterwards finds what
    /// changed meanwhile.
    fn watch_folders(&self) {
        let imp = self.imp();
        imp.watcher.replace(None);
        let generation = imp.watch_generation.get() + 1;
        imp.watch_generation.set(generation);
        let folders = self.folders();
        let (tx, rx) = async_channel::unbounded::<()>();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = library)]
            self,
            async move {
                let watcher = gio::spawn_blocking(move || {
                    LibraryWatcher::new(&folders, move || {
                        let _ = tx.try_send(());
                    })
                })
                .await;
                let imp = library.imp();
                if imp.watch_generation.get() != generation {
                    return;
                }
                match watcher {
                    Ok(Ok(watcher)) => {
                        imp.watcher.replace(Some(imp::WatcherHandle(watcher)));
                    }
                    Ok(Err(err)) => {
                        tracing::warn!("Cannot watch the library folders: {err}");
                        return;
                    }
                    Err(_) => return,
                }
                library.schedule_rescan();
                while rx.recv().await.is_ok() {
                    library.schedule_rescan();
                }
            }
        ));
    }

    fn schedule_rescan(&self) {
        let imp = self.imp();
        if let Some(source) = imp.watch_timeout.take() {
            source.remove();
        }
        let source = glib::timeout_add_local_once(
            WATCH_DEBOUNCE,
            glib::clone!(
                #[weak(rename_to = library)]
                self,
                move || {
                    library.imp().watch_timeout.replace(None);
                    library.rescan();
                }
            ),
        );
        imp.watch_timeout.replace(Some(source));
    }
}

impl Default for Library {
    fn default() -> Self {
        Self::new()
    }
}

/// The cover Spotify gives a playlist that shows it: a Spotify playlist, or a local one linked
/// with one (published, here or on the phone).
fn spotify_cover(source: &str, linked: bool, key: Option<String>) -> Option<String> {
    (source == "spotify" || linked).then_some(key).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Also when no playlist is linked with Spotify.
    #[test]
    fn new_files_take_over_spotify_songs_in_local_playlists() {
        let mut db = Database::open_in_memory().unwrap();
        let song = db
            .stream_track_id(&jewelcase_core::db::StreamInfo {
                uri: "spotify:track:h".into(),
                title: "Hello".into(),
                artist: Some("Adele".into()),
                duration_ms: 180_000,
                ..Default::default()
            })
            .unwrap();
        let playlist = db.create_playlist("Mine", 1).unwrap();
        db.add_to_playlist(playlist, &[song], None, 1).unwrap();
        let file = jewelcase_core::db::ScannedFile {
            path: "/m/hello.flac".into(),
            mtime: 1,
            size: 1,
            tags: jewelcase_core::library::tags::TrackTags {
                title: Some("Hello".into()),
                artist: Some("Adele".into()),
                duration_ms: 180_000,
                ..Default::default()
            },
            cover_key: None,
        };
        db.upsert_tracks(&[file], 1).unwrap();
        load_library(&mut db, &Aliases::default()).unwrap();
        let entry = &db.playlist_items(playlist).unwrap()[0];
        assert_eq!(entry.match_state, "matched");
        assert!(entry.track.is_some());
    }

    #[test]
    fn genres_merge_in_their_most_frequent_spelling() {
        let genres = |names: &[&str]| {
            let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            merge_genres(names.iter())
        };
        assert_eq!(
            genres(&["K-POP", "Pop", "K-Pop", "K-Pop"]),
            ["K-Pop", "Pop"]
        );
        // A tie: the same whichever comes first.
        assert_eq!(genres(&["K-Pop", "K-POP"]), genres(&["K-POP", "K-Pop"]));
        assert_eq!(genres(&["CHANSON FRANÇAISE", "Chanson Française"]).len(), 1);
    }

    #[test]
    fn unread_files_are_told_once() {
        let files = |names: &[&str]| names.iter().map(PathBuf::from).collect::<HashSet<_>>();
        let told = files(&["a.flac"]);
        assert_eq!(unread_to_tell(&told, &files(&[]), false), 1);
        assert_eq!(unread_to_tell(&told, &told, false), 0);
        assert_eq!(
            unread_to_tell(&files(&["a.flac", "b.flac"]), &told, false),
            1
        );
        assert_eq!(unread_to_tell(&told, &told, true), 1);
    }

    /// A scan that only looks for changes never shows the banner; one
    /// that reads songs shows it once it has run a while, not at once (it
    /// flashed for a split second at every check).
    #[test]
    fn the_scan_banner_waits_for_a_scan_with_work() {
        let ms = Duration::from_millis;
        assert_eq!(scan_banner_due(true, false, ms(5000)), None);
        assert_eq!(scan_banner_due(false, true, ms(5000)), None);
        assert_eq!(scan_banner_due(true, true, ms(200)), Some(ms(1300)));
        assert_eq!(scan_banner_due(true, true, ms(1500)), Some(Duration::ZERO));
        assert_eq!(scan_banner_due(true, true, ms(9000)), Some(Duration::ZERO));
    }

    #[test]
    fn a_published_playlist_shows_spotifys_cover_too() {
        let key = || Some("s-key".to_owned());
        assert_eq!(spotify_cover("spotify", true, key()), key());
        assert_eq!(spotify_cover("local", true, key()), key());
        assert_eq!(spotify_cover("local", false, key()), None);
        assert_eq!(spotify_cover("local", true, None), None);
    }
}
