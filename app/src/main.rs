mod analyzer;
mod app_icon;
mod application;
mod config;
mod covers;
mod diff;
mod format;
mod frame_stats;
#[cfg(test)]
mod gtk_test;
mod i18n;
mod icons;
mod library;
mod library_folders;
mod lrclib;
mod metadata;
mod mpris;
mod nas;
mod objects;
mod player;
mod preferences_dialog;
mod rename;
mod restart;
mod romanizer;
mod sorting;
mod spotify;
mod storage;
mod style;
mod sync;
mod theme;
mod tools;
mod updates;
mod widgets;
mod window;

use adw::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};
use tracing_subscriber::EnvFilter;

use crate::application::JewelcaseApplication;

static GRESOURCE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/jewelcase.gresource"));

fn main() -> glib::ExitCode {
    i18n::init();
    init_logging();
    // Gatefold's library, settings and folders, before anything opens them.
    rename::migrate();
    i18n::apply_choice();
    register_resources();

    glib::set_application_name(&gettext("Jewelcase"));
    let code = JewelcaseApplication::new().run();
    restart::start_again_if_asked();
    code
}

/// Log level comes from `JEWELCASE_LOG` (e.g. `JEWELCASE_LOG=debug`).
fn init_logging() {
    // librespot's own messages say why streaming fails (CONCEPT.md §9.4).
    let default = if config::is_development() {
        "jewelcase=debug,jewelcase_core=debug,jewelcase_stream=debug,librespot_core=info,\
         librespot_playback=info,librespot_audio=info,librespot_metadata=info"
    } else {
        // Soloist's decisions too: they explain a song cut short. And
        // the hourly count of Spotify requests: it explains a block.
        "warn,jewelcase::spotify::soloist=info,jewelcase_spotify=info"
    };
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("JEWELCASE_LOG").unwrap_or_else(|_| EnvFilter::new(default)),
        )
        .init();
}

fn register_resources() {
    assert!(
        !GRESOURCE.is_empty(),
        "built without resources; build Jewelcase with Meson (see README.md)"
    );
    let resource = gio::Resource::from_data(&glib::Bytes::from_static(GRESOURCE))
        .expect("embedded resource bundle is valid");
    gio::resources_register(&resource);
}
