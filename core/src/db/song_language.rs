//! How a song's Chinese lyrics are romanized, as the user chose (CONCEPT.md
//! §5.1): Mandarin or Cantonese, kept per song, before the language tag,
//! the genres and Wikidata. A choice, not something learnt: it stays when
//! kept answers are cleared.

use rusqlite::{OptionalExtension, params};

use super::{Database, Result};

impl Database {
    /// The language chosen for `song` (its Spotify URI, or `file:` and its
    /// path): "zh" or "yue".
    pub fn song_language(&self, song: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT language FROM song_language WHERE song = ?1",
                [song],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Keeps the choice; `None` goes back to choosing by itself.
    pub fn set_song_language(
        &mut self,
        song: &str,
        language: Option<&str>,
        now: i64,
    ) -> Result<()> {
        match language {
            Some(language) => self.conn.execute(
                "INSERT OR REPLACE INTO song_language (song, language, chosen) VALUES (?1, ?2, ?3)",
                params![song, language, now],
            )?,
            None => self
                .conn
                .execute("DELETE FROM song_language WHERE song = ?1", [song])?,
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moved_files_language_goes_with_it() {
        let mut db = Database::open_in_memory().unwrap();
        db.set_song_language("file:/m/old.flac", Some("yue"), 100)
            .unwrap();
        db.move_tracks(&[("/m/old.flac".into(), "/m/new.flac".into())])
            .unwrap();
        let language = db.song_language("file:/m/new.flac").unwrap();
        assert_eq!(language.as_deref(), Some("yue"));
        assert_eq!(db.song_language("file:/m/old.flac").unwrap(), None);
    }

    #[test]
    fn a_songs_language_is_kept_changed_and_dropped() {
        let mut db = Database::open_in_memory().unwrap();
        let song = "spotify:track:abc";
        assert_eq!(db.song_language(song).unwrap(), None);
        db.set_song_language(song, Some("yue"), 100).unwrap();
        assert_eq!(db.song_language(song).unwrap().as_deref(), Some("yue"));
        db.set_song_language(song, Some("zh"), 200).unwrap();
        assert_eq!(db.song_language(song).unwrap().as_deref(), Some("zh"));
        // Another song isn't touched.
        assert_eq!(db.song_language("file:/music/a.flac").unwrap(), None);
        db.set_song_language(song, None, 300).unwrap();
        assert_eq!(db.song_language(song).unwrap(), None);
    }
}
