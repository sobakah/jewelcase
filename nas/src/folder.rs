//! The pull's ends on this computer: the music folder it writes into
//! ([`FolderTarget`]), and its two sources, WebDAV ([`DavLibrary`]) and the
//! NAS's music folder mounted here ([`MountedLibrary`]). Also whether a
//! folder is on a network share ([`is_network_folder`]): such a folder is
//! the NAS's, not a copy to pull into.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use crate::plan::{LocalFile, RemoteFile};
use crate::pull::{LocalListing, Opened, PullTarget, RemoteLibrary, RemoteListing};
use crate::webdav::{DavError, WebDav};

/// The prefix of a part file, beside its place: hidden, so the scan and the
/// file watcher leave it alone.
pub const PART_PREFIX: &str = ".jcpull-";

/// The longest name Linux's filesystems take, bytes.
const MAX_NAME: usize = 255;

/// The part file's name for `name`: with the prefix in front, or, where that
/// gets too long, cut and told apart by a checksum of the whole name.
fn part_name(name: &str) -> String {
    let whole = format!("{PART_PREFIX}{name}");
    if whole.len() <= MAX_NAME {
        return whole;
    }
    // FNV-1a: the same in every version, so a part is found again.
    let sum = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |sum, byte| {
        (sum ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    });
    let mut end = MAX_NAME - 17;
    while !whole.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}-{sum:016x}", &whole[..end])
}

/// A relative path the pull may write: `/`-separated names, none empty,
/// `.` or `..`, none hidden (the scan skips those, so the NAS's listing
/// does too).
pub fn is_safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\0')
        && path
            .split('/')
            .all(|name| !name.is_empty() && !name.starts_with('.'))
}

/// What [`walk`] finds below a folder; paths relative to it, `/`-separated.
#[derive(Debug, Default)]
pub struct Walked {
    pub files: HashMap<String, LocalFile>,
    /// Folders and files that couldn't be read (the root as "").
    pub unread: Vec<String>,
    /// Symlinks to anything but a file.
    pub links: Vec<String>,
}

/// Every file below `root`, as the scan sees them: hidden names, symlinks
/// and names that aren't UTF-8 left out.
pub fn walk(root: &Path) -> io::Result<Walked> {
    walk_without(root, &[])
}

/// [`walk`], passing over the folders `left_out`.
fn walk_without(root: &Path, left_out: &[String]) -> io::Result<Walked> {
    let mut walked = Walked::default();
    // The root itself must be there: an unmounted share lists as nothing.
    fs::read_dir(root)?;
    walked.add(root, "", left_out);
    Ok(walked)
}

impl Walked {
    fn add(&mut self, dir: &Path, prefix: &str, left_out: &[String]) {
        let this = || prefix.trim_end_matches('/').to_owned();
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(err) => {
                tracing::warn!("Cannot read {}: {err}", dir.display());
                self.unread.push(this());
                return;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    tracing::warn!("Cannot read all of {}: {err}", dir.display());
                    self.unread.push(this());
                    continue;
                }
            };
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let relative = format!("{prefix}{name}");
            let Ok(kind) = entry.file_type() else {
                self.unread.push(relative);
                continue;
            };
            if kind.is_dir() {
                if !left_out.contains(&relative) {
                    self.add(&entry.path(), &format!("{relative}/"), left_out);
                }
            } else if kind.is_symlink() {
                if !entry.path().is_file() {
                    self.links.push(relative);
                }
            } else if kind.is_file() {
                let Ok(meta) = entry.metadata() else {
                    self.unread.push(relative);
                    continue;
                };
                self.files.insert(relative, local_file(&meta));
            }
        }
    }
}

fn local_file(meta: &fs::Metadata) -> LocalFile {
    LocalFile {
        size: meta.len(),
        modified: modified_ms(meta),
        changed: meta.ctime() * 1_000_000_000 + meta.ctime_nsec(),
    }
}

fn modified_ms(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

/// Removes one file.
type Remover = dyn Fn(&Path) -> io::Result<()> + Send + Sync;

/// The music folder here, which the pull writes into.
pub struct FolderTarget {
    root: PathBuf,
    /// How a gone file's copy is removed (the app moves it to the trash).
    remover: Box<Remover>,
    /// On FAT or exFAT.
    pub fat: bool,
}

impl FolderTarget {
    /// Removed copies are deleted; [`FolderTarget::with_remover`] for the trash.
    pub fn new(root: PathBuf) -> Self {
        Self::with_remover(root, |path| fs::remove_file(path))
    }

    pub fn with_remover(
        root: PathBuf,
        remover: impl Fn(&Path) -> io::Result<()> + Send + Sync + 'static,
    ) -> Self {
        Self {
            fat: is_fat_folder(&root),
            root,
            remover: Box::new(remover),
        }
    }

    /// Where `path` is: never behind a symlink, which leads out of the
    /// music folder.
    fn place(&self, path: &str) -> io::Result<PathBuf> {
        let refused = |why: String| Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        if !is_safe_path(path) {
            return refused(format!("“{path}” isn't a name the pull writes"));
        }
        let place = self.root.join(path);
        let folders = place.ancestors().skip(1);
        for folder in folders.take_while(|folder| *folder != self.root) {
            if folder.is_symlink() {
                return refused(format!("{} is a symlink", folder.display()));
            }
        }
        Ok(place)
    }

    fn part(&self, path: &str) -> io::Result<PathBuf> {
        let place = self.place(path)?;
        let name = place.file_name().unwrap_or_default().to_string_lossy();
        Ok(place.with_file_name(part_name(&name)))
    }

    /// Removes the folders `place` leaves empty (an album gone from the NAS).
    fn remove_empty_above(&self, place: &Path) {
        for folder in place.ancestors().skip(1) {
            if folder == self.root || fs::remove_dir(folder).is_err() {
                break;
            }
        }
    }
}

impl PullTarget for FolderTarget {
    fn files(&self) -> io::Result<LocalListing> {
        let walked = walk(&self.root)?;
        Ok(LocalListing {
            files: walked.files,
            links: walked.links,
        })
    }

    fn local(&self, path: &str) -> Option<LocalFile> {
        let meta = fs::symlink_metadata(self.place(path).ok()?).ok()?;
        // A folder in the way is never set aside: the rename onto it fails.
        if meta.is_dir() {
            return None;
        }
        Some(local_file(&meta))
    }

    fn part_size(&self, path: &str) -> u64 {
        self.part(path)
            .and_then(fs::metadata)
            .map_or(0, |m| m.len())
    }

    fn open_part(&self, path: &str, append: bool) -> io::Result<Box<dyn Write>> {
        let part = self.part(path)?;
        if let Some(parent) = part.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(part)?;
        Ok(Box::new(io::BufWriter::with_capacity(256 * 1024, file)))
    }

    fn drop_part(&self, path: &str) -> io::Result<()> {
        let part = self.part(path)?;
        match fs::remove_file(&part) {
            Ok(()) => self.remove_empty_above(&part),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        Ok(())
    }

    fn commit(&self, path: &str, modified: i64) -> io::Result<()> {
        let part = self.part(path)?;
        if modified > 0 {
            // The NAS's date: a copy is then recognised as the pull's own.
            OpenOptions::new()
                .write(true)
                .open(&part)?
                .set_modified(UNIX_EPOCH + Duration::from_millis(modified as u64))?;
        }
        fs::rename(part, self.place(path)?)
    }

    fn set_aside(&self, path: &str) -> io::Result<()> {
        (self.remover)(&self.place(path)?)
    }

    fn remove(&self, path: &str) -> io::Result<()> {
        let place = self.place(path)?;
        if fs::symlink_metadata(&place)?.is_symlink() {
            return Err(io::Error::other("a symlink, not the pull's copy"));
        }
        (self.remover)(&place)?;
        self.remove_empty_above(&place);
        Ok(())
    }

    fn free_bytes(&self) -> io::Result<u64> {
        free_bytes(&self.root)
    }

    fn is_fat(&self) -> bool {
        self.fat
    }
}

/// Free space for this user where `path` is.
pub fn free_bytes(path: &Path) -> io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-terminated path and a statvfs to fill.
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(stat.f_bavail * stat.f_frsize)
}

/// The NAS's music folder over WebDAV.
pub struct DavLibrary {
    dav: WebDav,
    folder: String,
}

impl DavLibrary {
    pub fn new(dav: WebDav, folder: &str) -> Self {
        Self {
            dav,
            folder: folder.trim_matches('/').to_owned(),
        }
    }

    fn below(&self, path: &str) -> String {
        if self.folder.is_empty() {
            path.to_owned()
        } else {
            format!("{}/{path}", self.folder)
        }
    }
}

impl RemoteLibrary for DavLibrary {
    fn files(&self, left_out: &[String]) -> io::Result<RemoteListing> {
        let files: Vec<_> = self
            .dav
            .walk(&self.folder, left_out)?
            .into_iter()
            .filter(|e| {
                let safe = is_safe_path(&e.path);
                if !safe {
                    tracing::warn!("NAS pull: skipping “{}”", e.path);
                }
                safe
            })
            .map(|e| RemoteFile::new(e.path, e.size, e.modified))
            .collect();
        if files.is_empty() {
            // As with an unmounted share: the NAS's disk may be missing.
            return Err(DavError::Empty(format!("/{}", self.folder)).into());
        }
        Ok(RemoteListing {
            files,
            unread: Vec::new(),
        })
    }

    fn folders(&self, folder: &str) -> io::Result<Vec<String>> {
        let folder = [self.folder.as_str(), folder.trim_matches('/')].join("/");
        let found = self.dav.list(folder.trim_matches('/'))?;
        Ok(shown_folders(
            found.into_iter().filter(|e| e.folder).map(|e| e.path),
        ))
    }

    fn open(&self, file: &RemoteFile, from: u64) -> io::Result<Opened> {
        let download = self
            .dav
            .download(&self.below(&file.nas_path), from, file.modified)?;
        Ok(Opened {
            reader: download.reader,
            partial: download.partial,
        })
    }
}

/// Folder names as the pull sees them: none hidden, in the order of names.
fn shown_folders(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut names: Vec<_> = names.filter(|name| is_safe_path(name)).collect();
    names.sort_by_cached_key(|name| (name.to_lowercase(), name.clone()));
    names
}

/// The NAS's music folder mounted here (SMB, NFS): copied as files.
pub struct MountedLibrary {
    root: PathBuf,
}

impl MountedLibrary {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
}

impl RemoteLibrary for MountedLibrary {
    fn files(&self, left_out: &[String]) -> io::Result<RemoteListing> {
        let Walked { files, unread, .. } = walk_without(&self.root, left_out)?;
        if files.is_empty() {
            // An unmounted share is an empty folder: never a reason to
            // offer the whole library as gone.
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} is empty: is the NAS mounted?", self.root.display()),
            ));
        }
        let files = files
            .into_iter()
            .map(|(path, f)| RemoteFile::new(path, f.size, f.modified))
            .collect();
        Ok(RemoteListing { files, unread })
    }

    fn folders(&self, folder: &str) -> io::Result<Vec<String>> {
        let mut found = Vec::new();
        for entry in fs::read_dir(self.root.join(folder))? {
            let entry = entry?;
            if entry.file_type().is_ok_and(|kind| kind.is_dir())
                && let Ok(name) = entry.file_name().into_string()
            {
                found.push(name);
            }
        }
        Ok(shown_folders(found.into_iter()))
    }

    fn open(&self, file: &RemoteFile, from: u64) -> io::Result<Opened> {
        let mut opened = File::open(self.root.join(&file.nas_path))?;
        let meta = opened.metadata()?;
        // As If-Range: a file changed since the listing comes whole.
        let same = meta.len() == file.size && modified_ms(&meta) == file.modified;
        let partial = from > 0 && same;
        if partial {
            opened.seek(SeekFrom::Start(from))?;
        }
        Ok(Opened {
            reader: Box::new(opened),
            partial,
        })
    }
}

/// Whether `folder` is on FAT or exFAT. In a Flatpak, a folder from the
/// folder chooser is seen through the document portal, and the mount table
/// doesn't say what's behind it: there, a name FAT refuses is tried.
fn is_fat_folder(folder: &Path) -> bool {
    let Ok(table) = fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    match filesystem_of(&table, folder).as_deref() {
        Some("vfat" | "exfat" | "msdos" | "fuse.exfat") => true,
        Some("fuse.portal") => refuses_a_colon(folder),
        _ => false,
    }
}

fn refuses_a_colon(folder: &Path) -> bool {
    let trial = folder.join(format!("{PART_PREFIX}:"));
    match OpenOptions::new().create_new(true).write(true).open(&trial) {
        Ok(_) => {
            let _ = fs::remove_file(trial);
            false
        }
        Err(err) => err.raw_os_error() == Some(libc::EINVAL),
    }
}

/// Whether `folder` is on a network share (NFS, SMB, rclone, sshfs, gvfs):
/// the NAS's own files, not a copy here. Read from this process's mount
/// table, which a Flatpak has too.
pub fn is_network_folder(folder: &Path) -> bool {
    let Ok(table) = fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    filesystem_of(&table, folder).is_some_and(|fs_type| is_network_filesystem(&fs_type))
}

fn is_network_filesystem(fs_type: &str) -> bool {
    const NETWORK: [&str; 12] = [
        "nfs",
        "nfs4",
        "cifs",
        "smb3",
        "smbfs",
        "ncpfs",
        "afs",
        "ceph",
        "glusterfs",
        "9p",
        "davfs",
        "sshfs",
    ];
    const FUSE: [&str; 7] = [
        "rclone",
        "sshfs",
        "gvfsd-fuse",
        "davfs2",
        "s3fs",
        "smbnetfs",
        "curlftpfs",
    ];
    NETWORK.contains(&fs_type)
        || fs_type
            .strip_prefix("fuse.")
            .is_some_and(|kind| FUSE.contains(&kind))
}

/// The type of the filesystem `folder` is on, from a mountinfo table: the
/// longest mount point above it (the last one, where mounts are stacked).
fn filesystem_of(table: &str, folder: &Path) -> Option<String> {
    let folder = folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf());
    let mut best: Option<(usize, String)> = None;
    for line in table.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let Some(mount_point) = left.split(' ').nth(4) else {
            continue;
        };
        let Some(fs_type) = right.split(' ').next() else {
            continue;
        };
        let mount_point = PathBuf::from(unescape_mount(mount_point));
        if folder.starts_with(&mount_point) {
            let depth = mount_point.components().count();
            if best.as_ref().is_none_or(|(d, _)| depth >= *d) {
                best = Some((depth, fs_type.to_owned()));
            }
        }
    }
    best.map(|(_, fs_type)| fs_type)
}

/// mountinfo writes space, tab, newline and backslash as `\040` and so on.
fn unescape_mount(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let value =
                (bytes[i + 1] - b'0') * 64 + (bytes[i + 2] - b'0') * 8 + (bytes[i + 3] - b'0');
            out.push(value);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `inner` is `outer` or inside it (both as given and canonical).
pub fn is_inside(inner: &Path, outer: &Path) -> bool {
    let canonical = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let plain = |p: &Path| -> PathBuf {
        p.components()
            .filter(|c| !matches!(c, Component::CurDir))
            .collect()
    };
    plain(inner).starts_with(plain(outer)) || canonical(inner).starts_with(canonical(outer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_paths() {
        assert!(is_safe_path("Artist/Album/01 Song.flac"));
        assert!(!is_safe_path("../x.flac"));
        assert!(!is_safe_path("a/../../x.flac"));
        assert!(!is_safe_path("/etc/passwd"));
        assert!(!is_safe_path("a//b"));
        assert!(!is_safe_path("a/.hidden/b.flac"));
        assert!(!is_safe_path(""));
    }

    #[test]
    fn a_part_files_name_is_never_too_long() {
        assert_eq!(part_name("01 Song.flac"), ".jcpull-01 Song.flac");
        let dir = tempfile::tempdir().unwrap();
        let target = FolderTarget::new(dir.path().to_path_buf());
        // 255 bytes of letters with two each: as long as a name may be.
        let long = |last: &str| format!("{}{last}.flac", "ü".repeat(124));
        for name in [long("ab"), long("cd")] {
            assert!(name.len() > MAX_NAME - PART_PREFIX.len());
            drop(target.open_part(&name, false).unwrap());
            target.commit(&name, 0).unwrap();
            assert!(dir.path().join(&name).exists());
        }
        assert_ne!(part_name(&long("ab")), part_name(&long("cd")));
    }

    #[test]
    fn network_shares_are_told_from_local_folders() {
        let table = "\
22 1 259:2 / / rw,relatime shared:1 - btrfs /dev/nvme0n1p2 rw,subvol=/root
40 22 259:2 /home /home rw,relatime shared:2 - btrfs /dev/nvme0n1p2 rw,subvol=/home
90 40 0:50 / /home/u/NAS\\040Music rw,relatime shared:60 - cifs //nas/music rw,vers=3.1.1
91 40 0:51 / /mnt/nfs rw,relatime shared:61 - nfs4 nas:/music rw
92 40 0:52 / /run/user/1000/gvfs rw,nosuid shared:62 - fuse.gvfsd-fuse gvfsd-fuse rw
93 40 0:53 / /media/usb rw shared:63 - fuseblk /dev/sdb1 rw";
        let fs = |p: &str| filesystem_of(table, Path::new(p));
        assert_eq!(fs("/home/u/Music").as_deref(), Some("btrfs"));
        assert_eq!(fs("/home/u/NAS Music/Album").as_deref(), Some("cifs"));
        assert_eq!(fs("/mnt/nfs/x").as_deref(), Some("nfs4"));
        assert!(is_network_filesystem(&fs("/home/u/NAS Music").unwrap()));
        assert!(is_network_filesystem(
            &fs("/run/user/1000/gvfs/smb-share").unwrap()
        ));
        assert!(is_network_filesystem("fuse.rclone"));
        // ntfs-3g and other local FUSE disks are local.
        assert!(!is_network_filesystem(&fs("/media/usb/Music").unwrap()));
        assert!(!is_network_filesystem("btrfs"));
    }

    #[test]
    fn inside() {
        assert!(is_inside(Path::new("/a/b/c"), Path::new("/a/b")));
        assert!(is_inside(Path::new("/a/b"), Path::new("/a/b")));
        assert!(!is_inside(Path::new("/a/bc"), Path::new("/a/b")));
    }

    #[test]
    fn the_target_writes_parts_beside_their_place_and_removes_empty_folders() {
        let dir = tempfile::tempdir().unwrap();
        let target = FolderTarget::new(dir.path().to_path_buf());
        {
            let mut part = target.open_part("A/B/01.flac", false).unwrap();
            part.write_all(b"abc").unwrap();
        }
        assert!(dir.path().join("A/B/.jcpull-01.flac").exists());
        assert_eq!(target.part_size("A/B/01.flac"), 3);
        // Hidden: not one of the folder's files.
        assert!(target.files().unwrap().files.is_empty());
        {
            let mut part = target.open_part("A/B/01.flac", true).unwrap();
            part.write_all(b"de").unwrap();
        }
        target.commit("A/B/01.flac", 0).unwrap();
        assert_eq!(fs::read(dir.path().join("A/B/01.flac")).unwrap(), b"abcde");
        assert_eq!(target.part_size("A/B/01.flac"), 0);
        assert_eq!(target.files().unwrap().files["A/B/01.flac"].size, 5);
        fs::write(dir.path().join("A/kept.txt"), b"mine").unwrap();
        target.remove("A/B/01.flac").unwrap();
        assert!(!dir.path().join("A/B").exists());
        assert!(dir.path().join("A/kept.txt").exists());
        assert!(target.open_part("../escape.flac", false).is_err());
    }

    #[test]
    fn an_empty_mount_is_not_a_library() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            MountedLibrary::new(dir.path().to_path_buf())
                .files(&[])
                .is_err()
        );
        assert!(
            MountedLibrary::new(dir.path().join("missing"))
                .files(&[])
                .is_err()
        );
    }

    #[test]
    fn mounted_files_resume_only_when_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.flac"), b"0123456789").unwrap();
        let library = MountedLibrary::new(dir.path().to_path_buf());
        let file = library.files(&[]).unwrap().files.remove(0);
        let mut rest = String::new();
        let mut opened = library.open(&file, 4).unwrap();
        assert!(opened.partial);
        opened.reader.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "456789");
        let changed = RemoteFile {
            modified: file.modified - 1000,
            ..file
        };
        let opened = library.open(&changed, 4).unwrap();
        assert!(!opened.partial);
    }

    use std::io::Read;
}
