//! The pull of the library from a NAS (CONCEPT.md §6.5), as Jewelcase
//! Mobile has it (its DESIGN.md §4.4): the NAS's music folder is mirrored
//! into the music folder here, from WebDAV over HTTPS (rclone behind Caddy
//! at :8447) or from the NAS's share mounted here.
//!
//! The rules: a [`PullPlan`] before anything is written (download, adopt a
//! copy made by hand, gone from the NAS); a room check; part files
//! `.jcpull-<name>` resumed with `Range` and `If-Range`; only whole files
//! are copied into place, and only the pull's own copies are removed, after
//! the user agreed. No GTK here: the app runs it on a thread.

pub mod folder;
pub mod plan;
pub mod pull;
pub mod webdav;

pub use folder::{DavLibrary, FolderTarget, MountedLibrary, is_inside, is_network_folder};
pub use plan::{LocalFile, PullPlan, Pulled, RemoteFile};
pub use pull::{Progress, PullError, PullResult, PulledFiles, Puller};
pub use webdav::{DavError, WebDav};

/// The music folder on the NAS's WebDAV server (nas-services' compose file
/// serves the music at `/Music`).
pub const DEFAULT_MUSIC_FOLDER: &str = "Music";
