//! The UI's language: the system's, or the one chosen in Preferences (the
//! `language` setting), and the translations in `po/`.
//!
//! gettext reads the language from the environment (`LANGUAGE`), so a choice
//! is put there, once, before any text is shown; texts already on screen
//! don't change. A new choice therefore needs a restart.

use std::ffi::OsString;
use std::process::Command;
use std::sync::OnceLock;

use gettextrs::{LocaleCategory, bind_textdomain_codeset, bindtextdomain, setlocale, textdomain};
use gtk::gio;
use gtk::prelude::*;

use crate::config::{self, APP_ID, GETTEXT_PACKAGE};

/// The setting's value for the system's language.
pub const SYSTEM: &str = "system";

pub struct Language {
    /// The setting's value, and the catalogue's name in `po/`.
    pub code: &'static str,
    /// In the language itself, so it's found in any other.
    pub name: &'static str,
    /// Locales that speak it, for the names of months and days.
    locales: &'static [&'static str],
}

/// The languages that can be chosen: English, and each in `po/LINGUAS`.
pub const LANGUAGES: [Language; 2] = [
    Language {
        code: "en",
        name: "English",
        locales: &["en_GB.UTF-8", "en_US.UTF-8", "C.UTF-8"],
    },
    Language {
        code: "de",
        name: "Deutsch",
        locales: &["de_DE.UTF-8", "de_AT.UTF-8", "de_CH.UTF-8"],
    },
];

/// The setting as it was at the start: the language Jewelcase runs in.
static STARTED_WITH: OnceLock<String> = OnceLock::new();

/// `LANGUAGE` as it was before a choice replaced it.
static SYSTEM_LANGUAGE: OnceLock<Option<OsString>> = OnceLock::new();

/// The system's locale and the translations; called first thing in main.
pub fn init() {
    // Done here: GTK would set it again when it starts, and undo `apply_choice`.
    gtk::disable_setlocale();
    // SAFETY: called first thing in main, before any other thread exists.
    unsafe {
        setlocale(LocaleCategory::LcAll, "");
    }
    let result = bindtextdomain(GETTEXT_PACKAGE, config::locale_dir())
        .and_then(|_| bind_textdomain_codeset(GETTEXT_PACKAGE, "UTF-8"))
        .and_then(|_| textdomain(GETTEXT_PACKAGE));
    if let Err(err) = result {
        eprintln!("Translations unavailable: {err}");
    }
}

/// Switches to the language chosen in Preferences, if one is. Before GTK
/// starts and any text is looked up.
pub fn apply_choice() {
    let choice = gio::Settings::new(APP_ID).string("language");
    STARTED_WITH.get_or_init(|| choice.to_string());
    let Some(language) = LANGUAGES.iter().find(|l| l.code == choice) else {
        return;
    };
    SYSTEM_LANGUAGE.get_or_init(|| std::env::var_os("LANGUAGE"));
    // SAFETY: reading the settings may have started GLib's own threads
    // (dconf's). They only read the environment, which glibc allows beside
    // a change since 2.41 (Fedora 45 and the GNOME 51 runtime are newer).
    unsafe {
        std::env::set_var("LANGUAGE", language.code);
    }
    // gettext ignores LANGUAGE in the C locale.
    let messages = locale(LocaleCategory::LcMessages, "");
    if messages.is_none_or(|l| is_c(&l)) {
        first_available(LocaleCategory::LcMessages, language);
    }
    // The names of months and days come from the locale, not from gettext.
    let time = locale(LocaleCategory::LcTime, "");
    if !time.is_some_and(|l| speaks(&l, language.code)) {
        first_available(LocaleCategory::LcTime, language);
    }
}

/// Whether the language chosen now needs a restart to show.
pub fn needs_restart(settings: &gio::Settings) -> bool {
    STARTED_WITH
        .get()
        .is_some_and(|started| *started != settings.string("language"))
}

/// Gives `command` the system's `LANGUAGE` back, for starting Jewelcase anew:
/// the setting may say something else by then.
pub fn restore_system_language(command: &mut Command) {
    match SYSTEM_LANGUAGE.get() {
        Some(Some(language)) => command.env("LANGUAGE", language),
        Some(None) => command.env_remove("LANGUAGE"),
        None => command,
    };
}

fn locale(category: LocaleCategory, name: &str) -> Option<String> {
    // SAFETY: only called before GTK starts; GLib's threads that may run
    // by then don't format or translate anything.
    let locale = unsafe { setlocale(category, name) };
    locale.map(|l| String::from_utf8_lossy(&l).into_owned())
}

/// The first of the language's locales that's installed; with none, the
/// category stays as it is.
fn first_available(category: LocaleCategory, language: &Language) {
    for name in language.locales {
        if locale(category, name).is_some() {
            return;
        }
    }
}

/// The C locale, also as "C.UTF-8".
fn is_c(locale: &str) -> bool {
    matches!(locale.split('.').next(), Some("" | "C" | "POSIX"))
}

/// Whether a locale ("de_AT.UTF-8") is one of the language ("de").
fn speaks(locale: &str, code: &str) -> bool {
    locale.split(['_', '.', '@']).next() == Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_translation_can_be_chosen() {
        let translated: Vec<&str> = include_str!("../../po/LINGUAS")
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        let offered: Vec<&str> = LANGUAGES
            .iter()
            .map(|l| l.code)
            .filter(|code| *code != "en")
            .collect();
        assert_eq!(offered, translated);
        // The setting refuses values its schema doesn't list.
        let schema = include_str!("../../data/io.github.sobakah.Jewelcase.gschema.xml.in");
        let key = schema
            .split("<key name=\"language\"")
            .nth(1)
            .and_then(|rest| rest.split("</key>").next())
            .expect("the schema has the key");
        for code in LANGUAGES.iter().map(|l| l.code).chain([SYSTEM]) {
            assert!(
                key.contains(&format!("<choice value=\"{code}\"/>")),
                "{code}"
            );
        }
    }

    #[test]
    fn locales_and_their_languages() {
        assert!(speaks("de_AT.UTF-8", "de"));
        assert!(speaks("de", "de"));
        assert!(!speaks("en_US.UTF-8", "de"));
        // Low German isn't German.
        assert!(!speaks("nds_DE.UTF-8", "de"));
        assert!(is_c("C"));
        assert!(is_c("C.UTF-8"));
        assert!(is_c("POSIX"));
        assert!(!is_c("de_DE.UTF-8"));
        assert!(!is_c("ca_ES.UTF-8"));
    }
}
