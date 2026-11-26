//! A shuffle that feels random (CONCEPT.md §7): an artist's songs spread
//! over the whole list instead of falling together, and within an artist,
//! an album's songs spread over that artist's turns (the owner, 2026-11-26;
//! the idea of Spotify's shuffle of 2014, as Jewelcase Mobile has it).
//!
//! Each group of n gets the places `offset + i / n` along the list, `offset`
//! random below `1 / n`, each moved a little at random (a tenth of the gap
//! either way), and the list is sorted by place. A song of unknown artist
//! (or album) is a group of its own, so it lands anywhere.

use std::collections::HashMap;
use std::hash::Hash;

use rand::Rng;
use rand::seq::SliceRandom;

/// A song's artist and album for spreading a shuffle; `None`: unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpreadKey {
    pub artist: Option<String>,
    pub album: Option<i64>,
}

/// How far a place moves at random, as a share of its group's gap (both
/// ways together).
const JITTER: f64 = 0.2;

/// `items` shuffled and spread out by `key_of`. With `after` (the artist of
/// the song playing before the list), the first song isn't by that artist
/// when another can lead.
pub fn spread_shuffle<T>(
    items: Vec<T>,
    key_of: impl Fn(&T) -> SpreadKey,
    after: Option<&str>,
    rng: &mut impl Rng,
) -> Vec<T> {
    if items.len() < 2 {
        return items;
    }
    let keyed: Vec<(SpreadKey, T)> = items.into_iter().map(|t| (key_of(&t), t)).collect();
    let by_artist = groups(keyed, |(key, _)| key.artist.clone());
    // Within each artist, its albums spread over its turns; within an
    // album, at random.
    let artist_orders: Vec<Vec<(SpreadKey, T)>> = by_artist
        .into_iter()
        .map(|songs| {
            let mut albums = groups(songs, |(key, _)| key.album);
            for album in &mut albums {
                album.shuffle(rng);
            }
            spread(albums, rng)
        })
        .collect();
    let mut order = spread(artist_orders, rng);
    if let Some(last) = after
        && order.first().and_then(|(key, _)| key.artist.as_deref()) == Some(last)
        && let Some(other) = order
            .iter()
            .position(|(key, _)| key.artist.as_deref() != Some(last))
    {
        let item = order.remove(other);
        order.insert(0, item);
    }
    order.into_iter().map(|(_, t)| t).collect()
}

/// `items` by `key` in first-seen order; a `None` key is a group of its own.
fn groups<T, K: Eq + Hash>(items: Vec<T>, key: impl Fn(&T) -> Option<K>) -> Vec<Vec<T>> {
    let mut groups: Vec<Vec<T>> = Vec::new();
    let mut index: HashMap<K, usize> = HashMap::new();
    for item in items {
        match key(&item) {
            Some(k) => match index.get(&k) {
                Some(&at) => groups[at].push(item),
                None => {
                    index.insert(k, groups.len());
                    groups.push(vec![item]);
                }
            },
            None => groups.push(vec![item]),
        }
    }
    groups
}

/// The groups' items merged, each group's in its order, spread evenly over
/// the list.
fn spread<T>(groups: Vec<Vec<T>>, rng: &mut impl Rng) -> Vec<T> {
    let mut placed: Vec<(f64, T)> = Vec::new();
    for group in groups {
        let gap = 1.0 / group.len() as f64;
        let offset = rng.random::<f64>() * gap;
        for (i, item) in group.into_iter().enumerate() {
            let jitter = (rng.random::<f64>() - 0.5) * JITTER * gap;
            placed.push((offset + i as f64 * gap + jitter, item));
        }
    }
    placed.sort_by(|a, b| a.0.total_cmp(&b.0));
    placed.into_iter().map(|(_, t)| t).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand::rngs::StdRng;

    /// "artist/album/n"; "-" for an unknown part.
    fn key(song: &&str) -> SpreadKey {
        let mut parts = song.split('/');
        let artist = parts.next().filter(|a| *a != "-").map(str::to_owned);
        let album = parts
            .next()
            .filter(|a| *a != "-")
            .map(|a| a.bytes().map(i64::from).sum());
        SpreadKey { artist, album }
    }

    fn artist(song: &str) -> &str {
        song.split('/').next().unwrap_or("")
    }

    fn same_artist_neighbours(order: &[&str]) -> usize {
        order
            .windows(2)
            .filter(|w| artist(w[0]) == artist(w[1]))
            .count()
    }

    /// Three artists with five songs each, and ten others each by its own.
    fn playlist() -> Vec<String> {
        let mut songs: Vec<String> = ["A", "B", "C"]
            .iter()
            .flat_map(|a| (1..=5).map(move |n| format!("{a}/x/{n}")))
            .collect();
        songs.extend((1..=10).map(|n| format!("solo{n}/-/1")));
        songs
    }

    #[test]
    fn every_song_stays_and_the_order_is_random() {
        let songs = playlist();
        let songs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let mut orders = Vec::new();
        for seed in 0..20 {
            let order = spread_shuffle(songs.clone(), key, None, &mut StdRng::seed_from_u64(seed));
            let mut sorted = order.clone();
            sorted.sort();
            let mut all = songs.clone();
            all.sort();
            assert_eq!(sorted, all);
            orders.push(order);
        }
        orders.sort();
        orders.dedup();
        assert_eq!(orders.len(), 20);
    }

    #[test]
    fn an_artists_songs_come_apart_far_more_often_than_at_random() {
        let songs = playlist();
        let songs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let runs = 500;
        let (mut spread_count, mut plain_count) = (0, 0);
        for seed in 0..runs {
            let mut rng = StdRng::seed_from_u64(seed);
            spread_count +=
                same_artist_neighbours(&spread_shuffle(songs.clone(), key, None, &mut rng));
            let mut plain = songs.clone();
            plain.shuffle(&mut rng);
            plain_count += same_artist_neighbours(&plain);
        }
        // At random about 2.4 a shuffle here; spread, nearly none.
        assert!(
            plain_count > runs as usize,
            "plain {plain_count}, spread {spread_count}"
        );
        assert!(
            spread_count < runs as usize / 20,
            "plain {plain_count}, spread {spread_count}"
        );
    }

    #[test]
    fn an_artists_albums_take_turns() {
        let songs: Vec<String> = (1..=4)
            .map(|n| format!("A/one/{n}"))
            .chain((1..=4).map(|n| format!("A/two/{n}")))
            .collect();
        let songs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let together = |order: &[&str]| {
            order
                .windows(2)
                .filter(|w| key(&w[0]).album == key(&w[1]).album)
                .count()
        };
        let (mut spread_count, mut plain_count) = (0, 0);
        for seed in 0..200 {
            let mut rng = StdRng::seed_from_u64(seed);
            spread_count += together(&spread_shuffle(songs.clone(), key, None, &mut rng));
            let mut plain = songs.clone();
            plain.shuffle(&mut rng);
            plain_count += together(&plain);
        }
        // Two groups starting close together may swap a pair (the jitter).
        assert!(
            spread_count * 5 < plain_count,
            "plain {plain_count}, spread {spread_count}"
        );
    }

    #[test]
    fn the_song_before_doesnt_have_its_artist_next() {
        let songs = playlist();
        let songs: Vec<&str> = songs.iter().map(String::as_str).collect();
        for seed in 0..100 {
            let order = spread_shuffle(
                songs.clone(),
                key,
                Some("A"),
                &mut StdRng::seed_from_u64(seed),
            );
            assert_ne!(artist(order[0]), "A", "{order:?}");
        }
        // Nothing else to lead with: it stays.
        let one = vec!["A/x/1", "A/x/2"];
        assert_eq!(
            spread_shuffle(one, key, Some("A"), &mut StdRng::seed_from_u64(1)).len(),
            2
        );
    }
}
