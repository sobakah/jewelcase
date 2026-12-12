//! Starting Jewelcase again: for another language (Preferences), or a new
//! version (the update notice).

use std::cell::Cell;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use adw::prelude::*;
use gtk::glib;

use crate::application::JewelcaseApplication;

thread_local! {
    /// Set when main should start this program again once it's done.
    static AGAIN: Cell<bool> = const { Cell::new(false) };
}

/// Quits and starts this same program again. Not for a program replaced
/// by an update (updates.rs): this one's file is gone then.
pub fn restart() {
    AGAIN.set(true);
    quit(|| AGAIN.set(false));
}

/// Quits; `refused` runs if Jewelcase stays. Closing may keep the app
/// (background playback) or be cancelled (a running tool asks first): it
/// quits for good once the windows are gone, else it's off.
pub fn quit(refused: impl FnOnce() + 'static) {
    let app = JewelcaseApplication::get();
    app.activate_action("quit", None);
    glib::timeout_add_seconds_local_once(2, move || {
        let app = JewelcaseApplication::get();
        if app.windows().is_empty() {
            app.quit();
        } else {
            refused();
        }
    });
}

/// The end of main: becomes a new Jewelcase if `restart` asked for it. In
/// the same process, so it also works in a Flatpak, whose sandbox ends with
/// its first process.
pub fn start_again_if_asked() {
    if !AGAIN.get() {
        return;
    }
    let program = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("jewelcase"));
    let mut command = Command::new(program);
    crate::i18n::restore_system_language(&mut command);
    let err = command.exec();
    tracing::warn!("Cannot start Jewelcase again: {err}");
}
