//! The album-artist model (CONCEPT.md §3.3).
//!
//! - Only album artists get entries. The tag decides: `ALBUMARTISTS`
//!   values, else the `ALBUMARTIST` credit as one entry. Strings are never
//!   split into new artists.
//! - Identity ignores case and lyrembed alias spellings ("TXT" =
//!   "TOMORROW X TOGETHER"). Different MusicBrainz IDs keep homonyms apart.
//!   The display name is the most frequent spelling.
//! - "Various Artists" and compilations get no entry.
//! - Parts of joint credits ("Get Well Soon & Kat Frankie") and of track
//!   artists ("RM (feat. eAeon)") are only *linked* to artists that already
//!   exist: collaborations and "Appears on".

use std::collections::{BTreeMap, HashMap, HashSet};

use super::TrackRecord;
use super::grouping::AlbumInfo;
use super::titles::{self, first_bracketed};

/// Separators inside joint credits (§3.3). Deliberately not a
/// plain "x", because of "TOMORROW X TOGETHER".
const CREDIT_SEPARATORS: &[&str] = &[" & ", ", ", " × ", " / ", " and ", " und "];

/// Markers that start featured artists inside a track artist string.
const FEATURING: &[&str] = &["feat.", "feat ", "ft.", "featuring "];

/// Markers of credits that aren't performers ("RM (prod. HONNE)").
const NON_PERFORMER: &[&str] = &["prod.", "prod ", "produced by "];

/// Artist alias groups, from `lyrembed --list-aliases` (CONCEPT.md §10.1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Aliases {
    /// Lowercase spelling → lowercase canonical spelling.
    canonical: HashMap<String, String>,
    /// Lowercase canonical spelling → every spelling as written.
    groups: HashMap<String, Vec<String>>,
}

impl Aliases {
    /// Parses lines like `  BTS = Bangtan Boys = 방탄소년단`; other lines
    /// (headers, notes) are skipped.
    pub fn parse_lyrembed(output: &str) -> Self {
        let mut aliases = Self::default();
        for line in output.lines() {
            if !line.starts_with(' ') || !line.contains(" = ") {
                continue;
            }
            let names: Vec<String> = line
                .split(" = ")
                .map(|n| n.trim().to_owned())
                .filter(|n| !n.is_empty())
                .collect();
            let Some(first) = names.first().map(|n| n.to_lowercase()) else {
                continue;
            };
            for name in &names {
                aliases
                    .canonical
                    .entry(name.to_lowercase())
                    .or_insert_with(|| first.clone());
            }
            aliases.groups.entry(first).or_insert(names);
        }
        aliases
    }

    /// Runs `<program> --list-aliases` (at most 20 s); `None` if that
    /// fails.
    pub fn list_from_program(program: &std::path::Path) -> Option<String> {
        use std::io::Read;
        let mut child = std::process::Command::new(program)
            .arg("--list-aliases")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|err| tracing::debug!("lyrembed is not available: {err}"))
            .ok()?;
        let mut stdout = child.stdout.take()?;
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stdout.read_to_string(&mut text);
            text
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                _ => {
                    tracing::info!("lyrembed --list-aliases didn't answer; stopped it");
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        };
        let text = reader.join().unwrap_or_default();
        if status.success() {
            Some(text)
        } else {
            tracing::info!("lyrembed --list-aliases failed: {status}");
            None
        }
    }

    /// lyrembed's aliases (`text`, as `--list-aliases` prints them),
    /// remembered in `cache`; when lyrembed can't be asked (`None`: not
    /// found, failing), the last list it gave. Artists are identified by
    /// their aliases, so a list that comes and goes would split them and
    /// lose what was looked up about them.
    pub fn from_text_cached(text: Option<String>, cache: &std::path::Path) -> Self {
        if let Some(text) = text {
            if let Err(err) = std::fs::write(cache, &text) {
                tracing::info!("Cannot remember lyrembed's aliases: {err}");
            }
            return Self::parse_lyrembed(&text);
        }
        match std::fs::read_to_string(cache) {
            Ok(text) => {
                tracing::info!("Using the aliases lyrembed gave last time");
                Self::parse_lyrembed(&text)
            }
            Err(_) => Self::default(),
        }
    }

    /// Alias groups (lyrembed's `ArtistAliases` over D-Bus) as
    /// `--list-aliases` prints them, for `parse_lyrembed` and the cache.
    pub fn groups_to_text(groups: &[Vec<String>]) -> String {
        groups
            .iter()
            .filter(|group| group.len() > 1)
            .map(|group| format!("  {}\n", group.join(" = ")))
            .collect()
    }

    /// Changes when the aliases do (artists are identified by them).
    pub fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut pairs: Vec<(&String, &String)> = self.canonical.iter().collect();
        pairs.sort();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        pairs.hash(&mut hasher);
        hasher.finish()
    }

    /// The identity of a name: lowercase, with aliases resolved.
    pub fn identity(&self, name: &str) -> String {
        let lower = name.trim().to_lowercase();
        self.canonical.get(&lower).cloned().unwrap_or(lower)
    }

    /// Every known spelling of a name (at least the name itself), for
    /// search: "Hoshino Gen" finds 星野源.
    pub fn spellings(&self, name: &str) -> Vec<String> {
        match self.groups.get(&self.identity(name)) {
            Some(group) => group.clone(),
            None => vec![name.to_owned()],
        }
    }

    /// A Latin-script spelling for a native-script name, shown as the
    /// artist page's subtitle.
    pub fn latin_name(&self, name: &str) -> Option<String> {
        if name.chars().all(|c| c.is_ascii() || !c.is_alphabetic()) {
            return None;
        }
        self.groups
            .get(&self.identity(name))?
            .iter()
            .find(|spelling| spelling.chars().all(|c| c.is_ascii() || !c.is_alphabetic()))
            .cloned()
    }
}

/// How an album belongs to an artist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AlbumRole {
    /// The artist is (one of) the album artist(s).
    Credit,
    /// The artist is part of a joint credit ("Get Well Soon & Kat Frankie").
    Collaboration,
}

impl AlbumRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Credit => "credit",
            Self::Collaboration => "collaboration",
        }
    }

    pub fn from_str_lossy(value: &str) -> Self {
        match value {
            "collaboration" => Self::Collaboration,
            _ => Self::Credit,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArtistInfo {
    /// Stable identity: `name:<identity>`, plus `#<mbid>` for homonyms.
    pub key: String,
    pub name: String,
    pub sort_name: String,
    pub mbid: Option<String>,
    /// Album keys with role and position in the credit.
    pub albums: Vec<(String, AlbumRole, usize)>,
    /// Tracks on other artists' albums ("Appears on").
    pub appears_on: Vec<i64>,
}

/// One album-artist entry of one album.
struct Occurrence<'a> {
    album: &'a AlbumInfo,
    position: usize,
    name: &'a str,
    mbid: Option<&'a str>,
}

pub fn build_artists(
    albums: &[AlbumInfo],
    tracks: &[TrackRecord],
    aliases: &Aliases,
) -> Vec<ArtistInfo> {
    // 1. Album-artist occurrences, grouped by identity (and MBID).
    let mut by_identity: BTreeMap<String, Vec<Occurrence>> = BTreeMap::new();
    for album in albums.iter().filter(|a| !a.compilation) {
        let mbids_match = album.album_artist_mbids.len() == album.album_artists.len();
        for (position, name) in album.album_artists.iter().enumerate() {
            if name.trim().is_empty() || is_various_artists(name) {
                continue;
            }
            let mbid = mbids_match.then(|| album.album_artist_mbids[position].as_str());
            if mbid == Some(super::grouping::VARIOUS_ARTISTS_MBID) {
                continue;
            }
            by_identity
                .entry(aliases.identity(name))
                .or_default()
                .push(Occurrence {
                    album,
                    position,
                    name,
                    mbid,
                });
        }
    }

    let mut artists: Vec<ArtistInfo> = Vec::new();
    for (identity, occurrences) in by_identity {
        artists.extend(split_homonyms(&identity, occurrences));
    }

    // 2. Links to existing artists only.
    let index: HashMap<String, usize> = {
        let mut index = HashMap::new();
        for (i, artist) in artists.iter().enumerate() {
            // With homonyms, a plain name links to the first of them.
            index.entry(aliases.identity(&artist.name)).or_insert(i);
        }
        index
    };
    let lookup = |name: &str| index.get(&aliases.identity(name)).copied();

    for album in albums.iter().filter(|a| !a.compilation) {
        let credited: HashSet<usize> = album
            .album_artists
            .iter()
            .filter_map(|name| lookup(name))
            .collect();
        if album.album_artists.len() == 1 {
            for part in split_credit(&album.album_artists[0]) {
                if let Some(i) = lookup(&part)
                    && !credited.contains(&i)
                    && !artists[i].albums.iter().any(|(k, _, _)| *k == album.key)
                {
                    artists[i]
                        .albums
                        .push((album.key.clone(), AlbumRole::Collaboration, 0));
                }
            }
        }
    }

    let album_of: HashMap<i64, &AlbumInfo> = albums
        .iter()
        .flat_map(|a| a.track_ids.iter().map(move |id| (*id, a)))
        .collect();
    for track in tracks {
        let (Some(artist), Some(album)) = (&track.tags.artist, album_of.get(&track.id)) else {
            continue;
        };
        let on_own_album: HashSet<usize> = album
            .album_artists
            .iter()
            .flat_map(|name| {
                // Members of a joint credit are "on their own album" too.
                std::iter::once(name.clone()).chain(split_credit(name))
            })
            .filter_map(|name| lookup(&name))
            .collect();
        let mut names = track.tags.artists.clone();
        if names.is_empty() {
            // The whole credit too: a band called "Mumford & Sons" is one
            // artist, not "Mumford" and "Sons".
            names = track_artist_names(artist);
            if !names.contains(artist) {
                names.push(artist.clone());
            }
        }
        for name in names {
            if let Some(i) = lookup(&name)
                && !on_own_album.contains(&i)
                && !artists[i].appears_on.contains(&track.id)
            {
                artists[i].appears_on.push(track.id);
            }
        }
    }
    artists
}

/// Occurrences of one identity become one artist, unless they carry
/// different MusicBrainz IDs. Occurrences without an MBID go to the most
/// frequent one.
fn split_homonyms(identity: &str, occurrences: Vec<Occurrence>) -> Vec<ArtistInfo> {
    let mut mbid_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for o in &occurrences {
        if let Some(mbid) = o.mbid {
            *mbid_counts.entry(mbid).or_default() += 1;
        }
    }
    let main_mbid = mbid_counts
        .iter()
        .max_by_key(|(_, count)| **count)
        .map(|(mbid, _)| *mbid);

    let mut groups: BTreeMap<Option<&str>, Vec<&Occurrence>> = BTreeMap::new();
    for o in &occurrences {
        groups.entry(o.mbid.or(main_mbid)).or_default().push(o);
    }
    let homonyms = groups.len() > 1;
    groups
        .into_iter()
        .map(|(mbid, occurrences)| {
            let name = most_common(occurrences.iter().map(|o| o.name)).to_owned();
            let key = match (homonyms, mbid) {
                (true, Some(mbid)) if Some(mbid) != main_mbid => format!("name:{identity}#{mbid}"),
                _ => format!("name:{identity}"),
            };
            // Once per album, at the first place in the credit: an album
            // can list one artist twice under two aliases ("TXT",
            // "TOMORROW X TOGETHER"), but album_artist stores one link.
            let mut seen = HashSet::new();
            let albums: Vec<(String, AlbumRole, usize)> = occurrences
                .iter()
                .filter(|o| seen.insert(o.album.key.as_str()))
                .map(|o| (o.album.key.clone(), AlbumRole::Credit, o.position))
                .collect();
            ArtistInfo {
                key,
                sort_name: titles::sort_key(&name),
                name,
                mbid: mbid.map(str::to_owned),
                albums,
                appears_on: Vec::new(),
            }
        })
        .collect()
}

fn most_common<'a>(names: impl Iterator<Item = &'a str>) -> &'a str {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for name in names {
        match counts.iter_mut().find(|(n, _)| *n == name) {
            Some((_, count)) => *count += 1,
            None => counts.push((name, 1)),
        }
    }
    let max = counts.iter().map(|(_, c)| *c).max().unwrap_or(0);
    counts
        .into_iter()
        .find(|(_, c)| *c == max)
        .map_or("", |(n, _)| n)
}

pub fn is_various_artists(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("various artists")
}

/// The parts of a joint credit; empty if it isn't one.
pub fn split_credit(credit: &str) -> Vec<String> {
    let mut parts = vec![credit.to_owned()];
    for separator in CREDIT_SEPARATORS {
        parts = parts
            .iter()
            .flat_map(|part| split_ignore_case(part, separator))
            .collect();
    }
    let parts: Vec<String> = parts
        .into_iter()
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() > 1 { parts } else { Vec::new() }
}

/// Performer names in a track artist string, e.g.
/// "RM (feat. eAeon)" → [RM, eAeon], "RM  (prod. HONNE)" → [RM],
/// "Bang Chan, Changbin, HAN" → [Bang Chan, Changbin, HAN].
pub fn track_artist_names(artist: &str) -> Vec<String> {
    track_artist_names_keeping(artist, |_| false)
}

/// Like [`track_artist_names`], but a credit or part of one that `known`
/// accepts stays whole: a band called "Mumford & Sons" is one artist, not
/// "Mumford" and "Sons".
pub fn track_artist_names_keeping(artist: &str, known: impl Fn(&str) -> bool) -> Vec<String> {
    if known(artist.trim()) {
        return vec![artist.trim().to_owned()];
    }
    let mut segments = Vec::new();
    let mut rest = artist.to_owned();
    // Bracketed credits first: "(feat. X)", "[prod. Y]".
    while let Some((range, inside)) = first_bracketed(&rest, &['(', '[']) {
        segments.push(inside.to_owned());
        rest.replace_range(range, " ");
    }
    segments.insert(0, rest);

    let mut names = Vec::new();
    for segment in segments {
        let lower = segment.to_lowercase();
        if NON_PERFORMER
            .iter()
            .any(|m| lower.trim_start().starts_with(m))
        {
            continue;
        }
        // "A feat. B" outside brackets.
        let mut pieces = vec![segment.clone()];
        for marker in FEATURING {
            pieces = pieces
                .iter()
                .flat_map(|piece| split_ignore_case(piece, marker))
                .collect();
        }
        for piece in pieces {
            let piece = piece.trim();
            if !piece.is_empty() && known(piece) {
                names.push(piece.to_owned());
                continue;
            }
            let parts = split_credit(piece);
            if parts.is_empty() {
                if !piece.is_empty() {
                    names.push(piece.to_owned());
                }
            } else {
                names.extend(parts);
            }
        }
    }
    names
}

/// The artists of a file that lists them one by one. A value may still name
/// guests ("RM feat. eAeon"); commas and "&" belong to the name.
pub fn listed_artist_names(values: &[String]) -> Vec<String> {
    let plain = |name: &str| {
        let name = name.to_lowercase();
        !FEATURING.iter().any(|marker| name.contains(marker))
    };
    let mut names: Vec<String> = Vec::new();
    for name in values
        .iter()
        .flat_map(|value| track_artist_names_keeping(value, plain))
    {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The artists of a Spotify song whose names were joined with ", ": parts
/// that make a `known` name together ("Tyler, The Creator") are one, the
/// longest first. For songs kept before the list was; Spotify has each name
/// by itself, so nothing else separates them.
pub fn spotify_artist_names(credit: &str, known: impl Fn(&str) -> bool) -> Vec<String> {
    let parts: Vec<&str> = credit.split(", ").collect();
    let mut names = Vec::new();
    let mut start = 0;
    while start < parts.len() {
        let end = (start + 2..=parts.len())
            .rev()
            .find(|end| known(&parts[start..*end].join(", ")))
            .unwrap_or(start + 1);
        let name = parts[start..end].join(", ");
        if !name.trim().is_empty() {
            names.push(name.trim().to_owned());
        }
        start = end;
    }
    names
}

fn split_ignore_case(text: &str, separator: &str) -> Vec<String> {
    // Lowercasing can change a character's byte length ("İ" grows, the
    // Kelvin sign "K" shrinks), and then offsets in `lower` don't fit
    // `text`. The totals can still match, so check every character.
    let same_offsets = text
        .chars()
        .all(|c| c.to_lowercase().map(char::len_utf8).sum::<usize>() == c.len_utf8());
    if !same_offsets {
        return text.split(separator).map(str::to_owned).collect();
    }
    let lower = text.to_lowercase();
    let mut parts = Vec::new();
    let mut start = 0;
    let sep = separator.to_lowercase();
    while let Some(found) = lower[start..].find(&sep) {
        parts.push(text[start..start + found].to_owned());
        start += found + sep.len();
    }
    parts.push(text[start..].to_owned());
    parts
}

#[cfg(test)]
mod tests {

    #[test]
    fn alias_groups_from_dbus() {
        let groups = vec![
            vec![
                "BTS".to_owned(),
                "Bangtan Boys".to_owned(),
                "방탄소년단".to_owned(),
            ],
            vec!["Alone".to_owned()],
        ];
        let aliases = Aliases::parse_lyrembed(&Aliases::groups_to_text(&groups));
        assert_eq!(aliases.identity("방탄소년단"), aliases.identity("bts"));
        assert_eq!(aliases.canonical.len(), 3);
    }

    use super::*;
    use crate::library::grouping::group_albums;
    use crate::library::tags::TrackTags;
    use std::path::PathBuf;

    fn track(id: i64, folder: &str, album: &str, album_artist: &str, artist: &str) -> TrackRecord {
        TrackRecord {
            id,
            path: PathBuf::from(format!("{folder}/{id:02}.flac")),
            tags: TrackTags {
                title: Some(format!("Song {id}")),
                album: Some(album.into()),
                album_artist: Some(album_artist.into()),
                artist: Some(artist.into()),
                number: Some(id as u32),
                duration_ms: 200_000,
                ..TrackTags::default()
            },
            cover_key: None,
            added: 0,
        }
    }

    fn aliases() -> Aliases {
        Aliases::parse_lyrembed(
            "Built-in: 2 groups\n\n  TOMORROW X TOGETHER = TXT = 투모로우바이투게더\n  BTS = Bangtan Boys\n",
        )
    }

    fn by_name<'a>(artists: &'a [ArtistInfo], name: &str) -> &'a ArtistInfo {
        artists.iter().find(|a| a.name == name).unwrap()
    }

    #[test]
    fn spotify_credits_keep_known_names_whole() {
        let known = |name: &str| {
            ["tyler, the creator", "earth, wind & fire"].contains(&name.to_lowercase().as_str())
        };
        let names = |credit: &str| spotify_artist_names(credit, known);
        assert_eq!(names("Tyler, The Creator"), ["Tyler, The Creator"]);
        assert_eq!(
            names("Kali Uchis, Tyler, The Creator, Earth, Wind & Fire"),
            ["Kali Uchis", "Tyler, The Creator", "Earth, Wind & Fire"]
        );
        // Never at an "&": Spotify gives each artist by itself.
        assert_eq!(names("Mumford & Sons, RM"), ["Mumford & Sons", "RM"]);
        assert!(names("").is_empty());
    }

    /// Several ARTIST values are names already: none is split again.
    #[test]
    fn artists_listed_in_the_tags_arent_split() {
        let mut guest = track(
            2,
            "/m/b",
            "B",
            "Kali Uchis",
            "Kali Uchis, Tyler, The Creator",
        );
        guest.tags.artists = vec!["Kali Uchis".into(), "Tyler, The Creator".into()];
        let tracks = [
            track(1, "/m/a", "A", "Tyler, The Creator", "Tyler, The Creator"),
            guest,
            track(3, "/m/c", "C", "Tyler", "Tyler"),
        ];
        let artists = build_artists(&group_albums(&tracks), &tracks, &Aliases::default());
        assert_eq!(by_name(&artists, "Tyler, The Creator").appears_on, [2]);
        assert!(by_name(&artists, "Tyler").appears_on.is_empty());
    }

    #[test]
    fn parses_lyrembed_aliases() {
        let aliases = aliases();
        assert_eq!(aliases.identity("TXT"), "tomorrow x together");
        assert_eq!(
            aliases.identity("투모로우바이투게더"),
            "tomorrow x together"
        );
        assert_eq!(aliases.identity("Adele"), "adele");
        assert_eq!(aliases.canonical.len(), 5);
        assert_eq!(
            aliases.spellings("txt"),
            ["TOMORROW X TOGETHER", "TXT", "투모로우바이투게더"]
        );
        assert_eq!(aliases.spellings("Adele"), ["Adele"]);
        assert_eq!(
            aliases.latin_name("투모로우바이투게더").as_deref(),
            Some("TOMORROW X TOGETHER")
        );
        assert_eq!(aliases.latin_name("BTS"), None);
    }

    #[test]
    fn identity_ignores_case_and_aliases() {
        let tracks = vec![
            track(
                1,
                "/m/TXT/A",
                "A",
                "TOMORROW X TOGETHER",
                "TOMORROW X TOGETHER",
            ),
            track(
                2,
                "/m/TXT/B",
                "B",
                "TOMORROW X TOGETHER",
                "TOMORROW X TOGETHER",
            ),
            track(3, "/m/TXT/C", "C", "TXT", "TXT"),
            track(4, "/m/Y/D", "D", "YEONJUN", "YEONJUN"),
        ];
        let albums = group_albums(&tracks);
        let artists = build_artists(&albums, &tracks, &aliases());
        assert_eq!(artists.len(), 2);
        let txt = by_name(&artists, "TOMORROW X TOGETHER");
        assert_eq!(txt.albums.len(), 3);
        assert_eq!(txt.key, "name:tomorrow x together");
    }

    #[test]
    fn lowercasing_that_moves_offsets_doesnt_split_inside_a_character() {
        // "İ" lowercases to 3 bytes, the Kelvin sign to 1: the same total.
        let text = "\u{130}\u{130} & \u{212a}";
        assert_eq!(text.len(), text.to_lowercase().len());
        assert_eq!(split_credit(text), ["\u{130}\u{130}", "\u{212a}"]);
    }

    #[test]
    fn an_artist_credited_twice_on_an_album_is_linked_once() {
        let mut tracks = vec![track(1, "/m/TXT/A", "A", "TXT", "TXT")];
        tracks[0].tags.album_artists = vec!["TXT".into(), "TOMORROW X TOGETHER".into()];
        let albums = group_albums(&tracks);
        let artists = build_artists(&albums, &tracks, &aliases());
        assert_eq!(artists.len(), 1);
        assert_eq!(artists[0].albums.len(), 1);
        assert_eq!(artists[0].albums[0].2, 0);
    }

    #[test]
    fn joint_credit_is_one_artist_with_collaboration_links() {
        let tracks = vec![
            track(
                1,
                "/m/GWS/S",
                "Schulz & Böhmermann",
                "Get Well Soon & Kat Frankie",
                "Get Well Soon",
            ),
            track(2, "/m/KF/B", "Bad Behaviour", "Kat Frankie", "Kat Frankie"),
            track(
                3,
                "/m/SG/X",
                "Bookends",
                "Simon & Garfunkel",
                "Simon & Garfunkel",
            ),
        ];
        let albums = group_albums(&tracks);
        let artists = build_artists(&albums, &tracks, &Aliases::default());
        let names: HashSet<&str> = artists.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(
            names,
            HashSet::from([
                "Get Well Soon & Kat Frankie",
                "Kat Frankie",
                "Simon & Garfunkel"
            ])
        );
        let kat = by_name(&artists, "Kat Frankie");
        assert_eq!(kat.albums.len(), 2);
        assert!(
            kat.albums
                .iter()
                .any(|(_, role, _)| *role == AlbumRole::Collaboration)
        );
        // Kat's track on her own collaboration isn't "Appears on".
        assert!(kat.appears_on.is_empty());
    }

    #[test]
    fn appears_on_links_track_artists_to_existing_artists_only() {
        let tracks = vec![
            track(
                1,
                "/m/TXT/A",
                "A",
                "TOMORROW X TOGETHER",
                "TOMORROW X TOGETHER",
            ),
            track(2, "/m/TXT/A", "A", "TOMORROW X TOGETHER", "YEONJUN"),
            track(3, "/m/Y/N", "NO LABELS", "YEONJUN", "YEONJUN"),
            track(4, "/m/RM/M", "mono.", "RM", "RM (feat. eAeon)"),
            track(5, "/m/RM/M", "mono.", "RM", "RM  (prod. HONNE)"),
        ];
        let albums = group_albums(&tracks);
        let artists = build_artists(&albums, &tracks, &Aliases::default());
        assert_eq!(artists.len(), 3, "eAeon and HONNE get no entry");
        assert_eq!(by_name(&artists, "YEONJUN").appears_on, vec![2]);
        assert!(by_name(&artists, "RM").appears_on.is_empty());
    }

    #[test]
    fn various_artists_and_compilations_get_no_entry() {
        let mut tracks = vec![
            track(1, "/m/VA/A", "Hits", "Various Artists", "Adele"),
            track(2, "/m/A/25", "25", "Adele", "Adele"),
        ];
        tracks[0].tags.compilation = true;
        let albums = group_albums(&tracks);
        let artists = build_artists(&albums, &tracks, &Aliases::default());
        assert_eq!(artists.len(), 1);
        assert_eq!(artists[0].appears_on, vec![1]);
    }

    #[test]
    fn homonyms_with_different_mbids_stay_apart() {
        let mut tracks = vec![
            track(1, "/m/N/A", "A", "Nirvana", "Nirvana"),
            track(2, "/m/N/B", "B", "Nirvana", "Nirvana"),
            track(3, "/m/N/C", "C", "Nirvana", "Nirvana"),
        ];
        tracks[0].tags.mb_album_artist_ids = vec!["us-band".into()];
        tracks[1].tags.mb_album_artist_ids = vec!["uk-band".into()];
        tracks[2].tags.mb_album_artist_ids = vec!["us-band".into()];
        let albums = group_albums(&tracks);
        let artists = build_artists(&albums, &tracks, &Aliases::default());
        assert_eq!(artists.len(), 2);
        let keys: HashSet<&str> = artists.iter().map(|a| a.key.as_str()).collect();
        assert!(keys.contains("name:nirvana"));
        assert!(keys.contains("name:nirvana#uk-band"));
    }

    #[test]
    fn track_artist_strings_from_the_library() {
        assert_eq!(track_artist_names("RM (feat. eAeon)"), ["RM", "eAeon"]);
        assert_eq!(track_artist_names("RM  (prod. HONNE)"), ["RM"]);
        assert_eq!(
            track_artist_names("Alligatoah, Battleboi Basti"),
            ["Alligatoah", "Battleboi Basti"]
        );
        assert_eq!(
            track_artist_names("Bang Chan, Changbin, HAN"),
            ["Bang Chan", "Changbin", "HAN"]
        );
        assert_eq!(track_artist_names("A feat. B & C"), ["A", "B", "C"]);
        assert_eq!(
            track_artist_names("K/DA (feat. A, (G)I-DLE & B)"),
            ["K/DA", "A", "(G)I-DLE", "B"]
        );
        assert_eq!(
            track_artist_names("TOMORROW X TOGETHER"),
            ["TOMORROW X TOGETHER"]
        );
    }

    #[test]
    fn credit_splitting() {
        assert_eq!(
            split_credit("Get Well Soon & Kat Frankie"),
            ["Get Well Soon", "Kat Frankie"]
        );
        assert_eq!(split_credit("TOMORROW X TOGETHER"), Vec::<String>::new());
        assert_eq!(split_credit("Simon und Garfunkel"), ["Simon", "Garfunkel"]);
    }
}
