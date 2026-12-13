//! Starting Jewelcase again: for another language (Preferences), or a new
//! version (the update notice).

use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use adw::prelude::*;
use gtk::glib;

use crate::application::JewelcaseApplication;

thread_local! {
    /// Set when main should start this program again once it's done.
    static AGAIN: Cell<bool> = const { Cell::new(false) };
    /// What to undo if the quit asked for is refused (`quit_refused`).
    static REFUSED: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

/// Quits and starts this same program again: also when an update has
/// replaced its file meanwhile (`program`).
pub fn restart() {
    AGAIN.set(true);
    quit(|| AGAIN.set(false));
}

/// Quits; `refused` runs if Jewelcase stays: closing asks first while a
/// tool runs, and the answer may come at any time (`quit_refused`).
pub fn quit(refused: impl FnOnce() + 'static) {
    REFUSED.replace(Some(Box::new(refused)));
    let app = JewelcaseApplication::get();
    app.activate_action("quit", None);
    glib::timeout_add_seconds_local_once(2, || {
        let app = JewelcaseApplication::get();
        if app.windows().is_empty() {
            app.quit();
        }
    });
}

/// Jewelcase stays after all (closing asked first and was answered
/// with no): a restart waiting on the quit is off.
pub fn quit_refused() {
    if let Some(refused) = REFUSED.take() {
        refused();
    }
}

/// The end of main: becomes a new Jewelcase if `restart` asked for it. In
/// the same process, so it also works in a Flatpak, whose sandbox ends with
/// its first process.
pub fn start_again_if_asked() {
    if !AGAIN.get() {
        return;
    }
    let mut command = Command::new(program(std::env::current_exe()));
    crate::i18n::restore_system_language(&mut command);
    let err = command.exec();
    tracing::warn!("Cannot start Jewelcase again: {err}");
}

/// The program to start again. An update that replaced its file leaves
/// Linux naming this one "PATH (deleted)": the new file is at PATH.
fn program(exe: std::io::Result<PathBuf>) -> PathBuf {
    let fallback = || PathBuf::from("jewelcase");
    let Ok(exe) = exe else {
        return fallback();
    };
    let bytes = exe.as_os_str().as_bytes();
    let path = match bytes.strip_suffix(b" (deleted)") {
        Some(rest) => Path::new(OsStr::from_bytes(rest)),
        None => exe.as_path(),
    };
    if path.is_file() {
        path.to_path_buf()
    } else {
        fallback()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Restart Now after an update was installed closed Jewelcase for
    /// good: its own file was "…/jewelcase (deleted)", which can't start.
    #[test]
    fn starts_the_file_that_replaced_this_one() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("jewelcase");
        std::fs::write(&exe, "").unwrap();
        let deleted = PathBuf::from(format!("{} (deleted)", exe.display()));
        assert_eq!(program(Ok(deleted)), exe);
        assert_eq!(program(Ok(exe.clone())), exe);
        // Nothing there any more: whichever jewelcase PATH finds.
        let gone = PathBuf::from(format!("{} (deleted)", dir.path().join("x").display()));
        assert_eq!(program(Ok(gone)), PathBuf::from("jewelcase"));
        assert_eq!(
            program(Err(std::io::Error::other("no /proc"))),
            PathBuf::from("jewelcase")
        );
    }

    /// A restart whose quit waited on "A Tool Is Still Running" for more
    /// than two seconds turned into a plain quit.
    #[test]
    fn a_restart_stays_asked_until_the_quit_is_refused() {
        AGAIN.set(true);
        REFUSED.replace(Some(Box::new(|| AGAIN.set(false))));
        assert!(AGAIN.get());
        quit_refused();
        assert!(!AGAIN.get());
        // Refusing again later doesn't call anything twice.
        AGAIN.set(true);
        quit_refused();
        assert!(AGAIN.get());
        AGAIN.set(false);
    }
}
