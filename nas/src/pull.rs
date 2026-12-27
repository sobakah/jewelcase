//! Runs a [`PullPlan`] (CONCEPT.md §6.5; Jewelcase Mobile's `nas/Puller.kt`):
//! room first, else nothing is written; each file into its part file beside
//! its place (`.jcpull-<name>`, resumed where an earlier pull stopped),
//! checked against the NAS's size, then renamed into place; the record is
//! saved after each, so a stopped pull keeps what it finished.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde_json::{Map, Value, json};

use crate::names::local_names;
use crate::plan::{LocalFile, PullPlan, Pulled, RemoteFile, is_below};
use crate::webdav::DavError;

/// Where the pull's files come from: WebDAV, a mounted share, or a fake.
pub trait RemoteLibrary: Send + Sync {
    /// Every file of the music folder, without those in the folders
    /// `left_out`, which aren't even looked into where that saves requests.
    fn files(&self, left_out: &[String]) -> io::Result<RemoteListing>;

    /// The names of the folders in `folder` (the empty one: the music
    /// folder), sorted.
    fn folders(&self, folder: &str) -> io::Result<Vec<String>>;

    /// `file` from byte `from` on; `partial` false when it starts at 0
    /// instead (the file changed since it was listed).
    fn open(&self, file: &RemoteFile, from: u64) -> io::Result<Opened>;
}

/// The NAS's files, and the folders (or files) that couldn't be read:
/// nothing is known of what's in them.
#[derive(Debug, Default)]
pub struct RemoteListing {
    pub files: Vec<RemoteFile>,
    pub unread: Vec<String>,
}

/// The music folder's files, and its symlinks to folders: what's in those
/// is elsewhere, so neither the library's scan nor the pull goes there.
#[derive(Debug, Default)]
pub struct LocalListing {
    pub files: HashMap<String, LocalFile>,
    pub links: Vec<String>,
}

pub struct Opened {
    pub reader: Box<dyn Read + Send>,
    pub partial: bool,
}

/// Where the pull writes: the music folder here, or a fake.
pub trait PullTarget: Send + Sync {
    /// The music folder's files (not hidden ones).
    fn files(&self) -> io::Result<LocalListing>;

    /// The file at `path` now, if there is one.
    fn local(&self, path: &str) -> Option<LocalFile>;

    /// How much of `path` is downloaded already (its part file), 0 without one.
    fn part_size(&self, path: &str) -> u64;

    /// The part file of `path`, from its end (`append`) or emptied.
    fn open_part(&self, path: &str, append: bool) -> io::Result<Box<dyn Write>>;

    /// Removes the part file of `path`, if there is one.
    fn drop_part(&self, path: &str) -> io::Result<()>;

    /// The part file becomes `path` with the NAS's date (`modified`, Unix
    /// ms, 0: unknown), replacing what was there.
    fn commit(&self, path: &str, modified: i64) -> io::Result<()>;

    /// Removes a copy the pull made (after the user agreed).
    fn remove(&self, path: &str) -> io::Result<()>;

    /// Moves the file at `path` out of the way (to the trash) before the
    /// NAS's version takes its place.
    fn set_aside(&self, path: &str) -> io::Result<()>;

    /// Free space where the folder is, bytes.
    fn free_bytes(&self) -> io::Result<u64>;

    /// Whether the folder is on FAT or exFAT, which refuse some names,
    /// ignore case and round dates (`names.rs`).
    fn is_fat(&self) -> bool {
        false
    }
}

/// The files the pull wrote, with the NAS's size and date for each, and
/// the version each part file is of: only a part of the same version is
/// resumed. One JSON file of the app's; a record for another folder counts
/// as none (the music folder was changed).
#[derive(Debug, Clone)]
pub struct PulledFiles {
    file: PathBuf,
    folder: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    pub files: HashMap<String, Pulled>,
    pub parts: HashMap<String, Pulled>,
    /// The NAS's path of each file and part whose path here is another one.
    pub names: HashMap<String, String>,
}

impl Record {
    /// Where the NAS has the file pulled to `path`.
    fn nas_path<'a>(&'a self, path: &'a str) -> &'a str {
        self.names.get(path).map_or(path, String::as_str)
    }
}

impl PulledFiles {
    pub fn new(file: PathBuf, folder: &Path) -> Self {
        Self {
            file,
            folder: folder.to_string_lossy().into_owned(),
        }
    }

    pub fn load(&self) -> Record {
        let Ok(text) = std::fs::read_to_string(&self.file) else {
            return Record::default();
        };
        let Ok(json) = serde_json::from_str::<Value>(&text) else {
            tracing::warn!("{} isn't readable; starting afresh", self.file.display());
            return Record::default();
        };
        if json.get("folder").and_then(Value::as_str) != Some(self.folder.as_str()) {
            return Record::default();
        }
        let read = |key: &str| -> HashMap<String, Pulled> {
            json.get(key)
                .and_then(Value::as_object)
                .map(|files| {
                    files
                        .iter()
                        .filter_map(|(path, pair)| {
                            let size = pair.get(0)?.as_u64()?;
                            let modified = pair.get(1)?.as_i64()?;
                            let changed = pair.get(2).and_then(Value::as_i64);
                            let pulled = Pulled {
                                size,
                                modified,
                                changed,
                            };
                            Some((path.clone(), pulled))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let names = json
            .get("names")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(path, nas)| Some((path.clone(), nas.as_str()?.to_owned())))
            .collect();
        Record {
            files: read("files"),
            parts: read("parts"),
            names,
        }
    }

    pub fn save(&self, record: &Record) -> io::Result<()> {
        let write = |files: &HashMap<String, Pulled>| -> Value {
            let mut map = Map::new();
            let mut paths: Vec<_> = files.keys().collect();
            paths.sort();
            for path in paths {
                let p = files[path];
                let value = match p.changed {
                    Some(changed) => json!([p.size, p.modified, changed]),
                    None => json!([p.size, p.modified]),
                };
                map.insert(path.clone(), value);
            }
            Value::Object(map)
        };
        let names: BTreeMap<&String, &String> = record
            .names
            .iter()
            .filter(|(path, _)| {
                record.files.contains_key(*path) || record.parts.contains_key(*path)
            })
            .collect();
        let json = json!({
            "folder": self.folder,
            "files": write(&record.files),
            "parts": write(&record.parts),
            "names": names,
        });
        if let Some(parent) = self.file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = self.file.with_extension("json.new");
        std::fs::write(&temp, json.to_string())?;
        std::fs::rename(&temp, &self.file)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub done_files: usize,
    pub total_files: usize,
    pub current: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullResult {
    pub downloaded: usize,
    pub adopted: usize,
    /// (path, why).
    pub failed: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullError {
    /// Bytes needed (with the reserve) and free; nothing was written.
    NoRoom { needed: u64, free: u64 },
    /// Stop was asked for; what's done stays.
    Stopped,
    /// The NAS refused or doesn't answer.
    Nas(DavError),
    /// The music folder isn't on the share, which has other files.
    NoMusicFolder(PathBuf),
    /// The music folder here is empty, though this many files were pulled
    /// into it: its disk may be missing.
    EmptyHere(usize),
    /// Listing or writing failed.
    Failed(String),
}

impl fmt::Display for PullError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoRoom { needed, free } => write!(f, "needs {needed} bytes, {free} free"),
            Self::Stopped => write!(f, "stopped"),
            Self::Nas(err) => write!(f, "{err}"),
            Self::NoMusicFolder(folder) => write!(f, "{} isn't there", folder.display()),
            Self::EmptyHere(files) => write!(f, "the folder is empty, {files} files were in it"),
            Self::Failed(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for PullError {}

impl From<io::Error> for PullError {
    fn from(err: io::Error) -> Self {
        match err.get_ref().and_then(|e| e.downcast_ref::<DavError>()) {
            Some(err) => Self::Nas(err.clone()),
            None => Self::Failed(err.to_string()),
        }
    }
}

/// FAT keeps dates to two seconds, ms.
const FAT_DATES: u64 = 2000;

/// The file here is the pull's copy as it wrote it. Size and date alone
/// don't say so: a tag editor may keep both. When in doubt it isn't, and
/// takes the detour through the trash: also on FAT, which stores no change
/// time and has another one after the drive was unplugged.
fn is_own_copy(record: &Record, path: &str, here: &LocalFile) -> bool {
    record.files.get(path).is_some_and(|copy| {
        copy.size == here.size
            && copy.modified.abs_diff(here.modified) < FAT_DATES
            && copy.changed == Some(here.changed)
    })
}

/// Remembers which of the NAS's files the one at `file.path` is.
fn keep_name(record: &mut Record, file: &RemoteFile) {
    if file.path == file.nas_path {
        record.names.remove(&file.path);
    } else {
        record
            .names
            .insert(file.path.clone(), file.nas_path.clone());
    }
}

/// Room kept free besides the pull.
pub const RESERVE: u64 = 1024 * 1024 * 1024;
/// So many files in a row without an answer end the pull.
const MAX_UNANSWERED: u32 = 2;
const BUFFER: usize = 64 * 1024;

pub struct Puller {
    remote: Box<dyn RemoteLibrary>,
    target: Box<dyn PullTarget>,
    record: PulledFiles,
    pub reserve: u64,
    /// The music folder that isn't on the mounted share, whose files are
    /// taken for the music instead.
    pub missing: Option<PathBuf>,
    /// Folders on the NAS that aren't pulled. What was pulled from them
    /// before stays here as it is.
    pub left_out: Vec<String>,
    /// The user agreed to fill the music folder again (`EmptyHere`).
    pub refill: bool,
    stop: Arc<AtomicBool>,
}

impl Puller {
    pub fn new(
        remote: Box<dyn RemoteLibrary>,
        target: Box<dyn PullTarget>,
        record: PulledFiles,
        stop: Arc<AtomicBool>,
    ) -> Self {
        Self {
            remote,
            target,
            record,
            reserve: RESERVE,
            missing: None,
            left_out: Vec::new(),
            refill: false,
            stop,
        }
    }

    fn stopped(&self) -> Result<(), PullError> {
        if self.stop.load(Ordering::Relaxed) {
            Err(PullError::Stopped)
        } else {
            Ok(())
        }
    }

    /// The plan for now: the NAS's list and the folder's (read at the same
    /// time), and the record.
    pub fn plan(&self) -> Result<PullPlan, PullError> {
        let start = Instant::now();
        let (nas, here) = std::thread::scope(|scope| {
            let nas = scope.spawn(|| self.remote.files(&self.left_out));
            let here = self.target.files();
            (
                nas.join()
                    .unwrap_or_else(|_| Err(io::Error::other("the listing failed"))),
                here,
            )
        });
        let (mut nas, mut here) = (nas?, here?);
        tracing::debug!(
            "NAS pull: {} files there, {} here, listed in {} ms",
            nas.files.len(),
            here.files.len(),
            start.elapsed().as_millis()
        );
        let record = self.record.load();
        if self.target.is_fat() {
            nas.files = local_names(nas.files, here.files.keys(), &record.names);
            // Rounded down when written: a copy made by hand isn't older.
            for file in here.files.values_mut() {
                file.modified += FAT_DATES as i64 - 1;
            }
        }
        let pulled = &record.files;
        // As with the NAS's side: without its disk, a mount point is an empty
        // folder, on a disk that isn't meant for the music.
        if !self.refill && here.files.is_empty() && !pulled.is_empty() {
            return Err(PullError::EmptyHere(pulled.len()));
        }
        // Pulled before, and now nothing of it: the music folder is missing
        // for the moment, and these are the share's other files.
        if let Some(folder) = &self.missing
            && !pulled.is_empty()
            && !nas.files.iter().any(|file| pulled.contains_key(&file.path))
        {
            return Err(PullError::NoMusicFolder(folder.clone()));
        }
        if !here.links.is_empty() {
            tracing::info!("NAS pull: leaving out the symlinks {:?}", here.links);
            nas.files
                .retain(|file| !here.links.iter().any(|link| is_below(&file.path, link)));
        }
        let below =
            |path: &str, folders: &[String]| folders.iter().any(|folder| is_below(path, folder));
        let unread =
            |path: &str| below(path, &here.links) || below(record.nas_path(path), &nas.unread);
        let mut plan = PullPlan::of(&nas.files, &here.files, pulled, |path| {
            unread(path) || below(record.nas_path(path), &self.left_out)
        });
        let parts = record.parts.keys().filter(|path| unread(path));
        plan.keep_parts = parts.cloned().collect();
        Ok(plan)
    }

    /// `NoRoom` before anything is written when there isn't room for `plan`.
    pub fn check_room(&self, plan: &PullPlan) -> Result<(), PullError> {
        if plan.download.is_empty() {
            return Ok(());
        }
        let here = self.target.files()?.files;
        let record = self.record.load();
        let needed: u64 = plan
            .download
            .iter()
            .map(|file| {
                // The pull's own copy replaced frees its room (another file goes
                // to the trash, which keeps it); a part file is there already.
                let old = here
                    .get(&file.path)
                    .filter(|here| is_own_copy(&record, &file.path, here))
                    .map_or(0, |f| f.size);
                file.size
                    .saturating_sub(old)
                    .saturating_sub(self.target.part_size(&file.path))
            })
            .sum();
        let free = self.target.free_bytes()?;
        if needed + self.reserve > free {
            return Err(PullError::NoRoom {
                needed: needed + self.reserve,
                free,
            });
        }
        Ok(())
    }

    pub fn run(
        &self,
        plan: &PullPlan,
        progress: &mut dyn FnMut(&Progress),
    ) -> Result<PullResult, PullError> {
        let start = Instant::now();
        let mut record = self.record.load();
        self.drop_parts(plan, &mut record)?;
        self.check_room(plan)?;
        for file in &plan.adopt {
            record.files.insert(file.path.clone(), self.copy_of(file));
            keep_name(&mut record, file);
        }
        for path in &plan.forget {
            record.files.remove(path);
        }
        self.record.save(&record)?;
        let total_bytes = plan.bytes();
        let total_files = plan.download.len();
        let mut done = 0;
        let mut failed = Vec::new();
        // Files in a row the NAS gave no answer for.
        let mut unanswered = 0;
        for (i, file) in plan.download.iter().enumerate() {
            self.stopped()?;
            let mut report = |bytes: u64, current: Option<&str>| {
                progress(&Progress {
                    done_bytes: done + bytes,
                    total_bytes,
                    done_files: i,
                    total_files,
                    current: current.map(str::to_owned),
                });
            };
            report(0, Some(&file.path));
            match self.fetch(file, &mut record, &mut |bytes| {
                report(bytes, Some(&file.path))
            }) {
                Ok(()) => unanswered = 0,
                Err(PullError::Stopped) => return Err(PullError::Stopped),
                // The login fails for every file.
                Err(err @ PullError::Nas(DavError::Login)) => return Err(err),
                Err(err) => {
                    // The NAS is gone, not one file: each of the others
                    // would wait for a connection too.
                    if matches!(err, PullError::Nas(DavError::Unreachable(_))) {
                        unanswered += 1;
                        if unanswered == MAX_UNANSWERED {
                            return Err(err);
                        }
                    } else {
                        unanswered = 0;
                    }
                    tracing::warn!("NAS pull: {}: {err}", file.path);
                    failed.push((file.path.clone(), err.to_string()));
                }
            }
            done += file.size;
        }
        progress(&Progress {
            done_bytes: done,
            total_bytes,
            done_files: total_files,
            total_files,
            current: None,
        });
        tracing::info!(
            "NAS pull: {total_files} files, {} MB in {} ms, {} failed",
            total_bytes / 1_000_000,
            start.elapsed().as_millis(),
            failed.len()
        );
        Ok(PullResult {
            downloaded: total_files - failed.len(),
            adopted: plan.adopt.len(),
            failed,
        })
    }

    /// Removes copies the pull made of files the NAS no longer has (after
    /// the user agreed); never a file the pull didn't write. Returns the
    /// paths that couldn't be removed, with why.
    pub fn remove_gone(&self, paths: &[String]) -> Result<Vec<(String, String)>, PullError> {
        let mut record = self.record.load();
        let mut removed = false;
        let mut failed = Vec::new();
        for path in paths {
            if !record.files.contains_key(path) {
                continue; // only the pull's own copies
            }
            match self.target.remove(path) {
                Ok(()) => {
                    record.files.remove(path);
                    removed = true;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    record.files.remove(path);
                    removed = true;
                }
                Err(err) => failed.push((path.clone(), err.to_string())),
            }
        }
        // Not a record of another music folder: that would replace the old one's.
        if removed {
            self.record.save(&record)?;
        }
        Ok(failed)
    }

    /// `file` with its copy here, for the record.
    fn copy_of(&self, file: &RemoteFile) -> Pulled {
        Pulled {
            changed: self.target.local(&file.path).map(|here| here.changed),
            ..Pulled::from(file)
        }
    }

    /// Removes the part files of downloads that aren't wanted any more: the
    /// file is gone from the NAS or left out, or here by other means.
    fn drop_parts(&self, plan: &PullPlan, record: &mut Record) -> Result<(), PullError> {
        let wanted: HashSet<&str> = plan
            .download
            .iter()
            .map(|f| f.path.as_str())
            .chain(plan.keep_parts.iter().map(String::as_str))
            .collect();
        let before = record.parts.len();
        record.parts.retain(|path, _| {
            if wanted.contains(path.as_str()) {
                return true;
            }
            if let Err(err) = self.target.drop_part(path) {
                tracing::warn!("NAS pull: the unfinished {path} stays: {err}");
            }
            false
        });
        if record.parts.len() < before {
            self.record.save(record)?;
        }
        Ok(())
    }

    /// Downloads `file` into place and records it.
    fn fetch(
        &self,
        file: &RemoteFile,
        record: &mut Record,
        copied: &mut dyn FnMut(u64),
    ) -> Result<(), PullError> {
        let version = Pulled::from(file);
        // A part of another version (the NAS's file changed since) would mix two files.
        let part = self.target.part_size(&file.path);
        let same = record
            .parts
            .get(&file.path)
            .is_some_and(|part| part.same_version(&version));
        if !same {
            if part > 0 {
                // Emptied before the record names the new version for it: the
                // NAS may not answer next.
                self.target.open_part(&file.path, false)?;
            }
            record.parts.insert(file.path.clone(), version);
            keep_name(record, file);
            self.record.save(record)?;
        }
        // All there already: what came after it failed (no trash to move the
        // file here to).
        if !(same && part > 0 && part == file.size) {
            let have = if same && part < file.size { part } else { 0 };
            self.download(file, have, copied)?;
        }
        // Only the pull's own unchanged copy is replaced as it is: a file
        // copied by hand, or a copy changed here since (lyrics embedded,
        // tags edited), goes to the trash first; without a trash, it stays.
        if let Some(here) = self.target.local(&file.path)
            && !is_own_copy(record, &file.path, &here)
        {
            self.target.set_aside(&file.path).map_err(|err| {
                PullError::Failed(format!(
                    "the file here couldn't be moved to the trash: {err}"
                ))
            })?;
        }
        self.target.commit(&file.path, file.modified)?;
        record.parts.remove(&file.path);
        record.files.insert(file.path.clone(), self.copy_of(file));
        self.record.save(record)?;
        Ok(())
    }

    /// Downloads `file` into its part file, from byte `have` on.
    fn download(
        &self,
        file: &RemoteFile,
        have: u64,
        copied: &mut dyn FnMut(u64),
    ) -> Result<(), PullError> {
        let opened = self.remote.open(file, have)?;
        let from = if opened.partial { have } else { 0 };
        if have > 0 {
            tracing::debug!(
                "NAS pull: {} {}",
                file.path,
                if opened.partial {
                    format!("resumed from byte {have}")
                } else {
                    "changed since its part: whole".to_owned()
                }
            );
        }
        {
            let mut out = self.target.open_part(&file.path, from > 0)?;
            let mut reader = opened.reader;
            let mut written = from;
            let mut buffer = vec![0; BUFFER];
            loop {
                self.stopped()?;
                let n = match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(err.into()),
                };
                out.write_all(&buffer[..n])?;
                written += n as u64;
                copied(written);
                if written > file.size {
                    return Err(PullError::Failed(format!(
                        "{} is longer on the NAS than listed",
                        file.path
                    )));
                }
            }
            out.flush()?;
        }
        let size = self.target.part_size(&file.path);
        if size != file.size {
            return Err(PullError::Failed(format!(
                "{} of {} bytes arrived",
                size, file.size
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Preferences words the NAS's refusals in the UI's language, so they
    /// must come through as what they are, not as a text.
    #[test]
    fn a_refusal_of_the_nas_stays_one_through_io_errors() {
        let through = |err: DavError| PullError::from(io::Error::from(err));
        assert_eq!(through(DavError::Login), PullError::Nas(DavError::Login));
        assert_eq!(
            PullError::from(io::Error::other("disk full")),
            PullError::Failed("disk full".into())
        );
    }
}
