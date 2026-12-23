//! Matching streaming tracks to library songs (CONCEPT.md §9.5): ISRC
//! first, then title + artist + duration, where version notes ("Inst.",
//! "Live", "Remix", "Sped Up", "Japanese ver.") must agree.
//!
//! The same comparison runs the other way when a library song is added to
//! a Spotify playlist (§9.6).

use std::collections::{BTreeSet, HashMap};

use crate::library::artists::{Aliases, track_artist_names};

/// A track from Spotify (or another source), as far as matching cares.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteTrack {
    pub title: String,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub duration_ms: u64,
    pub isrc: Option<String>,
}

/// A library song, as far as matching cares.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalTrack {
    pub track_id: i64,
    pub title: String,
    /// Track artist ("RM (feat. eAeon)").
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub duration_ms: u64,
    /// All of the song's ISRCs (a recording often has several); the first
    /// is the one Spotify is asked for.
    pub isrcs: Vec<String>,
    /// "FLAC", "MPEG-4", …; decides between several copies.
    pub format: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    /// Shown as a suggestion; the user confirms.
    Likely,
    /// Used without asking.
    Sure,
}

/// Allowed duration difference for a sure match.
const SURE_DURATION_MS: u64 = 3000;
/// Up to this, title and artist agreeing make a suggestion.
const LIKELY_DURATION_MS: u64 = 10_000;

/// How sure we are that both are the same recording; `None` if they
/// aren't.
pub fn compare(local: &LocalTrack, remote: &RemoteTrack, aliases: &Aliases) -> Option<Confidence> {
    if let Some(b) = &remote.isrc
        && local.isrcs.iter().any(|a| a.eq_ignore_ascii_case(b))
    {
        return Some(Confidence::Sure);
    }
    let local_title = Title::parse(&local.title);
    let remote_title = Title::parse(&remote.title);
    if !local_title.agrees(&remote_title) {
        return None;
    }
    // "(Inst.)" never matches the plain version, and so on.
    if local_title.notes != remote_title.notes {
        return None;
    }
    let difference = local.duration_ms.abs_diff(remote.duration_ms);
    let artist = artists_agree(local, remote, aliases);
    match (artist, difference) {
        (true, d) if d <= SURE_DURATION_MS => Some(Confidence::Sure),
        (true, d) if d <= LIKELY_DURATION_MS => Some(Confidence::Likely),
        // A romanized name the aliases don't know, say.
        (false, d) if d <= SURE_DURATION_MS => Some(Confidence::Likely),
        _ => None,
    }
}

/// What's compared to tell whether two albums are the same release.
#[derive(Debug, Clone, Copy)]
pub struct AlbumFacts<'a> {
    pub title: &'a str,
    pub artists: &'a [String],
    pub year: Option<i32>,
    pub tracks: u32,
    /// The barcode (UPC/EAN).
    pub barcode: Option<&'a str>,
}

/// What says that two albums are the same release, the surest last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SameAlbum {
    /// An artist, the year, the number of songs and a word of the title in
    /// common, one title being in another script ("樂-STAR" is "ROCK-STAR"
    /// on Spotify).
    Word,
    /// An artist in common, and the titles agree (a name in brackets
    /// counts, edition notes don't matter).
    Title,
    Barcode,
}

/// Whether these are the same release (§9.8: Spotify albums that are in the
/// library).
pub fn same_album(local: &AlbumFacts, remote: &AlbumFacts, aliases: &Aliases) -> Option<SameAlbum> {
    // A placeholder ("0000000000000", blank) is no barcode.
    if let (Some(a), Some(b)) = (local.barcode, remote.barcode)
        && !barcode_key(a).is_empty()
        && barcode_key(a) == barcode_key(b)
    {
        return Some(SameAlbum::Barcode);
    }
    if artist_keys(local.artists, aliases).is_disjoint(&artist_keys(remote.artists, aliases)) {
        return None;
    }
    // The same title is the same release only with the same version
    // ("X (Remixes)" isn't "X") and about as many songs (the single "Lover"
    // isn't the album "Lover"; deluxe editions add a few).
    let (local_title, remote_title) = (Title::parse(local.title), Title::parse(remote.title));
    let similar_size = local.tracks == 0
        || remote.tracks == 0
        || local.tracks.abs_diff(remote.tracks) <= 3.max(local.tracks.max(remote.tracks) / 5);
    if local_title.agrees(&remote_title) && local_title.notes == remote_title.notes && similar_size
    {
        return Some(SameAlbum::Title);
    }
    let words = |title: &str| -> BTreeSet<String> {
        title
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect()
    };
    // Within one script, a common word says nothing: "Love Me", "Love You".
    let same = (is_in_another_script(local.title) || is_in_another_script(remote.title))
        && local.year.is_some()
        && local_title.notes == remote_title.notes
        && local.year == remote.year
        && local.tracks > 0
        && local.tracks == remote.tracks
        && !words(local.title).is_disjoint(&words(remote.title));
    same.then_some(SameAlbum::Word)
}

/// Whether a title has letters that aren't Latin ones.
fn is_in_another_script(title: &str) -> bool {
    title
        .chars()
        .any(|c| c.is_alphabetic() && !matches!(c, '\0'..='\u{24f}' | '\u{1e00}'..='\u{1eff}'))
}

/// The keys albums by these artists are compared and indexed by: each
/// name and the names in a joint credit, aliases resolved.
pub fn artist_keys(names: &[String], aliases: &Aliases) -> BTreeSet<String> {
    names
        .iter()
        .flat_map(|a| {
            let mut names = track_artist_names(a);
            names.push(a.clone());
            names
        })
        .map(|name| artist_key(&name, aliases))
        .filter(|k| !k.is_empty())
        .collect()
}

/// A barcode as compared (leading zeros don't count: UPC vs EAN-13).
pub fn barcode_key(code: &str) -> String {
    code.trim().trim_start_matches('0').to_owned()
}

fn artists_agree(local: &LocalTrack, remote: &RemoteTrack, aliases: &Aliases) -> bool {
    // As for albums: names that are only punctuation ("!!!") give no key,
    // so two of them don't count as the same artist.
    let local: Vec<String> = [&local.artist, &local.album_artist]
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    !artist_keys(&local, aliases).is_disjoint(&artist_keys(&remote.artists, aliases))
}

/// Alias identity, without spaces and punctuation ("TOMORROW X TOGETHER"
/// = "TXT" through aliases; "Day6" = "DAY6"; "Ne-Yo" = "NeYo").
fn artist_key(name: &str, aliases: &Aliases) -> String {
    let identity = aliases.identity(name);
    identity.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// A title split into what's compared: the base and the version notes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Title {
    /// Lowercase, without brackets, credits and punctuation.
    pub base: String,
    pub notes: BTreeSet<String>,
    /// Other names in brackets: "락 (樂) (LALALALA)" is also "lalalala"
    /// (Spotify often uses only the English one).
    pub alternates: Vec<String>,
}

impl Title {
    pub fn parse(title: &str) -> Self {
        let mut rest = title.to_lowercase();
        let mut extras = Vec::new();
        // Bracketed parts: "(feat. X)", "[Inst.]", "(Butterfly)".
        while let Some(open) = rest.find(['(', '[', '{', '（', '【']) {
            let close = rest[open..]
                .find([')', ']', '}', '）', '】'])
                .map(|c| open + c);
            let Some(close) = close else { break };
            let close_len = rest[close..].chars().next().map_or(1, char::len_utf8);
            extras.push(
                rest[open..close]
                    .trim_start_matches(['(', '[', '{', '（', '【'])
                    .to_owned(),
            );
            rest.replace_range(open..close + close_len, " ");
        }
        // Spotify style suffixes: "Song - Live at Wembley", "Song - 2011 Remaster".
        while let Some(dash) = rest.rfind(" - ") {
            extras.push(rest[dash + 3..].to_owned());
            rest.truncate(dash);
        }
        // "Song feat. X" outside brackets.
        for marker in [" feat. ", " feat ", " ft. ", " featuring "] {
            if let Some(at) = rest.find(marker) {
                rest.truncate(at);
            }
        }
        let notes = extras.iter().filter_map(|e| version_note(e)).collect();
        let alternates = extras.iter().filter_map(|e| alternate_title(e)).collect();
        let base = rest
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>();
        Self {
            base,
            notes,
            alternates,
        }
    }

    /// The same song name: the same base, or one's base is the other's
    /// name in brackets.
    pub fn agrees(&self, other: &Title) -> bool {
        if self.base.is_empty() || other.base.is_empty() {
            return false;
        }
        self.base == other.base
            || self.alternates.contains(&other.base)
            || other.alternates.contains(&self.base)
    }

    /// The names it can be found by: the base and the alternates.
    fn keys(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.base)
            .chain(&self.alternates)
            .filter(|k| !k.is_empty())
    }
}

/// A bracket that names the song another way ("(LALALALA)", "(Butterfly)"),
/// not a version, credit or edition note.
fn alternate_title(extra: &str) -> Option<String> {
    if version_note(extra).is_some() {
        return None;
    }
    let words: Vec<&str> = extra
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .collect();
    let not_names = [
        "feat",
        "ft",
        "featuring",
        "with",
        "prod",
        "from",
        "remastered",
        "remaster",
        "ver",
        "version",
        "edit",
        "explicit",
        "clean",
        "bonus",
        "mono",
        "stereo",
        "deluxe",
        "original",
        "single",
        "radio",
        "intro",
        "outro",
        "interlude",
    ];
    if words.iter().any(|w| not_names.contains(w)) {
        return None;
    }
    let name: String = extra.chars().filter(|c| c.is_alphanumeric()).collect();
    // One character ("樂") says too little to find a song by.
    (name.chars().count() >= 2).then_some(name)
}

/// A title for a search query: without brackets, " - …" suffixes,
/// featured artists and quotes ("Wildflower (with youjeen)" → "Wildflower").
pub fn search_title(title: &str) -> String {
    let mut rest = title.to_owned();
    while let Some(open) = rest.find(['(', '[']) {
        let Some(close) = rest[open..].find([')', ']']).map(|c| open + c) else {
            break;
        };
        rest.replace_range(open..=close, " ");
    }
    if let Some(dash) = rest.find(" - ") {
        rest.truncate(dash);
    }
    let lower = rest.to_lowercase();
    if lower.len() == rest.len() {
        for marker in [" feat. ", " feat ", " ft. ", " featuring "] {
            if let Some(at) = lower.find(marker) {
                rest.truncate(at);
                break;
            }
        }
    }
    let cleaned: String = rest.chars().filter(|c| *c != '"').collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        title.replace('"', "")
    } else {
        cleaned
    }
}

/// What a bracket or suffix says about the version; `None` for things
/// that don't change the recording (credits, remasters, subtitles).
fn version_note(extra: &str) -> Option<String> {
    // "Taylor’s Version" is "Taylor's Version".
    let text = extra.replace(['’', '‘'], "'");
    let text = text.trim().trim_end_matches('.');
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .collect();
    let has = |word: &str| words.contains(&word);
    if words.is_empty()
        || [
            "feat",
            "ft",
            "featuring",
            "with",
            "prod",
            "from",
            "remastered",
            "remaster",
        ]
        .iter()
        .any(|w| words.first() == Some(w))
    {
        return None;
    }
    if has("inst")
        || has("instrumental")
        || has("karaoke")
        // "(MR)" alone: "Mr. Fingers Remix" is a remix.
        || words == ["mr"]
        || has("off") && has("vocal")
    {
        return Some("inst".into());
    }
    if text.contains("sped up") || text.contains("speed up") || has("nightcore") {
        return Some("sped up".into());
    }
    if has("slowed") {
        return Some("slowed".into());
    }
    if has("acoustic") || has("unplugged") {
        return Some("acoustic".into());
    }
    if has("acapella") || text.contains("a cappella") || has("acappella") {
        return Some("acapella".into());
    }
    if has("live") {
        return Some("live".into());
    }
    if has("demo") {
        return Some("demo".into());
    }
    // Remixes differ from each other: keep who remixed.
    if has("remix") || has("remixes") || has("mix") && !has("original") || has("rmx") {
        let who: String = text.chars().filter(|c| c.is_alphanumeric()).collect();
        return Some(format!("remix {who}"));
    }
    // "Japanese ver.", "English Version", "Taylor's Version"; plain
    // edition words are the same recording.
    if has("ver") || has("version") {
        let neutral = [
            "original", "album", "single", "radio", "explicit", "clean", "main",
        ];
        if words.iter().any(|w| neutral.contains(w)) {
            return None;
        }
        let what: Vec<&str> = words
            .iter()
            .copied()
            .filter(|w| *w != "ver" && *w != "version")
            .collect();
        return Some(format!("ver {}", what.join(" ")));
    }
    None
}

/// The library, indexed for matching many entries at once.
/// It keeps its own copy of the aliases, so it can be kept and shared
/// (the app builds it once per library load).
pub struct MatchIndex {
    by_isrc: HashMap<String, Vec<usize>>,
    by_title: HashMap<String, Vec<usize>>,
    tracks: Vec<LocalTrack>,
    aliases: Aliases,
}

impl std::fmt::Debug for MatchIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MatchIndex({} songs)", self.tracks.len())
    }
}

impl MatchIndex {
    pub fn new(tracks: Vec<LocalTrack>, aliases: &Aliases) -> Self {
        let mut by_isrc: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_title: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, track) in tracks.iter().enumerate() {
            for isrc in &track.isrcs {
                by_isrc.entry(isrc.to_uppercase()).or_default().push(i);
            }
            let title = Title::parse(&track.title);
            for key in title.keys() {
                by_title.entry(key.clone()).or_default().push(i);
            }
        }
        Self {
            by_isrc,
            by_title,
            tracks,
            aliases: aliases.clone(),
        }
    }

    /// The best library copy of `remote` and how sure the match is.
    pub fn find(&self, remote: &RemoteTrack) -> Option<(i64, Confidence)> {
        let mut candidates: Vec<usize> = remote
            .isrc
            .as_ref()
            .and_then(|isrc| self.by_isrc.get(&isrc.to_uppercase()))
            .cloned()
            .unwrap_or_default();
        let title = Title::parse(&remote.title);
        for key in title.keys() {
            if let Some(same_title) = self.by_title.get(key) {
                candidates.extend(same_title);
            }
        }
        candidates.sort_unstable();
        candidates.dedup();
        let remote_album = remote.album.as_deref().map(album_key);
        candidates
            .into_iter()
            .filter_map(|i| {
                let track = &self.tracks[i];
                let confidence = compare(track, remote, &self.aliases)?;
                let same_album =
                    remote_album.is_some() && track.album.as_deref().map(album_key) == remote_album;
                Some((
                    confidence,
                    same_album,
                    quality(&track.format),
                    track.track_id,
                ))
            })
            // Surest, then the copy on the same album, then the best file
            // (§9.5: several local copies).
            .max_by_key(|(confidence, same_album, quality, id)| {
                (*confidence, *same_album, *quality, std::cmp::Reverse(*id))
            })
            .map(|(confidence, _, _, id)| (id, confidence))
    }
}

fn album_key(album: &str) -> String {
    Title::parse(album).base
}

/// By the names of `tags::format_name`.
fn quality(format: &str) -> u8 {
    match format {
        "FLAC" | "WAV" | "AIFF" | "WavPack" | "APE" => 3,
        "MPEG-4" | "Opus" | "Ogg Vorbis" => 2,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(id: i64, title: &str, artist: &str, duration_s: u64) -> LocalTrack {
        LocalTrack {
            track_id: id,
            title: title.into(),
            artist: Some(artist.into()),
            album_artist: Some(artist.into()),
            album: Some("Album".into()),
            duration_ms: duration_s * 1000,
            isrcs: Vec::new(),
            format: "FLAC".into(),
        }
    }

    fn remote(title: &str, artists: &[&str], duration_s: u64) -> RemoteTrack {
        RemoteTrack {
            title: title.into(),
            artists: artists.iter().map(|a| (*a).to_owned()).collect(),
            album: None,
            duration_ms: duration_s * 1000,
            isrc: None,
        }
    }

    #[test]
    fn notes_and_artists_that_could_mislead() {
        let aliases = Aliases::default();
        // A remix by "Mr. …" isn't an instrumental; "(MR)" is.
        assert_ne!(
            Title::parse("Song (Mr. Fingers Remix)").notes,
            Title::parse("Song (Instrumental)").notes
        );
        assert_eq!(
            Title::parse("Song (MR)").notes,
            Title::parse("Song (Instrumental)").notes
        );
        // Typographic and plain apostrophes are the same.
        assert_eq!(
            Title::parse("Love Story (Taylor’s Version)"),
            Title::parse("Love Story (Taylor's Version)")
        );
        // Names of punctuation only don't make artists agree.
        assert_eq!(
            compare(
                &local(1, "Song", "?", 200),
                &remote("Song", &["!!!"], 200),
                &aliases
            ),
            compare(
                &local(1, "Song", "Someone", 200),
                &remote("Song", &["!!!"], 200),
                &aliases
            )
        );
    }

    #[test]
    fn better_formats_win() {
        assert_eq!(quality("WavPack"), quality("FLAC"));
        assert!(quality("FLAC") > quality("Ogg Vorbis"));
        assert!(quality("Ogg Vorbis") > quality("MP3"));
    }

    #[test]
    fn titles_are_cleaned_but_versions_kept() {
        let plain = Title::parse("Dynamite");
        assert_eq!(Title::parse("Dynamite (feat. Someone)"), plain);
        assert_eq!(Title::parse("DYNAMITE - 2020 Remaster"), plain);
        assert_eq!(Title::parse("Dynamite (Original Version)"), plain);
        assert_eq!(Title::parse("Dynamite feat. X"), plain);
        assert_ne!(Title::parse("Dynamite (Inst.)"), plain);
        assert_eq!(
            Title::parse("Dynamite (Instrumental)").notes,
            Title::parse("Dynamite [Inst.]").notes
        );
        assert_ne!(Title::parse("Dynamite - Live"), plain);
        assert_ne!(Title::parse("Dynamite (Sped Up)"), plain);
        assert_ne!(Title::parse("Dynamite (Japanese ver.)"), plain);
        assert_ne!(
            Title::parse("Dynamite (Tropical Remix)"),
            Title::parse("Dynamite (EDM Remix)")
        );
        // Localized subtitles don't matter.
        assert_eq!(Title::parse("Butterfly (봄날)").base, "butterfly");
    }

    #[test]
    fn matches_need_title_artist_and_duration() {
        let aliases = Aliases::parse_lyrembed("  TOMORROW X TOGETHER = TXT\n");
        let track = local(1, "Sugar Rush Ride", "TOMORROW X TOGETHER", 185);
        let aliased = remote("Sugar Rush Ride", &["TXT"], 186);
        assert_eq!(compare(&track, &aliased, &aliases), Some(Confidence::Sure));
        assert_eq!(
            compare(
                &track,
                &remote("Sugar Rush Ride", &["Someone"], 186),
                &aliases
            ),
            Some(Confidence::Likely)
        );
        assert_eq!(
            compare(&track, &remote("Sugar Rush Ride", &["TXT"], 192), &aliases),
            Some(Confidence::Likely)
        );
        assert_eq!(
            compare(&track, &remote("Sugar Rush Ride", &["TXT"], 230), &aliases),
            None
        );
        assert_eq!(
            compare(
                &track,
                &remote("Sugar Rush Ride (Inst.)", &["TXT"], 185),
                &aliases
            ),
            None
        );
        // Featured artists in the local tag.
        let featuring = local(2, "Wildflower", "RM (feat. youjeen)", 273);
        assert_eq!(
            compare(
                &featuring,
                &remote("Wildflower (with youjeen)", &["RM", "youjeen"], 273),
                &aliases
            ),
            Some(Confidence::Sure)
        );
    }

    #[test]
    fn search_titles_are_plain() {
        assert_eq!(search_title("Wildflower (with youjeen)"), "Wildflower");
        assert_eq!(search_title("Dynamite - Tropical Remix"), "Dynamite");
        assert_eq!(search_title("Song feat. X"), "Song");
        assert_eq!(search_title("(Intro)"), "(Intro)");
    }

    #[test]
    fn albums_are_the_same_release() {
        let aliases = Aliases::default();
        let same_album = |local: &AlbumFacts, remote: &AlbumFacts, aliases: &Aliases| {
            super::same_album(local, remote, aliases).is_some()
        };
        let skz = vec!["Stray Kids".to_owned()];
        let bts = vec!["BTS".to_owned()];
        let facts = |title, artists: &'static [String], year, tracks, barcode| AlbumFacts {
            title,
            artists,
            year: Some(year),
            tracks,
            barcode,
        };
        let skz: &'static [String] = Box::leak(skz.into_boxed_slice());
        let bts: &'static [String] = Box::leak(bts.into_boxed_slice());
        let local = facts("樂-STAR", skz, 2023, 8, Some("196922597626"));
        // Spotify's name for it, from an artist's list (no barcode).
        assert!(same_album(
            &local,
            &facts("ROCK-STAR", skz, 2023, 8, None),
            &aliases
        ));
        assert!(same_album(
            &local,
            &facts("樂-STAR", skz, 2023, 8, None),
            &aliases
        ));
        // By barcode, whatever the names.
        assert!(same_album(
            &local,
            &facts("Rock Star", bts, 2020, 1, Some("0196922597626")),
            &aliases
        ));
        // Another album of the year.
        assert!(!same_album(
            &local,
            &facts("5-STAR", skz, 2023, 12, None),
            &aliases
        ));
        // A placeholder barcode on both is no barcode.
        assert!(!same_album(
            &facts("Rock Star", bts, 2020, 1, Some("0000000000000")),
            &facts("5-STAR", skz, 2023, 12, Some("000000000000")),
            &aliases
        ));
        assert!(!same_album(
            &local,
            &facts("GIANT", skz, 2023, 8, None),
            &aliases
        ));
        // Another artist's album with the same name.
        assert!(!same_album(
            &local,
            &facts("樂-STAR", bts, 2023, 8, None),
            &aliases
        ));
        // A single or a remix album of the same name isn't the album.
        let lover = facts("Lover", skz, 2019, 18, None);
        assert!(!same_album(
            &lover,
            &facts("Lover", skz, 2019, 1, None),
            &aliases
        ));
        assert!(!same_album(
            &lover,
            &facts("Lover (Remixes)", skz, 2019, 18, None),
            &aliases
        ));
        assert!(same_album(
            &lover,
            &facts("Lover (Deluxe)", skz, 2019, 21, None),
            &aliases
        ));
        let answer = facts("LOVE YOURSELF 結 ‘Answer’", bts, 2018, 25, None);
        assert!(same_album(
            &answer,
            &facts("LOVE YOURSELF 結 'Answer'", bts, 2018, 26, None),
            &aliases
        ));
        // A word in common isn't enough within one script.
        assert!(!same_album(
            &facts("Love Me", bts, 2023, 1, None),
            &facts("Love You", bts, 2023, 1, None),
            &aliases
        ));
        // The surest wins when several albums could be meant.
        assert!(SameAlbum::Barcode > SameAlbum::Title && SameAlbum::Title > SameAlbum::Word);
    }

    #[test]
    fn a_bracketed_name_is_the_same_song() {
        let aliases = Aliases::default();
        // Spotify has only the English name; the file both.
        let file = local(490, "락 (樂) (LALALALA)", "Stray Kids", 183);
        let rock = local(494, "락 (樂) (LALALALA) (Rock ver.)", "Stray Kids", 188);
        let spotify = remote("LALALALA", &["Stray Kids"], 182);
        assert_eq!(compare(&file, &spotify, &aliases), Some(Confidence::Sure));
        // A version note still has to agree.
        assert_eq!(compare(&rock, &spotify, &aliases), None);
        let index = MatchIndex::new(vec![rock, file.clone()], &aliases);
        assert_eq!(index.find(&spotify), Some((490, Confidence::Sure)));
        // Credits and edition notes aren't names.
        assert!(Title::parse("Song (feat. Someone)").alternates.is_empty());
        assert!(Title::parse("Song (Deluxe Edition)").alternates.is_empty());
        assert!(Title::parse("Song (2011 Remaster)").alternates.is_empty());
        // A different song with the same bracket by another artist isn't.
        let other = remote("LALALALA", &["Marina Satti"], 172);
        assert_eq!(compare(&file, &other, &aliases), None);
    }

    #[test]
    fn isrc_wins() {
        let aliases = Aliases::default();
        let mut track = local(1, "Something else", "Nobody", 10);
        track.isrcs = vec!["KRA382000123".into()];
        let mut entry = remote("Different", &["Other"], 300);
        entry.isrc = Some("kra382000123".into());
        assert_eq!(compare(&track, &entry, &aliases), Some(Confidence::Sure));
    }

    #[test]
    fn any_of_a_songs_isrcs_matches() {
        // The 1997 release's ISRC first, the 2017 reissue's second:
        // Spotify's copy may carry either.
        let aliases = Aliases::default();
        let mut track = local(1, "Airbag", "Radiohead", 284);
        track.isrcs = vec!["GBAYE9701274".into(), "GBBKS1700107".into()];
        let mut entry = remote("Airbag - Remastered", &["Radiohead"], 290);
        entry.isrc = Some("GBBKS1700107".into());
        assert_eq!(compare(&track, &entry, &aliases), Some(Confidence::Sure));
        let index = MatchIndex::new(vec![local(2, "Other", "X", 10), track], &aliases);
        // Found by the second ISRC alone, though the title differs.
        entry.title = "Airbag (Live)".into();
        assert_eq!(index.find(&entry), Some((1, Confidence::Sure)));
    }

    #[test]
    fn the_index_prefers_the_same_album_then_the_better_file() {
        let aliases = Aliases::default();
        let mut single = local(1, "Hype Boy", "NewJeans", 179);
        single.album = Some("Hype Boy".into());
        let mut album = local(2, "Hype Boy", "NewJeans", 179);
        album.album = Some("New Jeans".into());
        album.format = "MPEG-4".into();
        let mut mp3 = local(3, "Hype Boy", "NewJeans", 179);
        mp3.album = Some("Other".into());
        mp3.format = "MPEG".into();
        let index = MatchIndex::new(vec![single, album, mp3], &aliases);
        let mut entry = remote("Hype Boy", &["NewJeans"], 180);
        entry.album = Some("New Jeans".into());
        assert_eq!(index.find(&entry), Some((2, Confidence::Sure)));
        entry.album = None;
        assert_eq!(index.find(&entry), Some((1, Confidence::Sure)));
        assert_eq!(index.find(&remote("Attention", &["NewJeans"], 180)), None);
    }
}
