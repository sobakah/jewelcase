//! The sync with Jewelcase Mobile through sync files (CONCEPT.md §6.4; the format is Jewelcase
//! Mobile's `docs/SYNC.md`): `sync-folder` is a folder both reach (a cloud folder kept in step,
//! or one copied over USB); Jewelcase writes `jewelcase-sync-<device>.json` there and reads the
//! phone's. It syncs at start, when the window comes back (at most every five minutes), at
//! quit, and with *Sync Now* in Preferences. The merge is `Database::sync` (core).
//!
//! A phone connected over USB (MTP, mounted by GNOME's gvfs) is a sync folder too, when one of
//! its usual folders holds another device's sync file: Jewelcase offers to sync with it, or
//! syncs at once with `sync-connected-phone`.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::Mutex;

use adw::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};
use jewelcase_core::db::sync::{self, Device, SyncDevice, SyncResult};

use crate::application::JewelcaseApplication;
use crate::config::APP_ID;
use crate::window::JewelcaseWindow;

const DUE_SECONDS: i64 = 5 * 60;

/// A device as `sync-devices` keeps it: ID, name, and when its file was written (Unix ms).
type Known = (String, String, i64);
const FORGET_AFTER_MS: i64 = 90 * 24 * 60 * 60 * 1000;

/// Where on a phone's storage Jewelcase Mobile's sync folder usually is: the storage itself,
/// then these folders in it.
const PHONE_FOLDERS: [&str; 3] = ["Music", "Download", "Documents"];

thread_local! {
    /// The last sync's outcome, for Preferences.
    static LAST: RefCell<Option<Result<SyncResult, String>>> = const { RefCell::new(None) };
    static LAST_RUN: Cell<i64> = const { Cell::new(0) };
    /// Full while a sync runs: the next one waits for its place in it.
    static RUNNING: (async_channel::Sender<()>, async_channel::Receiver<()>) =
        async_channel::bounded(1);
    /// The volume monitor, kept for its signals.
    static MONITOR: RefCell<Option<gio::VolumeMonitor>> = const { RefCell::new(None) };
    /// The offers on screen, by the phone's mount root, gone with the phone.
    static OFFERS: RefCell<Vec<(String, adw::Toast)>> = const { RefCell::new(Vec::new()) };
    /// The connected phones with a sync file: mount root, folder and name.
    static PHONES: RefCell<Vec<(String, gio::File, String)>> = const { RefCell::new(Vec::new()) };
    /// The phones being synced with, by mount root.
    static SYNCING: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Held while this device's file is written: at quit, a write from before may still run.
static WRITING: Mutex<()> = Mutex::new(());

/// The last sync's outcome (None: none this session).
pub fn last() -> Option<Result<SyncResult, String>> {
    LAST.with_borrow(Clone::clone)
}

/// When the window comes back: a sync, unless one runs or ran in the last five minutes.
pub fn sync_if_due() {
    let due = glib::real_time() / 1_000_000 - LAST_RUN.get() >= DUE_SECONDS;
    if due && !RUNNING.with(|(running, _)| running.is_full()) {
        glib::spawn_future_local(sync_now());
    }
}

/// The sync folder, if one is set.
fn sync_folder(settings: &gio::Settings) -> Option<gio::File> {
    let folder = PathBuf::from(settings.string("sync-folder").as_str());
    (!folder.as_os_str().is_empty()).then(|| gio::File::for_path(folder))
}

/// Syncs now, if a folder is set.
pub async fn sync_now() {
    if let Some(folder) = sync_folder(&gio::Settings::new(APP_ID)) {
        let _ = sync_with(folder).await;
    }
}

/// Syncs with a folder: read and written away from the main loop (it may be on a phone or a
/// slow network), merged on it. One at a time.
async fn sync_with(folder: gio::File) -> Result<SyncResult, String> {
    let (start, done) = RUNNING.with(Clone::clone);
    let _ = start.send(()).await;
    let result = async {
        let settings = gio::Settings::new(APP_ID);
        let device = device_id(&settings)?;
        let (from, own) = (folder.clone(), sync::file_name(&device));
        let files = gio::spawn_blocking(move || read_files(&from, &own))
            .await
            .map_err(|_| gettext("Reading the other devices’ files failed"))??;
        let (text, result) = merge(&settings, &device, &files)?;
        gio::spawn_blocking(move || write_own(&folder, &device, &text))
            .await
            .map_err(|_| gettext("Writing the sync file failed"))??;
        Ok(result)
    }
    .await;
    let result = finish(result);
    let _ = done.try_recv();
    result
}

/// The sync at quit, when the main loop has ended: everything at once.
pub fn sync_at_quit() {
    let settings = gio::Settings::new(APP_ID);
    let Some(folder) = sync_folder(&settings) else {
        return;
    };
    let result = device_id(&settings).and_then(|device| {
        let files = read_files(&folder, &sync::file_name(&device))?;
        let (text, result) = merge(&settings, &device, &files)?;
        write_own(&folder, &device, &text)?;
        Ok(result)
    });
    let _ = finish(result);
}

fn finish(result: Result<SyncResult, String>) -> Result<SyncResult, String> {
    LAST_RUN.set(glib::real_time() / 1_000_000);
    match &result {
        Ok(done) => {
            tracing::info!(
                "Synced with {:?}, skipped {:?}",
                done.synced(),
                done.skipped
            );
            let found = done
                .devices
                .iter()
                .map(|d| (d.id.clone(), d.name.clone(), d.written))
                .collect();
            let settings = gio::Settings::new(APP_ID);
            let known = known_devices(found, settings.get("sync-devices"), sync::now_ms());
            if let Err(err) = settings.set_value("sync-devices", &known.to_variant()) {
                tracing::warn!("Cannot keep the devices in the sync folder: {err}");
            }
            JewelcaseApplication::get().library().reload_playlists();
        }
        Err(err) => tracing::warn!("The sync with Jewelcase Mobile failed: {err}"),
    }
    LAST.set(Some(result.clone()));
    result
}

/// The devices found in a folder, and those known from another one (a phone over USB beside a
/// cloud folder), newest first. One that didn't write for so long goes; it's back once found.
fn known_devices(mut found: Vec<Known>, before: Vec<Known>, now_ms: i64) -> Vec<Known> {
    for device in before {
        if now_ms - device.2 < FORGET_AFTER_MS && found.iter().all(|f| f.0 != device.0) {
            found.push(device);
        }
    }
    found.sort_by_key(|device| std::cmp::Reverse(device.2));
    found
}

/// The other devices found (newest first), each synced once switched on.
pub fn devices() -> Vec<SyncDevice> {
    let settings = gio::Settings::new(APP_ID);
    let on = synced_devices(&settings);
    settings
        .get::<Vec<(String, String, i64)>>("sync-devices")
        .into_iter()
        .map(|(id, name, written)| SyncDevice {
            synced: on.contains(&id),
            id,
            name,
            written,
        })
        .collect()
}

/// Turns syncing with `device` on (and syncs, to read it now) or off.
pub async fn set_synced(device: &str, on: bool) {
    let settings = gio::Settings::new(APP_ID);
    let mut synced: Vec<String> = synced_devices(&settings)
        .into_iter()
        .filter(|o| o != device)
        .collect();
    if on {
        synced.push(device.to_owned());
    }
    if let Err(err) = settings.set_strv("sync-on-devices", synced) {
        tracing::warn!("Cannot keep the devices synced with: {err}");
    } else if on {
        sync_now().await;
        let file = sync::file_name(device);
        for (root, folder, name) in PHONES.with_borrow(Clone::clone) {
            let on_it = folder.child(&file);
            let there = gio::spawn_blocking(move || on_it.query_exists(gio::Cancellable::NONE));
            if there.await.unwrap_or(false) {
                OFFERS.with(|offers| withdraw(offers, &root, adw::Toast::dismiss));
                sync_with_phone(folder, name, root).await;
            }
        }
    }
}

/// The IDs of the devices synced with: switched on in Preferences (the owner, 2026-11-26: a
/// device found in the folder starts off). The first time, the devices known then and not
/// turned off under the old rule stay on, so a sync that works goes on.
fn synced_devices(settings: &gio::Settings) -> Vec<String> {
    if !settings.boolean("sync-opt-in") {
        let known: Vec<String> = settings
            .get::<Vec<(String, String, i64)>>("sync-devices")
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        let off: Vec<String> = settings
            .strv("sync-off-devices")
            .iter()
            .map(|o| o.to_string())
            .collect();
        let kept = synced_at_opt_in(&known, &off);
        if let Err(err) = settings
            .set_strv("sync-on-devices", kept.as_slice())
            .and_then(|()| settings.set_boolean("sync-opt-in", true))
        {
            tracing::warn!("Cannot keep the devices synced with: {err}");
        }
        return kept;
    }
    settings
        .strv("sync-on-devices")
        .iter()
        .map(|o| o.to_string())
        .collect()
}

/// The devices still synced when syncing becomes opt-in: those `known` then, but those
/// turned `off`.
fn synced_at_opt_in(known: &[String], off: &[String]) -> Vec<String> {
    known
        .iter()
        .filter(|id| !off.contains(id))
        .cloned()
        .collect()
}

/// This installation's name in its sync file: the Devel build's its own, so the other
/// devices tell them apart.
fn device_name() -> &'static str {
    if crate::config::is_development() {
        "Jewelcase (Development)"
    } else {
        "Jewelcase"
    }
}

/// This installation's ID in the sync files, made at the first sync.
fn device_id(settings: &gio::Settings) -> Result<String, String> {
    match settings.string("sync-device").as_str() {
        "" => {
            let id = glib::uuid_string_random().to_string();
            settings
                .set_string("sync-device", &id)
                .map_err(|e| e.to_string())?;
            Ok(id)
        }
        id => Ok(id.to_owned()),
    }
}

/// Merges the other devices' files into the library and returns this device's file.
fn merge(
    settings: &gio::Settings,
    device: &str,
    files: &[(String, String)],
) -> Result<(String, SyncResult), String> {
    // lyrembed's alias list as last read, for the phone's matching.
    let aliases = std::fs::read_to_string(crate::config::aliases_cache_path()).ok();
    let folders = crate::library_folders::load(settings);
    let library = JewelcaseApplication::get().library();
    let Some(mut db) = library.db() else {
        return Err(gettext("The library isn’t open"));
    };
    let synced = synced_devices(settings);
    db.sync(
        &Device {
            id: device,
            name: device_name(),
        },
        files,
        |id| synced.iter().any(|s| s == id),
        &folders,
        aliases.as_deref(),
        sync::now_ms(),
    )
    .map_err(|e| e.to_string())
}

fn is_sync_file(name: &str) -> bool {
    name.starts_with(sync::PREFIX) && name.ends_with(sync::SUFFIX)
}

/// The sync files in a folder (name and text), through GIO: a local folder or one on a phone.
fn read_files(folder: &gio::File, own: &str) -> Result<Vec<(String, String)>, String> {
    let mut files = Vec::new();
    for name in file_names(folder)? {
        // This device's own isn't merged: not read from a slow phone.
        if !is_sync_file(&name) || name == own {
            continue;
        }
        let text = folder
            .child(&name)
            .load_contents(gio::Cancellable::NONE)
            .map_err(|e| e.to_string())
            .and_then(|(bytes, _)| String::from_utf8(bytes.to_vec()).map_err(|e| e.to_string()));
        match text {
            Ok(text) => files.push((name, text)),
            Err(err) => tracing::warn!("Cannot read {name}: {err}"),
        }
    }
    Ok(files)
}

fn file_names(folder: &gio::File) -> Result<Vec<String>, String> {
    let children = folder
        .enumerate_children(
            gio::FILE_ATTRIBUTE_STANDARD_NAME,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .map_err(|e| format!("{}: {e}", folder.parse_name()))?;
    Ok(children
        .flatten()
        .map(|info| info.name().to_string_lossy().into_owned())
        .collect())
}

/// Writes this device's file. On a local folder a temporary file is moved into place, so a
/// reader never sees half of it. On a phone (`mtp://`, or a FUSE path over it: gvfs's, or the
/// portal's when the sync folder is on the phone) renames can't be trusted: gvfs's MTP backend
/// keeps the old name pointing at the renamed file, so the next sync's write to the temporary
/// file went into this one and its move deleted both. There the file is deleted and written
/// anew, without a rename.
fn write_own(folder: &gio::File, device: &str, text: &str) -> Result<(), String> {
    let fs_type = folder
        .query_filesystem_info(gio::FILE_ATTRIBUTE_FILESYSTEM_TYPE, gio::Cancellable::NONE)
        .ok()
        .and_then(|info| info.attribute_string(gio::FILE_ATTRIBUTE_FILESYSTEM_TYPE))
        .map(String::from);
    write_own_on(folder, device, text, fs_type.as_deref())
}

/// `write_own` on a folder whose filesystem type is `fs_type` (GIO's `filesystem::type`).
fn write_own_on(
    folder: &gio::File,
    device: &str,
    text: &str,
    fs_type: Option<&str>,
) -> Result<(), String> {
    let _one_at_a_time = WRITING.lock();
    let own = folder.child(sync::file_name(device));
    let error = |e: glib::Error| format!("{}: {e}", own.parse_name());
    if !renames_safely(fs_type) {
        match own.delete(gio::Cancellable::NONE) {
            Err(e) if !e.matches(gio::IOErrorEnum::NotFound) => return Err(error(e)),
            _ => {}
        }
        // Not replace_contents: on a FUSE path GLib replaces a file through a rename too.
        let stream = own
            .create(gio::FileCreateFlags::NONE, gio::Cancellable::NONE)
            .map_err(error)?;
        stream
            .write_all(text.as_bytes(), gio::Cancellable::NONE)
            .map_err(error)?;
        return stream.close(gio::Cancellable::NONE).map_err(error);
    }
    let temp = folder.child(format!("{}.tmp", sync::file_name(device)));
    temp.replace_contents(
        text.as_bytes(),
        None,
        false,
        gio::FileCreateFlags::NONE,
        gio::Cancellable::NONE,
    )
    .map_err(error)?;
    temp.move_(
        &own,
        gio::FileCopyFlags::OVERWRITE,
        gio::Cancellable::NONE,
        None,
    )
    .map_err(error)
}

/// Whether a rename onto an existing file can be trusted on a filesystem of this type: not on
/// a phone through gvfs (`mtpfs`), nor through FUSE (gvfs's mount, or the portal's, which may
/// be over it), nor when the type is unknown.
fn renames_safely(fs_type: Option<&str>) -> bool {
    fs_type.is_some_and(|t| t != "mtpfs" && t != "fuse" && !t.starts_with("fuse."))
}

/// The folder on a connected phone that holds another device's sync file (`own`: this
/// device's file name, which doesn't count): each storage (an MTP mount's top folders), in it
/// Music, Download and Documents, and in each of those a hidden `.sync` folder; with files in
/// several, the one with the newest (an old file left in one place doesn't win).
fn find_on_phone(root: &gio::File, own: &str) -> Option<gio::File> {
    let mut storages = file_names(root).unwrap_or_default();
    storages.sort();
    let mut best: Option<(u64, gio::File)> = None;
    for storage in storages {
        let storage = root.child(storage);
        let places =
            std::iter::once(storage.clone()).chain(PHONE_FOLDERS.iter().map(|f| storage.child(f)));
        for place in places {
            for folder in [place.child(".sync"), place] {
                let Some(newest) = newest_other(&folder, own) else {
                    continue;
                };
                if best.as_ref().is_none_or(|(at, _)| newest > *at) {
                    best = Some((newest, folder));
                }
            }
        }
    }
    best.map(|(_, folder)| folder)
}

/// When another device's sync file in `folder` last changed (the newest; Unix seconds), if any.
fn newest_other(folder: &gio::File, own: &str) -> Option<u64> {
    let children = folder
        .enumerate_children(
            &format!(
                "{},{}",
                gio::FILE_ATTRIBUTE_STANDARD_NAME,
                gio::FILE_ATTRIBUTE_TIME_MODIFIED
            ),
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .ok()?;
    children
        .flatten()
        .filter(|info| {
            let name = info.name();
            let name = name.to_string_lossy();
            is_sync_file(&name) && name != own
        })
        .map(|info| info.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED))
        .max()
}

/// Watches for phones connected over USB (once, with the first window): those already there
/// and those to come.
pub fn watch_phones() {
    if MONITOR.with_borrow(Option::is_some) {
        return;
    }
    let monitor = gio::VolumeMonitor::get();
    monitor.connect_mount_added(|_, mount| look_at(mount));
    monitor.connect_mount_removed(|_, mount| {
        let uri = mount.root().uri().to_string();
        PHONES.with_borrow_mut(|phones| phones.retain(|(root, _, _)| *root != uri));
        OFFERS.with(|offers| withdraw(offers, &uri, adw::Toast::dismiss));
    });
    for mount in monitor.mounts() {
        look_at(&mount);
    }
    MONITOR.set(Some(monitor));
}

/// Takes the offers for the phone at `root` out, then dismisses them: `dismiss` runs the
/// toast's `dismissed` handler, which borrows the offers itself.
fn withdraw<T>(offers: &RefCell<Vec<(String, T)>>, root: &str, dismiss: impl Fn(&T)) {
    let gone: Vec<_> = offers
        .borrow_mut()
        .extract_if(.., |(r, _)| r == root)
        .collect();
    for (_, offer) in &gone {
        dismiss(offer);
    }
}

/// The mounts of the phone at `root` (GNOME's and gvfs's own); none once it's unplugged.
fn mounts_of(root: &str) -> Vec<gio::Mount> {
    let mounts = MONITOR.with_borrow(|monitor| {
        monitor
            .as_ref()
            .map(VolumeMonitorExt::mounts)
            .unwrap_or_default()
    });
    mounts
        .into_iter()
        .filter(|mount| mount.root().uri() == root)
        .collect()
}

/// A mount that is a phone (MTP): its sync folder looked for away from the main loop, then
/// offered or synced.
fn look_at(mount: &gio::Mount) {
    let root = mount.root();
    if root.uri_scheme().as_deref() != Some("mtp") {
        return;
    }
    let settings = gio::Settings::new(APP_ID);
    let Ok(device) = device_id(&settings) else {
        return;
    };
    let uri = root.uri().to_string();
    glib::spawn_future_local(async move {
        let own = sync::file_name(&device);
        let Ok(Some(folder)) = gio::spawn_blocking(move || find_on_phone(&root, &own)).await else {
            return;
        };
        if mounts_of(&uri).is_empty() {
            return; // unplugged during the search
        }
        let name = phone_name(&uri);
        tracing::info!("Jewelcase Mobile's sync file on {name}: {}", folder.uri());
        PHONES.with_borrow_mut(|phones| {
            phones.retain(|(root, _, _)| *root != uri);
            phones.push((uri.clone(), folder.clone(), name.clone()));
        });
        if settings.boolean("sync-connected-phone") {
            sync_with_phone(folder, name, uri).await;
        } else {
            offer(folder, name, uri);
        }
    });
}

/// "Sync with Jewelcase Mobile on <phone>?" until the phone goes or the button is pressed
/// (`root`: the phone's mount root, which names it in `OFFERS`).
fn offer(folder: gio::File, name: String, root: String) {
    let Some(window) = JewelcaseApplication::get()
        .active_window()
        .and_downcast::<JewelcaseWindow>()
    else {
        return;
    };
    if OFFERS.with_borrow(|offers| offers.iter().any(|(r, _)| *r == root)) {
        return;
    }
    // Translators: {} is a phone's name, such as "Pixel 9".
    let toast = crate::widgets::plain_toast(
        &gettext("Sync with Jewelcase Mobile on {}?").replace("{}", &name),
    );
    toast.set_button_label(Some(&gettext("_Sync")));
    toast.set_timeout(0);
    let to_sync = root.clone();
    toast.connect_button_clicked(move |_| {
        let (folder, name, root) = (folder.clone(), name.clone(), to_sync.clone());
        glib::spawn_future_local(sync_with_phone(folder, name, root));
    });
    toast.connect_dismissed(|toast| {
        OFFERS.with_borrow_mut(|offers| offers.retain(|(_, t)| t != toast));
    });
    OFFERS.with_borrow_mut(|offers| offers.push((root, toast.clone())));
    window.add_toast(toast);
}

/// The phone's name: GNOME's MTP volume monitor names its mount after the phone ("Pixel 9"),
/// while gvfs's own mount of it, shadowed by that one, is just "mtp".
fn phone_name(root: &str) -> String {
    let same = mounts_of(root);
    same.iter()
        .find(|mount| !mount.is_shadowed())
        .or(same.first())
        .map_or_else(|| root.to_owned(), |mount| mount.name().to_string())
}

/// A sync with the folder on a phone (`root`: its mount root; the same phone may come as two
/// mounts), and a message about it.
async fn sync_with_phone(folder: gio::File, name: String, root: String) {
    if SYNCING.with_borrow(|syncing| syncing.contains(&root)) {
        return;
    }
    SYNCING.with_borrow_mut(|syncing| syncing.push(root.clone()));
    let result = sync_with(folder).await.and_then(|result| {
        if result.devices.is_empty() {
            return Err(gettext("Its sync file can’t be read"));
        }
        Ok(result)
    });
    SYNCING.with_borrow_mut(|syncing| syncing.retain(|r| *r != root));
    let message = match result {
        // Translators: {} is a phone's name.
        Ok(result) if result.synced().is_empty() => {
            gettext("To sync with {}, turn it on in Preferences").replace("{}", &name)
        }
        // Translators: {} is a phone's name.
        Ok(_) => gettext("Synced with Jewelcase Mobile on {}").replace("{}", &name),
        // Translators: the first {} is a phone's name, the second the error.
        Err(err) => gettext("The sync with {} failed: {}")
            .replacen("{}", &name, 1)
            .replacen("{}", &err, 1),
    };
    if let Some(window) = JewelcaseApplication::get()
        .active_window()
        .and_downcast::<JewelcaseWindow>()
    {
        window.show_toast(&message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &std::path::Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn devices_known_before_opt_in_stay_synced_but_those_turned_off() {
        let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            synced_at_opt_in(&ids(&["phone", "dev", "old"]), &ids(&["dev"])),
            ids(&["phone", "old"])
        );
        // Nothing known yet (a first sync): every device found starts off.
        assert!(synced_at_opt_in(&[], &[]).is_empty());
    }

    #[test]
    fn a_device_from_another_folder_stays_known() {
        let device = |id: &str, name: &str, written| (id.to_owned(), name.to_owned(), written);
        let now = 2 * FORGET_AFTER_MS;
        let before = vec![
            device("tablet", "Tablet", now - 3),
            device("phone", "Old name", now - 9),
            device("gone", "Gone", now - FORGET_AFTER_MS),
        ];
        assert_eq!(
            known_devices(vec![device("phone", "Pixel", now - 5)], before, now),
            [
                device("tablet", "Tablet", now - 3),
                device("phone", "Pixel", now - 5)
            ]
        );
    }

    #[test]
    fn an_unplugged_phones_offer_goes_while_its_handler_borrows_the_offers() {
        let offers = RefCell::new(vec![
            ("mtp://pixel/".to_owned(), 1),
            ("mtp://other/".to_owned(), 2),
        ]);
        let dismissed = Cell::new(0);
        withdraw(&offers, "mtp://pixel/", |offer| {
            offers.borrow_mut().retain(|(_, o)| o != offer);
            dismissed.set(*offer);
        });
        assert_eq!(dismissed.get(), 1);
        assert_eq!(offers.into_inner(), [("mtp://other/".to_owned(), 2)]);
    }

    #[test]
    fn finds_the_phones_sync_file_in_its_music_folder() {
        let phone = tempfile::tempdir().unwrap();
        let storage = phone.path().join("Internal shared storage");
        write(&storage.join("Download/notes.txt"), "");
        write(&storage.join("Music/jewelcase-sync-phone.json"), "{}");
        let root = gio::File::for_path(phone.path());
        let found = find_on_phone(&root, "jewelcase-sync-desktop.json").unwrap();
        assert_eq!(found.path().unwrap(), storage.join("Music"));
    }

    #[test]
    fn the_folder_with_the_newest_file_wins_also_a_hidden_sync_folder() {
        let phone = tempfile::tempdir().unwrap();
        let storage = phone.path().join("Internal shared storage");
        let old = storage.join("Music/jewelcase-sync-phone.json");
        let new = storage.join("Music/.sync/jewelcase-sync-phone.json");
        write(&old, "{}");
        write(&new, "{}");
        let at = |path: &std::path::Path, secs: u64| {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
                .unwrap();
        };
        at(&old, 1_000);
        at(&new, 2_000);
        let root = gio::File::for_path(phone.path());
        let found = find_on_phone(&root, "jewelcase-sync-desktop.json").unwrap();
        assert_eq!(found.path().unwrap(), storage.join("Music/.sync"));
        // The other way round: the one in Music.
        at(&old, 3_000);
        let found = find_on_phone(&root, "jewelcase-sync-desktop.json").unwrap();
        assert_eq!(found.path().unwrap(), storage.join("Music"));
    }

    #[test]
    fn the_desktops_own_file_alone_is_no_sync_folder() {
        let phone = tempfile::tempdir().unwrap();
        let storage = phone.path().join("Internal shared storage");
        write(&storage.join("Music/jewelcase-sync-desktop.json"), "{}");
        write(
            &storage.join("Download/jewelcase-sync-phone.json.tmp"),
            "{}",
        );
        let root = gio::File::for_path(phone.path());
        assert!(find_on_phone(&root, "jewelcase-sync-desktop.json").is_none());
    }

    #[test]
    fn reads_the_sync_files_and_writes_its_own_whole() {
        let folder = tempfile::tempdir().unwrap();
        write(&folder.path().join("jewelcase-sync-phone.json"), "phone");
        write(&folder.path().join("song.flac"), "");
        write(&folder.path().join("jewelcase-sync-desktop.json"), "old");
        let dir = gio::File::for_path(folder.path());

        // Its own from before isn't read.
        let files = read_files(&dir, "jewelcase-sync-desktop.json").unwrap();
        assert_eq!(
            files,
            [("jewelcase-sync-phone.json".to_owned(), "phone".to_owned())]
        );

        write_own(&dir, "desktop", "new").unwrap();
        let own = folder.path().join("jewelcase-sync-desktop.json");
        assert_eq!(std::fs::read_to_string(own).unwrap(), "new");
        assert!(
            !folder
                .path()
                .join("jewelcase-sync-desktop.json.tmp")
                .exists()
        );
    }

    #[test]
    fn a_phones_folder_is_written_without_a_rename() {
        for fs_type in [None, Some("mtpfs"), Some("fuse"), Some("fuse.portal")] {
            assert!(!renames_safely(fs_type), "{fs_type:?}");
        }
        for fs_type in ["btrfs", "ext4", "tmpfs", "xfs"] {
            assert!(renames_safely(Some(fs_type)), "{fs_type}");
        }
    }

    #[test]
    fn its_file_is_written_anew_on_a_phone() {
        let folder = tempfile::tempdir().unwrap();
        write(
            &folder.path().join("jewelcase-sync-desktop.json"),
            "old, and longer",
        );
        let dir = gio::File::for_path(folder.path());

        for text in ["new", "newer"] {
            write_own_on(&dir, "desktop", text, Some("mtpfs")).unwrap();
            let own = folder.path().join("jewelcase-sync-desktop.json");
            assert_eq!(std::fs::read_to_string(own).unwrap(), text);
        }
        let names: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["jewelcase-sync-desktop.json"]);
    }
}
