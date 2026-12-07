//! Biographies of Spotify artists outside the library (CONCEPT.md §8):
//! kept, so a page opened again doesn't ask Wikidata and Wikipedia. Also
//! whether they sing in Cantonese (§5.1), from the same Wikidata item.

use rusqlite::{OptionalExtension, params};

use super::{Database, Result};

/// What Wikipedia said about a Spotify artist, and when.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SpotifyArtistBio {
    /// The Wikipedia language asked for.
    pub language: String,
    /// `None` with `wikipedia_url`: no summary; without: not found.
    pub bio: Option<String>,
    pub wikipedia_url: Option<String>,
    /// Unix seconds.
    pub checked: i64,
}

impl Database {
    /// The biography kept for a Spotify artist, if they were asked for.
    pub fn spotify_artist_bio(&self, spotify_id: &str) -> Result<Option<SpotifyArtistBio>> {
        Ok(self
            .conn
            .query_row(
                "SELECT language, bio, wikipedia_url, checked FROM spotify_artist_bio
                 WHERE spotify_id = ?1",
                [spotify_id],
                |row| {
                    Ok(SpotifyArtistBio {
                        language: row.get(0)?,
                        bio: row.get(1)?,
                        wikipedia_url: row.get(2)?,
                        checked: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Keeps a Spotify artist's biography in place of the one before.
    pub fn store_spotify_artist_bio(
        &mut self,
        spotify_id: &str,
        bio: &SpotifyArtistBio,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO spotify_artist_bio
               (spotify_id, language, bio, wikipedia_url, checked)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                spotify_id,
                bio.language,
                bio.bio,
                bio.wikipedia_url,
                bio.checked
            ],
        )?;
        Ok(())
    }
}

impl Database {
    /// Whether a Spotify artist sings in Cantonese as kept (`None` inside:
    /// Wikidata didn't know them), and when it was asked.
    pub fn spotify_artist_cantonese(
        &self,
        spotify_id: &str,
    ) -> Result<Option<(Option<bool>, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT cantonese, checked FROM spotify_artist_cantonese WHERE spotify_id = ?1",
                [spotify_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    pub fn store_spotify_artist_cantonese(
        &mut self,
        spotify_id: &str,
        cantonese: Option<bool>,
        now: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO spotify_artist_cantonese (spotify_id, cantonese, checked)
             VALUES (?1, ?2, ?3)",
            params![spotify_id, cantonese, now],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_biography_is_kept_and_replaced() {
        let mut db = Database::open_in_memory().unwrap();
        assert_eq!(db.spotify_artist_bio("abc").unwrap(), None);
        let found = SpotifyArtistBio {
            language: "de".into(),
            bio: Some("A band.".into()),
            wikipedia_url: Some("https://de.wikipedia.org/wiki/A".into()),
            checked: 100,
        };
        db.store_spotify_artist_bio("abc", &found).unwrap();
        assert_eq!(db.spotify_artist_bio("abc").unwrap(), Some(found));
        // Not found any more: replaced, not added.
        let missing = SpotifyArtistBio {
            language: "de".into(),
            checked: 200,
            ..Default::default()
        };
        db.store_spotify_artist_bio("abc", &missing).unwrap();
        assert_eq!(db.spotify_artist_bio("abc").unwrap(), Some(missing));
        assert_eq!(db.spotify_artist_bio("other").unwrap(), None);
    }

    #[test]
    fn whether_an_artist_sings_cantonese_is_kept() {
        let mut db = Database::open_in_memory().unwrap();
        assert_eq!(db.spotify_artist_cantonese("abc").unwrap(), None);
        db.store_spotify_artist_cantonese("abc", Some(true), 100)
            .unwrap();
        assert_eq!(
            db.spotify_artist_cantonese("abc").unwrap(),
            Some((Some(true), 100))
        );
        db.store_spotify_artist_cantonese("abc", None, 200).unwrap();
        assert_eq!(
            db.spotify_artist_cantonese("abc").unwrap(),
            Some((None, 200))
        );
        // Cleared with the biographies.
        db.clear_cache(super::super::CacheKind::Biographies, None)
            .unwrap();
        assert_eq!(db.spotify_artist_cantonese("abc").unwrap(), None);
    }
}
