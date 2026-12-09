//! Lyrics for the player (CONCEPT.md §5): sidecar and embedded sources,
//! LRC parsing and dual-line pairing. Offline only; getting missing
//! lyrics is lyrembed's job.

pub mod lrc;
mod sources;

use std::path::Path;

pub use lrc::Line;

/// Where lyrics came from, shown beside them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `Song.lrc` next to the file.
    LrcFile,
    /// `Song.txt` next to the file.
    TextFile,
    /// The file's own tags.
    Embedded,
    /// LRCLIB, for songs that aren't in the library (shown only).
    Online,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    /// Lines have timestamps.
    pub synced: bool,
    /// At least one line has a romanization.
    pub dual: bool,
    pub source: Source,
    /// The file's language tag (`TLAN`, `LANGUAGE`), lowercase.
    pub language: Option<String>,
}

impl Lyrics {
    /// Non-Latin lines without a romanization: worth romanizing for
    /// display (§5.1).
    pub fn needs_romanization(&self) -> bool {
        !self.dual
            && self
                .lines
                .iter()
                .any(|line| line.secondary.is_none() && !lrc::is_latin(&line.primary))
    }

    /// The lyrics as text again (LRC when synced), to romanize them.
    pub fn to_text(&self) -> String {
        let mut text = String::new();
        for line in &self.lines {
            if let (true, Some(ms)) = (self.synced, line.time_ms) {
                text.push_str(&format!(
                    "[{:02}:{:02}.{:02}]",
                    ms / 60_000,
                    ms / 1000 % 60,
                    ms % 1000 / 10
                ));
            }
            text.push_str(&line.primary);
            text.push('\n');
        }
        text
    }

    /// What the language tag says about Han characters: "ja", "zh" or
    /// "yue" (Cantonese, which lyrembed romanizes in Jyutping).
    pub fn han_hint(&self) -> Option<&'static str> {
        match self.language.as_deref()? {
            "jpn" | "ja" => Some("ja"),
            "yue" | "zh-yue" => Some("yue"),
            "zho" | "chi" | "zh" | "cmn" => Some("zh"),
            _ => None,
        }
    }

    /// Han characters and no kana: lyrembed reads them as Chinese (Mandarin
    /// unless hinted), so whether the singer sings in Cantonese matters.
    pub fn reads_as_chinese(&self) -> bool {
        let has =
            |test: fn(char) -> bool| self.lines.iter().any(|line| line.primary.chars().any(test));
        has(is_han) && !has(is_kana)
    }

    /// Whether lyrembed reads these lyrics' Chinese as Cantonese: a
    /// Cantonese hint (`yue`), or colloquial Cantonese in the text, which
    /// a Mandarin hint doesn't outweigh there (its `_asian_languages`).
    pub fn reads_as_cantonese(&self) -> bool {
        self.han_hint() == Some("yue") || self.written_in_cantonese()
    }

    /// Two or more characters only colloquial Cantonese writes.
    pub fn written_in_cantonese(&self) -> bool {
        self.lines
            .iter()
            .flat_map(|line| line.primary.chars())
            .filter(|&c| CANTONESE_CHARS.contains(c))
            .count()
            >= CANTONESE_MIN
    }

    /// These lyrics read as `language` (`yue`, `zh`), the user's choice
    /// for the song: it comes before the tag and the genres.
    pub fn read_as(self, language: &str) -> Self {
        Lyrics {
            language: Some(language.to_owned()),
            ..self
        }
    }

    /// These lyrics as Cantonese when the song's genres say so (Cantopop,
    /// Hong Kong ...) and the language tag doesn't say more than
    /// "Chinese": most Cantopop is written in standard Chinese, which
    /// reads as Mandarin without the hint.
    pub fn hinted_by_genres<S: AsRef<str>>(mut self, genres: &[S]) -> Self {
        let open = matches!(
            self.language.as_deref(),
            None | Some("zho" | "chi" | "zh" | "und" | "")
        );
        if open
            && genres
                .iter()
                .any(|genre| is_cantonese_genre(genre.as_ref()))
        {
            self.language = Some("yue".to_owned());
        }
        self
    }

    /// These lyrics with the romanization lyrembed made (each romanized
    /// line under its original, §5.1).
    pub fn with_romanization(&self, romanized: &str) -> Lyrics {
        let lines = if self.synced {
            lrc::pair(lrc::parse(romanized))
        } else {
            pair_plain(&self.lines, romanized)
        };
        let dual = lines.iter().any(|l| l.secondary.is_some());
        Lyrics {
            lines,
            dual,
            ..self.clone()
        }
    }
}

/// Plain lyrics and their romanization: lyrembed puts a romanized line
/// right under each line it changed, so a Latin line that isn't the next
/// original line belongs to the one before.
fn pair_plain(original: &[Line], romanized: &str) -> Vec<Line> {
    let mut result = romanized.lines().map(str::trim).peekable();
    let mut lines = Vec::with_capacity(original.len());
    for (index, line) in original.iter().enumerate() {
        // The original line itself (skipped if lyrembed changed it).
        result.next_if(|r| *r == line.primary);
        let next_original = original.get(index + 1).map(|l| l.primary.as_str());
        let secondary = if lrc::is_latin(&line.primary) {
            None
        } else {
            result
                .next_if(|r| !r.is_empty() && Some(*r) != next_original && lrc::is_latin(r))
                .map(str::to_owned)
        };
        lines.push(Line {
            time_ms: None,
            primary: line.primary.clone(),
            secondary,
        });
    }
    lines
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LyricsState {
    Lyrics(Lyrics),
    Instrumental,
    None,
}

/// Characters only colloquial Cantonese writes (lyrembed's
/// `_CANTONESE_CHARS`, as Jewelcase Mobile's `cjk.rs`); Mandarin never does.
/// Most Cantopop is written in standard Chinese, so their absence says
/// nothing.
const CANTONESE_CHARS: &str = "嘅咗喺啲冇嘢佢哋嚟睇嗰噉咁啱攞㗎搵揾諗谂瞓嘥唞喎冧嬲喐";
/// Two, so one quoted word in a Mandarin song doesn't make it Cantonese.
const CANTONESE_MIN: usize = 2;

fn is_han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3134F}')
}

fn is_kana(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9D}')
}

/// Whether a genre names Cantonese music: Cantopop, Cantonese, Hong Kong
/// (Spotify's "hong kong indie" and the like), HK-Pop. Not "bel canto".
pub fn is_cantonese_genre(genre: &str) -> bool {
    let genre = genre.to_lowercase().replace(['-', '_'], " ");
    let words: Vec<&str> = genre.split_whitespace().collect();
    let joined = words.join(" ");
    words
        .iter()
        .any(|word| *word == "cantopop" || word.starts_with("cantonese"))
        || joined.contains("canto pop")
        || joined.contains("hong kong")
        || joined.contains("hk pop")
        || words.contains(&"hkpop")
}

/// Loads the lyrics of an audio file, in the priority order of §5:
/// sidecar `.lrc`, embedded synced, embedded or sidecar plain text.
pub fn load(path: &Path, title: Option<&str>) -> LyricsState {
    let embedded = sources::embedded(path);
    match load_from(path, title, &embedded) {
        LyricsState::Lyrics(lyrics) => LyricsState::Lyrics(Lyrics {
            language: embedded.language.clone(),
            ..lyrics
        }),
        state => state,
    }
}

fn load_from(path: &Path, title: Option<&str>, embedded: &sources::Embedded) -> LyricsState {
    if embedded.language.as_deref() == Some("zxx") || title.is_some_and(is_instrumental_title) {
        return LyricsState::Instrumental;
    }

    let romanized_sidecar = sources::romanized_sidecar(path);
    if let Some(text) = sources::sidecar(path, "lrc").filter(|t| lrc::has_timestamps(t)) {
        return LyricsState::Lyrics(synced(&text, romanized_sidecar.as_deref(), Source::LrcFile));
    }

    let synced_texts: Vec<&sources::RawLyrics> = embedded
        .texts
        .iter()
        .filter(|raw| lrc::has_timestamps(&raw.text))
        .collect();
    if let Some(main) = synced_texts
        .iter()
        .find(|raw| !raw.romanized)
        .or(synced_texts.first())
    {
        let romanized = synced_texts
            .iter()
            .find(|raw| raw.romanized && raw.text != main.text)
            .map(|raw| raw.text.as_str())
            .or(romanized_sidecar.as_deref());
        return LyricsState::Lyrics(synced(&main.text, romanized, Source::Embedded));
    }

    // The original before a romanization, as for synced lyrics.
    let plain_texts = || {
        embedded
            .texts
            .iter()
            .filter(|raw| !raw.text.trim().is_empty())
    };
    if let Some(raw) = plain_texts()
        .find(|raw| !raw.romanized)
        .or_else(|| plain_texts().next())
    {
        return LyricsState::Lyrics(unsynced(&raw.text, Source::Embedded));
    }
    if let Some(text) = sources::sidecar(path, "txt").filter(|t| !t.trim().is_empty()) {
        return LyricsState::Lyrics(unsynced(&text, Source::TextFile));
    }
    LyricsState::None
}

/// Lyrics from an online source: synced text (LRC) if it has timestamps,
/// else plain text.
pub fn from_online(
    synced_text: Option<&str>,
    plain: Option<&str>,
    instrumental: bool,
) -> LyricsState {
    if instrumental {
        return LyricsState::Instrumental;
    }
    if let Some(text) = synced_text.filter(|t| lrc::has_timestamps(t)) {
        return LyricsState::Lyrics(synced(text, None, Source::Online));
    }
    match plain.filter(|t| !t.trim().is_empty()) {
        Some(text) => LyricsState::Lyrics(unsynced(text, Source::Online)),
        None => LyricsState::None,
    }
}

fn synced(text: &str, romanized: Option<&str>, source: Source) -> Lyrics {
    let mut lines = lrc::pair(lrc::parse(text));
    if let Some(romanized) = romanized {
        lines = lrc::merge_romanization(lines, &lrc::parse(romanized));
    }
    let dual = lines.iter().any(|l| l.secondary.is_some());
    Lyrics {
        lines,
        synced: true,
        dual,
        source,
        language: None,
    }
}

fn unsynced(text: &str, source: Source) -> Lyrics {
    Lyrics {
        lines: lrc::plain(text),
        synced: false,
        dual: false,
        source,
        language: None,
    }
}

/// Version notes that mark instrumentals (following lyrembed's rules).
pub fn is_instrumental_title(title: &str) -> bool {
    let lower = title.to_lowercase();
    const MARKERS: &[&str] = &[
        "(inst.)",
        "(inst)",
        "(instrumental)",
        "- instrumental",
        "(off vocal)",
        "(off-vocal)",
        "(mr)",
        "(karaoke)",
        "オフボーカル",
        "[inst.]",
        "[instrumental]",
    ];
    MARKERS.iter().any(|marker| lower.contains(marker))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn instrumental_titles() {
        assert!(is_instrumental_title("Dynamite (Instrumental)"));
        assert!(is_instrumental_title("Euphoria (Inst.)"));
        assert!(is_instrumental_title("夜に駆ける (オフボーカル)"));
        assert!(is_instrumental_title("Song (MR)"));
        assert!(!is_instrumental_title("Mr. Brightside"));
    }

    #[test]
    fn sidecars_win_and_pair_with_romanization_sidecars() {
        let dir = tempfile::TempDir::new().unwrap();
        let song = dir.path().join("Song.flac");
        fs::write(&song, b"not audio").unwrap();
        fs::write(dir.path().join("Song.lrc"), "[00:01.00]東京\n[00:02.00]夜").unwrap();
        fs::write(
            dir.path().join("Song.ja-Latn.lrc"),
            "[00:01.00]Tōkyō\n[00:02.00]Yoru",
        )
        .unwrap();

        let LyricsState::Lyrics(lyrics) = load(&song, Some("Song")) else {
            panic!("expected lyrics");
        };
        assert_eq!(lyrics.source, Source::LrcFile);
        assert!(lyrics.synced && lyrics.dual);
        assert_eq!(lyrics.lines[1].secondary.as_deref(), Some("Yoru"));
    }

    #[test]
    fn a_romanization_frame_first_isnt_taken_for_the_lyrics() {
        let dir = tempfile::TempDir::new().unwrap();
        let song = dir.path().join("Song.mp3");
        fs::write(&song, b"").unwrap();
        let embedded = sources::Embedded {
            texts: vec![
                sources::RawLyrics {
                    text: "Yoru ni kakeru".into(),
                    romanized: true,
                },
                sources::RawLyrics {
                    text: "夜に駆ける".into(),
                    romanized: false,
                },
            ],
            language: None,
        };
        let LyricsState::Lyrics(lyrics) = load_from(&song, None, &embedded) else {
            panic!("expected lyrics");
        };
        assert_eq!(lyrics.lines[0].primary, "夜に駆ける");
    }

    #[test]
    fn another_songs_romanization_sidecar_isnt_taken() {
        let dir = tempfile::TempDir::new().unwrap();
        let song = dir.path().join("01.flac");
        fs::write(&song, b"").unwrap();
        fs::write(dir.path().join("01. Intro.ja-Latn.lrc"), "[00:01.00]Intro").unwrap();
        assert_eq!(sources::romanized_sidecar(&song), None);
        fs::write(dir.path().join("01.ja-Latn.lrc"), "[00:01.00]Mine").unwrap();
        assert_eq!(
            sources::romanized_sidecar(&song).as_deref(),
            Some("[00:01.00]Mine")
        );
    }

    #[test]
    fn txt_sidecar_is_unsynced_and_missing_is_none() {
        let dir = tempfile::TempDir::new().unwrap();
        let song = dir.path().join("Song.mp3");
        fs::write(&song, b"").unwrap();
        assert_eq!(load(&song, None), LyricsState::None);
        fs::write(dir.path().join("Song.txt"), "Line one\nLine two").unwrap();
        let LyricsState::Lyrics(lyrics) = load(&song, None) else {
            panic!("expected lyrics");
        };
        assert!(!lyrics.synced);
        assert_eq!(lyrics.source, Source::TextFile);
        assert_eq!(lyrics.lines.len(), 2);
        assert_eq!(load(&song, Some("Song (Inst.)")), LyricsState::Instrumental);
    }

    #[test]
    fn online_lyrics_prefer_synced_text() {
        let LyricsState::Lyrics(lyrics) = from_online(
            Some("[00:01.00]Hello\n[00:03.00]World"),
            Some("Hello\nWorld"),
            false,
        ) else {
            panic!("no lyrics");
        };
        assert!(lyrics.synced);
        assert_eq!(lyrics.source, Source::Online);
        assert_eq!(lyrics.lines.len(), 2);
        let LyricsState::Lyrics(plain) = from_online(None, Some("Hello"), false) else {
            panic!("no lyrics");
        };
        assert!(!plain.synced);
        assert_eq!(from_online(None, None, true), LyricsState::Instrumental);
        assert_eq!(from_online(Some(""), Some("  "), false), LyricsState::None);
    }

    #[test]
    fn romanization_from_lyrembed_pairs_with_the_lines() {
        let LyricsState::Lyrics(synced) =
            from_online(Some("[00:01.00]사랑해요\n[00:03.50]Hello"), None, false)
        else {
            panic!("no lyrics");
        };
        assert!(synced.needs_romanization());
        assert_eq!(synced.to_text(), "[00:01.00]사랑해요\n[00:03.50]Hello\n");
        // What `lyrembed romanize --stdio` answers.
        let paired =
            synced.with_romanization("[00:01.00]사랑해요\n[00:01.00]saranghaeyo\n[00:03.50]Hello");
        assert!(paired.dual && !paired.needs_romanization());
        assert_eq!(paired.lines.len(), 2);
        assert_eq!(paired.lines[0].secondary.as_deref(), Some("saranghaeyo"));
        assert_eq!(paired.lines[1].secondary, None);

        let LyricsState::Lyrics(plain) =
            from_online(None, Some("사랑해요\n\nHello\n밤하늘"), false)
        else {
            panic!("no lyrics");
        };
        let paired = plain.with_romanization("사랑해요\nsaranghaeyo\n\nHello\n밤하늘\nbamhaneul");
        let secondaries: Vec<Option<&str>> = paired
            .lines
            .iter()
            .map(|l| l.secondary.as_deref())
            .collect();
        assert_eq!(
            secondaries,
            [Some("saranghaeyo"), None, None, Some("bamhaneul")]
        );
    }

    #[test]
    fn the_language_tag_hints_han_characters() {
        let LyricsState::Lyrics(mut lyrics) = from_online(None, Some("約束"), false) else {
            panic!("no lyrics");
        };
        assert_eq!(lyrics.han_hint(), None);
        lyrics.language = Some("jpn".into());
        assert_eq!(lyrics.han_hint(), Some("ja"));
        lyrics.language = Some("zho".into());
        assert_eq!(lyrics.han_hint(), Some("zh"));
        lyrics.language = Some("yue".into());
        assert_eq!(lyrics.han_hint(), Some("yue"));
    }

    #[test]
    fn cantopop_genres_hint_cantonese() {
        let LyricsState::Lyrics(lyrics) = from_online(None, Some("我愛你"), false) else {
            panic!("no lyrics");
        };
        let hinted = lyrics.clone().hinted_by_genres(&["Pop", "Cantopop"]);
        assert_eq!(hinted.han_hint(), Some("yue"));
        // "Chinese" alone says less than the genre.
        let mut chinese = lyrics.clone();
        chinese.language = Some("zho".into());
        assert_eq!(
            chinese.hinted_by_genres(&["HK-Pop"]).han_hint(),
            Some("yue")
        );
        // An explicit Mandarin or Japanese tag stays.
        let mut mandarin = lyrics.clone();
        mandarin.language = Some("cmn".into());
        assert_eq!(
            mandarin.hinted_by_genres(&["Cantopop"]).han_hint(),
            Some("zh")
        );
        let mut japanese = lyrics.clone();
        japanese.language = Some("jpn".into());
        assert_eq!(
            japanese.hinted_by_genres(&["Cantopop"]).han_hint(),
            Some("ja")
        );
        assert_eq!(
            lyrics
                .clone()
                .hinted_by_genres(&["Mandopop", "C-Pop"])
                .han_hint(),
            None
        );
    }

    #[test]
    fn the_users_choice_and_colloquial_cantonese_decide_the_reading() {
        let lyrics = |text: &str| match from_online(None, Some(text), false) {
            LyricsState::Lyrics(lyrics) => lyrics,
            _ => panic!("no lyrics"),
        };
        let standard = lyrics("我愛你\n夢中人");
        assert!(!standard.reads_as_cantonese());
        assert!(standard.clone().read_as("yue").reads_as_cantonese());
        // The choice comes before the genres' hint and a tag.
        let cantopop = standard.clone().hinted_by_genres(&["Cantopop"]);
        assert!(cantopop.reads_as_cantonese());
        assert_eq!(cantopop.read_as("zh").han_hint(), Some("zh"));
        // Colloquial Cantonese reads as such whatever the hint: two
        // characters, not one.
        let colloquial = lyrics("我哋喺度\n你好嗎");
        assert!(colloquial.written_in_cantonese());
        assert!(colloquial.read_as("zh").reads_as_cantonese());
        assert!(!lyrics("佢說").written_in_cantonese());
    }

    #[test]
    fn han_without_kana_reads_as_chinese() {
        let lyrics = |text: &str| match from_online(None, Some(text), false) {
            LyricsState::Lyrics(lyrics) => lyrics,
            _ => panic!("no lyrics"),
        };
        assert!(lyrics("我愛你\nI love you").reads_as_chinese());
        assert!(
            !lyrics("東京の夜\n夜空").reads_as_chinese(),
            "kana in another line"
        );
        assert!(!lyrics("사랑해\nlove").reads_as_chinese());
    }

    #[test]
    fn cantonese_genres_are_recognised() {
        for genre in [
            "Cantopop",
            "canto-pop",
            "Canto Pop",
            "Cantonese",
            "Cantonese Opera",
            "hong kong indie",
            "Hong-Kong Rock",
            "HK-Pop",
            "hkpop",
        ] {
            assert!(is_cantonese_genre(genre), "{genre}");
        }
        for genre in ["Bel canto", "Mandopop", "C-Pop", "K-Pop", "Cantorial", ""] {
            assert!(!is_cantonese_genre(genre), "{genre}");
        }
    }
}
