//! Loads cover and portrait thumbnails made by jewelcase_core's CoverCache.
//!
//! The thumbnails are our own JPEGs, so GDK's built-in loader reads them.
//! Recently used textures are cached; covers repeat a lot in the grid. When
//! the cache is full, the least recently used quarter goes (dropping all of
//! them made scrolling a big library load every cover from disk again).

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;

use gtk::gdk;
use jewelcase_core::library::covers::{CoverCache, CoverSize};

use crate::config;

/// Textures kept in memory.
const CACHE_LIMIT: usize = 400;

/// At most this many covers are read ahead at once: half the cache, so
/// they don't push each other out.
const PRELOAD_LIMIT: usize = CACHE_LIMIT / 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Cover,
    Portrait,
}

/// A map that forgets its least recently used quarter when it's full.
struct Recent<K, V> {
    entries: HashMap<K, (V, u64)>,
    limit: usize,
    /// Counts uses: an entry's stamp is when it was last used.
    clock: u64,
}

impl<K: Hash + Eq + Clone, V: Clone> Recent<K, V> {
    fn new(limit: usize) -> Self {
        Self {
            entries: HashMap::new(),
            limit,
            clock: 0,
        }
    }

    fn get(&mut self, key: &K) -> Option<V> {
        self.clock += 1;
        let clock = self.clock;
        self.entries.get_mut(key).map(|(value, used)| {
            *used = clock;
            value.clone()
        })
    }

    fn insert(&mut self, key: K, value: V) {
        if self.entries.len() >= self.limit && !self.entries.contains_key(&key) {
            let mut stamps: Vec<u64> = self.entries.values().map(|(_, used)| *used).collect();
            stamps.sort_unstable();
            // The quarter used longest ago (at least one).
            let cut = stamps[((self.limit / 4).max(1) - 1).min(stamps.len() - 1)];
            self.entries.retain(|_, (_, used)| *used > cut);
        }
        self.clock += 1;
        self.entries.insert(key, (value, self.clock));
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

type TextureKey = (Kind, String, CoverSize);

thread_local! {
    static CACHE: RefCell<Recent<TextureKey, gdk::Texture>> =
        RefCell::new(Recent::new(CACHE_LIMIT));
    static COVERS: CoverCache = config::cover_cache();
    static PORTRAITS: CoverCache = CoverCache::new(config::portrait_dir());
}

fn path(kind: Kind, key: &str, size: CoverSize) -> std::path::PathBuf {
    match kind {
        Kind::Cover => COVERS.with(|c| c.path(key, size)),
        Kind::Portrait => PORTRAITS.with(|c| c.path(key, size)),
    }
}

fn load(kind: Kind, key: &str, size: CoverSize) -> Option<gdk::Texture> {
    let cache_key = (kind, key.to_owned(), size);
    if let Some(texture) = CACHE.with_borrow_mut(|cache| cache.get(&cache_key)) {
        return Some(texture);
    }
    let path = path(kind, key, size);
    // Not downloaded yet (Spotify covers): not an error, and quiet — big
    // playlists ask for hundreds at once.
    if !path.is_file() {
        return None;
    }
    let texture = match gdk::Texture::from_filename(&path) {
        Ok(texture) => texture,
        Err(err) => {
            tracing::debug!("No thumbnail {}: {err}", path.display());
            return None;
        }
    };
    CACHE.with_borrow_mut(|cache| cache.insert(cache_key, texture.clone()));
    Some(texture)
}

pub fn texture(key: &str, size: CoverSize) -> Option<gdk::Texture> {
    load(Kind::Cover, key, size)
}

/// Whether the cover is there to show (in memory or on disk), without
/// reading it.
pub fn has(key: &str, size: CoverSize) -> bool {
    let cache_key = (Kind::Cover, key.to_owned(), size);
    CACHE.with_borrow(|cache| cache.entries.contains_key(&cache_key))
        || path(Kind::Cover, key, size).is_file()
}

/// As [`texture`], with a cover not in memory read and decoded in a
/// worker thread, for many covers at once (search results).
pub async fn texture_soon(key: &str, size: CoverSize) -> Option<gdk::Texture> {
    let cache_key = (Kind::Cover, key.to_owned(), size);
    if let Some(texture) = CACHE.with_borrow_mut(|cache| cache.get(&cache_key)) {
        return Some(texture);
    }
    let path = path(Kind::Cover, key, size);
    let texture = gtk::gio::spawn_blocking(move || gdk::Texture::from_filename(&path).ok())
        .await
        .ok()
        .flatten()?;
    CACHE.with_borrow_mut(|cache| cache.insert(cache_key, texture.clone()));
    Some(texture)
}

/// Reads the grid-size covers a list is about to show into memory, on
/// several threads at once, so its rows find them there: a list view builds
/// up to 200 rows at a time, and reading their covers one after another on
/// the main thread took 47 ms for a playlist's first rows. The first
/// `PRELOAD_LIMIT` different keys count; a few are left to the rows.
pub fn preload<S: AsRef<str>>(keys: impl IntoIterator<Item = S>) {
    preload_first(keys, PRELOAD_LIMIT);
}

/// As [`preload`], only the first `limit` different keys (at most
/// `PRELOAD_LIMIT`): for a list that builds only what's on screen.
pub fn preload_first<S: AsRef<str>>(keys: impl IntoIterator<Item = S>, limit: usize) {
    let size = CoverSize::Grid;
    let mut seen = std::collections::HashSet::new();
    let wanted: Vec<(String, std::path::PathBuf)> = keys
        .into_iter()
        .map(|key| key.as_ref().to_owned())
        .filter(|key| seen.insert(key.clone()))
        .take(limit.min(PRELOAD_LIMIT))
        .filter(|key| {
            let cache_key = (Kind::Cover, key.clone(), size);
            !CACHE.with_borrow(|cache| cache.entries.contains_key(&cache_key))
        })
        .map(|key| {
            let path = path(Kind::Cover, &key, size);
            (key, path)
        })
        .collect();
    if wanted.len() < 4 {
        return;
    }
    let threads = std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .clamp(1, 8);
    let chunk = wanted.len().div_ceil(threads);
    let read: Vec<(String, gdk::Texture)> = std::thread::scope(|scope| {
        let workers: Vec<_> = wanted
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .filter(|(_, path)| path.is_file())
                        .filter_map(|(key, path)| {
                            Some((key.clone(), gdk::Texture::from_filename(path).ok()?))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .filter_map(|worker| worker.join().ok())
            .flatten()
            .collect()
    });
    CACHE.with_borrow_mut(|cache| {
        for (key, texture) in read {
            cache.insert((Kind::Cover, key, size), texture);
        }
    });
}

pub fn portrait(key: &str, size: CoverSize) -> Option<gdk::Texture> {
    load(Kind::Portrait, key, size)
}

/// The cover's dominant color, if the scanner computed it.
pub fn color(key: &str) -> Option<[u8; 3]> {
    COVERS.with(|covers| covers.color(key))
}

/// A `file://` URI of a cover thumbnail, for MPRIS.
pub fn uri(key: &str, size: CoverSize) -> Option<String> {
    let path = path(Kind::Cover, key, size);
    path.is_file()
        .then(|| gtk::glib::filename_to_uri(&path, None).ok())
        .flatten()
        .map(|uri| uri.to_string())
}

/// Forgets cached textures, e.g. after a rescan replaced thumbnails.
pub fn clear() {
    CACHE.with_borrow_mut(Recent::clear);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A full cache dropped every texture, so the covers on screen were
    /// read from disk again; now only those not used for longest go.
    #[test]
    fn a_full_cache_keeps_what_was_used_recently() {
        let mut cache = Recent::new(8);
        for n in 0..8 {
            cache.insert(n, n);
        }
        // 0 and 1 are used again: the oldest are now 2 and 3.
        assert_eq!(cache.get(&0), Some(0));
        assert_eq!(cache.get(&1), Some(1));
        cache.insert(8, 8);
        assert_eq!(cache.get(&2), None);
        assert_eq!(cache.get(&3), None);
        for kept in [0, 1, 4, 5, 6, 7, 8] {
            assert_eq!(cache.get(&kept), Some(kept), "{kept} stays");
        }
        // Replacing one that's there doesn't make room.
        cache.insert(8, 80);
        assert_eq!(cache.entries.len(), 7);
        assert_eq!(cache.get(&8), Some(80));
    }
}
