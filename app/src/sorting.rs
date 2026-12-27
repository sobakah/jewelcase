//! The sort orders of the album and artist grids (the `album-sort` and
//! `artist-sort` settings). The library and its Spotify section (saved
//! albums, followed artists) are sorted by the same rules, each on its own
//! (CONCEPT.md §9.8).

use std::borrow::Cow;
use std::cmp::Ordering;

use jewelcase_core::db::{Album, Artist, SpotifyAlbum, SpotifyArtist};
use jewelcase_core::library::titles::sort_key;

/// What an album is sorted by: borrowed from a library album (sorting
/// compares the same albums many times), made for a Spotify one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumKey<'a> {
    pub artist: Cow<'a, str>,
    pub title: Cow<'a, str>,
    pub year: Option<i32>,
    /// Larger is newer.
    pub added: i64,
}

impl<'a> AlbumKey<'a> {
    pub fn local(album: &'a Album) -> Self {
        Self {
            artist: Cow::Borrowed(&album.artist_sort),
            title: Cow::Borrowed(&album.sort_title),
            year: album.year,
            added: album.added,
        }
    }

    /// `position` is the album's place in Spotify's list of saved albums,
    /// which has the most recently saved first.
    pub fn spotify(album: &SpotifyAlbum, position: usize) -> Self {
        Self {
            artist: Cow::Owned(sort_key(&album.artist)),
            title: Cow::Owned(sort_key(&album.name)),
            year: album.year,
            added: -(position as i64),
        }
    }
}

/// `sort` is the `album-sort` setting: "artist" (then year, then title),
/// "title", "year" (newest first) or "added" (newest first).
pub fn compare_albums(sort: &str, a: &AlbumKey, b: &AlbumKey) -> Ordering {
    let by_artist = || {
        a.artist
            .cmp(&b.artist)
            .then(a.year.cmp(&b.year))
            .then(a.title.cmp(&b.title))
    };
    match sort {
        "title" => a.title.cmp(&b.title).then_with(by_artist),
        "year" => b.year.cmp(&a.year).then_with(by_artist),
        "added" => b.added.cmp(&a.added).then_with(by_artist),
        _ => by_artist(),
    }
}

/// What an artist is sorted by (borrowed or made, as `AlbumKey`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistKey<'a> {
    pub name: Cow<'a, str>,
    /// Larger is newer.
    pub added: i64,
}

impl<'a> ArtistKey<'a> {
    pub fn local(artist: &'a Artist) -> Self {
        Self {
            name: Cow::Borrowed(&artist.sort_name),
            added: artist.added,
        }
    }

    /// `position` is the artist's place in Spotify's list of followed
    /// artists, which has the most recently followed first.
    pub fn spotify(artist: &SpotifyArtist, position: usize) -> Self {
        Self {
            name: Cow::Owned(sort_key(&artist.name)),
            added: -(position as i64),
        }
    }
}

/// `sort` is the `artist-sort` setting: "name" or "added" (newest first).
pub fn compare_artists(sort: &str, a: &ArtistKey, b: &ArtistKey) -> Ordering {
    let by_name = || a.name.cmp(&b.name);
    match sort {
        "added" => b.added.cmp(&a.added).then_with(by_name),
        _ => by_name(),
    }
}

/// Sorts a Spotify list, kept in Spotify's order (newest first), by a key
/// made from each item and its place there.
pub fn sort_spotify<T, K>(
    items: Vec<T>,
    key: impl Fn(&T, usize) -> K,
    compare: impl Fn(&K, &K) -> Ordering,
) -> Vec<T> {
    let mut keyed: Vec<(K, T)> = items
        .into_iter()
        .enumerate()
        .map(|(position, item)| (key(&item, position), item))
        .collect();
    keyed.sort_by(|(a, _), (b, _)| compare(a, b));
    keyed.into_iter().map(|(_, item)| item).collect()
}

/// A playlist in "Add to Playlist…": whether it has any of the songs
/// (those come first, sorted among themselves), whether it's Liked Songs
/// (right after those, the owner's wish), its name and when it last changed
/// (Unix seconds).
#[derive(Debug, Clone, Copy)]
pub struct PickerKey<'a> {
    pub has: bool,
    pub liked: bool,
    pub name: &'a str,
    pub changed: i64,
}

/// `sort` is the `playlist-picker-sort` setting: "changed" (the most
/// recently changed first) or "name" (A to Z), with "-reversed" for the
/// other way round. Playlists that have some of the songs come first
/// either way.
pub fn compare_picker(sort: &str, a: &PickerKey, b: &PickerKey) -> Ordering {
    let (by, reversed) = match sort.strip_suffix("-reversed") {
        Some(by) => (by, true),
        None => (sort, false),
    };
    let name = || a.name.to_lowercase().cmp(&b.name.to_lowercase());
    let order = match by {
        "name" => name().then(b.changed.cmp(&a.changed)),
        _ => b.changed.cmp(&a.changed).then_with(name),
    };
    let group = |key: &PickerKey| match (key.liked, key.has) {
        (false, true) => 0,
        (true, _) => 1,
        (false, false) => 2,
    };
    group(a)
        .cmp(&group(b))
        .then(if reversed { order.reverse() } else { order })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Playlists that have the songs first, then the rest, each sorted as
    /// chosen; reversing doesn't move the groups.
    #[test]
    fn the_picker_keeps_playlists_with_the_songs_first() {
        let key = |has, name, changed| PickerKey {
            has,
            liked: name == "Liked",
            name,
            changed,
        };
        let list = [
            key(false, "b", 30),
            key(true, "z", 10),
            key(false, "A", 20),
            key(true, "c", 40),
        ];
        let sorted = |sort: &str| {
            let mut list = list.to_vec();
            list.sort_by(|a, b| compare_picker(sort, a, b));
            list.iter().map(|k| k.name).collect::<Vec<_>>()
        };
        assert_eq!(sorted("changed"), ["c", "z", "b", "A"]);
        assert_eq!(sorted("changed-reversed"), ["z", "c", "A", "b"]);
        assert_eq!(sorted("name"), ["c", "z", "A", "b"]);
        assert_eq!(sorted("name-reversed"), ["z", "c", "b", "A"]);

        // Liked Songs in between, also when it has the song.
        for has in [false, true] {
            let liked = key(has, "Liked", 0);
            for sort in ["changed", "changed-reversed", "name", "name-reversed"] {
                let mut list = [&list[..], &[liked]].concat();
                list.sort_by(|a, b| compare_picker(sort, a, b));
                assert_eq!(list[2].name, "Liked", "{sort}, {has}");
            }
        }
    }

    fn saved(name: &str, artist: &str, year: i32) -> SpotifyAlbum {
        SpotifyAlbum {
            name: name.into(),
            artist: artist.into(),
            year: Some(year),
            ..SpotifyAlbum::default()
        }
    }

    fn names(albums: &[SpotifyAlbum]) -> Vec<&str> {
        albums.iter().map(|a| a.name.as_str()).collect()
    }

    /// Spotify's list, most recently saved first.
    fn spotify_albums() -> Vec<SpotifyAlbum> {
        vec![
            saved("Wallsocket", "underscores", 2023),
            saved("The Fame", "Lady Gaga", 2008),
            saved("Brat", "Charli xcx", 2024),
            saved("Product", "SOPHIE", 2015),
            saved("A Hard Day's Night", "The Beatles", 1964),
        ]
    }

    fn sorted_albums(sort: &str) -> Vec<SpotifyAlbum> {
        sort_spotify(spotify_albums(), AlbumKey::spotify, |a, b| {
            compare_albums(sort, a, b)
        })
    }

    #[test]
    fn saved_albums_follow_the_album_sort() {
        // By artist, without "The": Beatles, Charli, Lady Gaga, SOPHIE, underscores.
        assert_eq!(
            names(&sorted_albums("artist")),
            [
                "A Hard Day's Night",
                "Brat",
                "The Fame",
                "Product",
                "Wallsocket"
            ]
        );
        // By title, without the article: "Fame" between "Brat" and "Hard".
        assert_eq!(
            names(&sorted_albums("title")),
            [
                "Brat",
                "The Fame",
                "A Hard Day's Night",
                "Product",
                "Wallsocket"
            ]
        );
        assert_eq!(
            names(&sorted_albums("year")),
            [
                "Brat",
                "Wallsocket",
                "Product",
                "The Fame",
                "A Hard Day's Night"
            ]
        );
        // Date added keeps Spotify's order: the most recently saved first.
        assert_eq!(names(&sorted_albums("added")), names(&spotify_albums()));
    }

    #[test]
    fn local_albums_sort_as_before() {
        let album = |title: &'static str, artist: &'static str, year, added| AlbumKey {
            artist: artist.into(),
            title: title.into(),
            year: Some(year),
            added,
        };
        let mut albums = [
            album("25", "adele", 2015, 300),
            album("19", "adele", 2008, 100),
            album("1000 forms of fear", "sia", 2014, 200),
        ];
        albums.sort_by(|a, b| compare_albums("artist", a, b));
        assert_eq!(albums.map(|a| a.title), ["19", "25", "1000 forms of fear"]);
        let mut albums = [
            album("19", "adele", 2008, 100),
            album("25", "adele", 2015, 300),
            album("1000 forms of fear", "sia", 2014, 200),
        ];
        albums.sort_by(|a, b| compare_albums("added", a, b));
        assert_eq!(albums.map(|a| a.title), ["25", "1000 forms of fear", "19"]);
    }

    #[test]
    fn artists_sort_by_name_or_date_added() {
        // Spotify's list, most recently followed first.
        let followed = |name: &str| SpotifyArtist {
            name: name.into(),
            ..SpotifyArtist::default()
        };
        let spotify = vec![
            followed("SOPHIE"),
            followed("The Beatles"),
            followed("Arca"),
        ];
        let by = |sort: &str| {
            sort_spotify(spotify.clone(), ArtistKey::spotify, |a, b| {
                compare_artists(sort, a, b)
            })
            .into_iter()
            .map(|a| a.name)
            .collect::<Vec<_>>()
        };
        assert_eq!(by("name"), ["Arca", "The Beatles", "SOPHIE"]);
        assert_eq!(by("added"), ["SOPHIE", "The Beatles", "Arca"]);

        let local = |name: &'static str, added| ArtistKey {
            name: name.into(),
            added,
        };
        let mut artists = [
            local("adele", 100),
            local("sia", 200),
            local("beyonce", 200),
        ];
        artists.sort_by(|a, b| compare_artists("added", a, b));
        // Newest first; the same date by name.
        assert_eq!(artists.map(|a| a.name), ["beyonce", "sia", "adele"]);
    }
}
