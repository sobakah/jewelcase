//! Watches the library folders with inotify (CONCEPT.md §3.1).
//!
//! The watcher only reports that something changed; the caller debounces
//! and runs an incremental scan, which compares modification times.

use std::fs;
use std::path::{Path, PathBuf};

use notify::event::{EventKind, ModifyKind};
use notify::{Config, ErrorKind, RecommendedWatcher, RecursiveMode, Watcher};

pub struct LibraryWatcher {
    _watcher: RecommendedWatcher,
}

impl LibraryWatcher {
    /// Calls `on_change` (from a background thread) when files are created,
    /// changed, moved or removed in `folders`. Missing folders are skipped.
    /// Reads every folder in them, which can take a while.
    pub fn new(folders: &[PathBuf], on_change: impl Fn() + Send + 'static) -> notify::Result<Self> {
        let mut watcher = RecommendedWatcher::new(
            move |result: notify::Result<notify::Event>| match result {
                Ok(event) if is_relevant(&event.kind) && !only_hidden(&event.paths) => on_change(),
                Ok(_) => {}
                Err(err) => tracing::warn!("File watcher error: {err}"),
            },
            Config::default().with_follow_symlinks(false),
        )?;
        for folder in folders.iter().filter(|f| f.is_dir()) {
            if !watch(&mut watcher, folder) {
                break;
            }
        }
        Ok(Self { _watcher: watcher })
    }
}

/// Watches a folder with all in it, except for folders that can't be
/// watched (no permission, as a drive's `lost+found`). False: there are no
/// watches left.
fn watch(watcher: &mut RecommendedWatcher, folder: &Path) -> bool {
    let Err(err) = watcher.watch(folder, RecursiveMode::Recursive) else {
        return true;
    };
    let no_more = matches!(err.kind, ErrorKind::MaxFilesWatch);
    if no_more || err.paths.iter().any(|path| path == folder) {
        tracing::warn!("Cannot watch {}: {err}", folder.display());
        return !no_more;
    }
    // It ended at the first such folder further down. This one is watched;
    // those in it are gone through one by one.
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .all(|entry| watch(watcher, &entry.path()))
}

/// Hidden files are skipped by the scan; writes into one (the NAS pull's
/// `.jcpull-` part files, many a second) needn't put the scan off. The
/// rename into place names the song and counts.
fn only_hidden(paths: &[PathBuf]) -> bool {
    !paths.is_empty()
        && paths.iter().all(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with('.'))
        })
}

fn is_relevant(kind: &EventKind) -> bool {
    match kind {
        EventKind::Create(_) | EventKind::Remove(_) => true,
        EventKind::Modify(ModifyKind::Metadata(_)) => false,
        EventKind::Modify(_) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_into_hidden_files_are_not_changes() {
        let part = PathBuf::from("/music/A/.jcpull-01.flac");
        let song = PathBuf::from("/music/A/01.flac");
        assert!(only_hidden(std::slice::from_ref(&part)));
        assert!(!only_hidden(std::slice::from_ref(&song)));
        // A rename from the part to the song.
        assert!(!only_hidden(&[part, song]));
        assert!(!only_hidden(&[]));
    }

    #[test]
    fn an_unreadable_folder_doesnt_stop_the_others() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        // Several, as the order they are listed in isn't fixed.
        let albums: Vec<PathBuf> = (0..8)
            .map(|i| dir.path().join(format!("{i}/Album")))
            .collect();
        for album in &albums {
            fs::create_dir_all(album).unwrap();
        }
        let locked = dir.path().join("3/lost+found");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let _watcher = LibraryWatcher::new(&[dir.path().to_path_buf()], move || {
            let _ = tx.send(());
        })
        .unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        for album in &albums {
            while rx.try_recv().is_ok() {}
            fs::create_dir(album.join("CD 1")).unwrap();
            let told = rx.recv_timeout(std::time::Duration::from_secs(5));
            assert!(told.is_ok(), "{}", album.display());
        }
    }
}
