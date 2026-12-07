//! lyrembed: lyrics search, checking and romanization (CONCEPT.md §10.1).
//!
//! lyrembed offers a D-Bus interface, which the bus starts on demand once
//! `lyrembed --install-dbus-service` has run; it's the only way a Flatpak
//! can reach it. Without it, the player starts the program.

use std::ffi::OsString;
use std::path::Path;

use crate::{Version, config_path, read_json};

/// How to install it (pipx, from its repository, with romanization).
pub const INSTALL_COMMAND: &str =
    "pipx install \"lyrembed[all] @ git+https://github.com/sobakah/lyrembed.git\"";
/// Lets the session bus start lyrembed when Jewelcase calls it.
pub const SERVICE_ARG: &str = "--install-dbus-service";
pub const SERVICE_COMMAND: &str = "lyrembed --install-dbus-service";

/// lyrembed's D-Bus interface (`lyrembed/dbus_service.py`). It opens its
/// pages in the browser itself: their address never comes over the bus.
pub const BUS_NAME: &str = "io.github.sobakah.lyrembed";
pub const OBJECT_PATH: &str = "/io/github/sobakah/lyrembed";
pub const INTERFACE: &str = "io.github.sobakah.lyrembed1";

/// `lyrembed <album dir> --auto`: tag tracks with confident matches.
pub fn auto_args(program: &Path, album_dir: &Path) -> Vec<OsString> {
    vec![
        program.into(),
        album_dir.into(),
        "--auto".into(),
        "--color".into(),
        "never".into(),
    ]
}

/// `lyrembed <album dir> --no-browser`: the album's page, opened by the app.
pub fn page_args(program: &Path, album_dir: &Path) -> Vec<OsString> {
    vec![program.into(), album_dir.into(), "--no-browser".into()]
}

pub fn version_args(program: &Path) -> Vec<OsString> {
    vec![program.into(), "--version".into()]
}

/// What a `--auto` run's exit code means (§10.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoResult {
    /// Done; may also mean nothing confident was found.
    Done,
    /// Some files couldn't be written.
    SomeFailed,
    /// Unusable folder or config.
    Unusable,
    Cancelled,
    Other(i32),
}

pub fn auto_result(exit_code: i32) -> AutoResult {
    match exit_code {
        0 => AutoResult::Done,
        1 => AutoResult::SomeFailed,
        2 => AutoResult::Unusable,
        130 => AutoResult::Cancelled,
        code => AutoResult::Other(code),
    }
}

/// What the player reads from lyrembed's config (it never writes it).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    /// "below" keeps the original script for dual-line display.
    pub romanization_layout: Option<String>,
    pub max_file_count: Option<u64>,
    /// The languages its D-Bus service romanizes (`GetInfo`'s `Romanizes`:
    /// `ko`, `ja`, `zh`, `yue`, `any`); empty when read from the config.
    pub romanizes: Vec<String>,
}

impl Config {
    pub fn read() -> Self {
        Self::from_path(&config_path("lyrembed"))
    }

    pub fn from_path(path: &Path) -> Self {
        let Some(json) = read_json(path) else {
            return Self::default();
        };
        let settings = json.get("settings").unwrap_or(&json);
        Self {
            romanization_layout: settings
                .get("romanization_layout")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
            max_file_count: settings.get("max_file_count").and_then(|v| v.as_u64()),
            romanizes: Vec::new(),
        }
    }

    /// lyrembed's default ("replace") drops the original script (§10.1).
    pub fn keeps_original(&self) -> bool {
        self.romanization_layout.as_deref() == Some("below")
    }
}

/// Whether this lyrembed can romanize for display without D-Bus
/// (`romanize --stdio`, §5.1): the program is probed, not its version.
/// `help` is the output of `lyrembed romanize --help`.
pub fn supports_romanize_stdio(help: &str) -> bool {
    help.contains("--stdio")
}

/// Whether `romanize --stdio` takes the `han_hint` "yue" (Cantonese, in
/// Jyutping): its help lists the hints. Older versions drop a hint they
/// don't know, so Chinese would lose the "zh" it otherwise gets.
pub fn understands_cantonese_hint(help: &str) -> bool {
    help.contains("\"yue\"")
}

/// Shown when automatic romanization isn't possible.
pub fn romanize_requirement(version: Option<Version>) -> String {
    match version {
        Some(version) => format!(
            "lyrembed {version} has no “romanize --stdio”, which automatic romanization needs"
        ),
        None => "Automatic romanization needs lyrembed".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes() {
        assert_eq!(auto_result(0), AutoResult::Done);
        assert_eq!(auto_result(1), AutoResult::SomeFailed);
        assert_eq!(auto_result(2), AutoResult::Unusable);
        assert_eq!(auto_result(130), AutoResult::Cancelled);
        assert_eq!(auto_result(9), AutoResult::Other(9));
    }

    #[test]
    fn reads_config() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(
            &path,
            r#"{"settings": {"romanization_layout": "below", "max_file_count": 250}}"#,
        )
        .unwrap();
        let config = Config::from_path(&path);
        assert!(config.keeps_original());
        assert_eq!(config.max_file_count, Some(250));
        assert!(!Config::from_path(&dir.path().join("missing.json")).keeps_original());
    }

    #[test]
    fn romanize_probe() {
        assert!(supports_romanize_stdio(
            "usage: lyrembed romanize [--stdio]"
        ));
        assert!(!supports_romanize_stdio("usage: lyrembed [-h] [--version]"));
    }

    #[test]
    fn the_cantonese_hint_is_read_from_the_help() {
        // lyrembed 1.3.0's and 1.2.0's wording.
        assert!(understands_cantonese_hint(
            r#"{"id": ..., "lyrics": "...", "han_hint": "ja" | "zh" | "yue" | null}"#
        ));
        assert!(!understands_cantonese_hint(
            r#"{"id": ..., "lyrics": "...", "han_hint": "ja" | "zh" | null}"#
        ));
    }
}
