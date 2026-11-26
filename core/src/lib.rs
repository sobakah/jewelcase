//! Jewelcase's GTK-free core: library database, scanner, queue and playback
//! (CONCEPT.md §2, "Crate / module layout").

pub mod analysis;
pub mod db;
pub mod library;
pub mod matching;
pub mod playback;
pub mod playlist_files;
pub mod queue;
pub mod similar;
pub mod spread;
