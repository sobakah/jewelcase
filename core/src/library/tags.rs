//! Reads the tags of one audio file with lofty (CONCEPT.md §2, §3.5).

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use lofty::config::ParseOptions;
use lofty::file::{AudioFile, FileType, TaggedFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey, Tag};

/// Everything the library stores about one file's tags and audio stream.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackTags {
    pub title: Option<String>,
    /// As shown; several ARTIST values joined with commas.
    pub artist: Option<String>,
    /// The names one by one where that's known: several ARTIST values, or
    /// Spotify's list. Empty: `artist` is all there is.
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    /// `ALBUMARTISTS` (Picard convention): the single names of a joint credit.
    pub album_artists: Vec<String>,
    pub album_artist_sort: Option<String>,
    pub disc: Option<u32>,
    pub number: Option<u32>,
    pub year: Option<i32>,
    pub genres: Vec<String>,
    pub composer: Option<String>,
    pub mb_album_id: Option<String>,
    pub mb_release_group_id: Option<String>,
    pub mb_track_id: Option<String>,
    pub mb_album_artist_ids: Vec<String>,
    pub release_comment: Option<String>,
    pub release_type: Option<String>,
    pub compilation: bool,
    /// The first of `isrcs`: shown, and what Spotify is asked for.
    pub isrc: Option<String>,
    /// Every ISRC the file has. A recording often has several (a reissue,
    /// another label: lyrembed writes all MusicBrainz knows), and a Spotify
    /// copy may carry any of them.
    pub isrcs: Vec<String>,
    pub barcode: Option<String>,
    pub bpm: Option<f64>,
    pub lyrics: Option<Lyrics>,
    pub replaygain_track: Option<f64>,
    pub replaygain_album: Option<f64>,
    pub duration_ms: u64,
    pub format: String,
    pub bitrate: Option<u32>,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lyrics {
    pub synced: bool,
    /// The first lines without LRC timestamps, for the track details.
    pub excerpt: String,
}

#[derive(Debug, thiserror::Error)]
pub enum TagError {
    /// The file couldn't be opened or read: no permission, a share gone.
    #[error("cannot read file: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot read tags: {}", causes(.0))]
    Lofty(lofty::error::FileParseError),
}

impl From<lofty::error::FileParseError> for TagError {
    /// lofty's message is only "failed to parse file", also when the file
    /// couldn't be read at all: an I/O error under it is the real cause.
    fn from(err: lofty::error::FileParseError) -> Self {
        let mut cause = std::error::Error::source(&err);
        while let Some(error) = cause {
            if let Some(io) = error.downcast_ref::<std::io::Error>() {
                return Self::Io(std::io::Error::new(io.kind(), io.to_string()));
            }
            cause = error.source();
        }
        Self::Lofty(err)
    }
}

/// An error and its causes, "a: b: c".
fn causes(err: &dyn std::error::Error) -> String {
    let mut text = err.to_string();
    let mut cause = err.source();
    while let Some(error) = cause {
        text.push_str(": ");
        text.push_str(&error.to_string());
        cause = error.source();
    }
    text
}

/// Reads tags and stream properties. Pictures are not kept; use
/// [`read_front_cover`] for those.
pub fn read_tags(path: &Path) -> Result<(TrackTags, Option<Vec<u8>>), TagError> {
    let (tagged, release_comment) = read_file(path)?;
    let properties = tagged.properties();
    let mut tags = TrackTags {
        duration_ms: u64::try_from(properties.duration().as_millis()).unwrap_or(u64::MAX),
        format: format_name(tagged.file_type()).to_owned(),
        bitrate: properties.audio_bitrate(),
        sample_rate: properties.sample_rate(),
        bit_depth: properties.bit_depth(),
        channels: properties.channels(),
        ..TrackTags::default()
    };

    // A FLAC header that doesn't say how long the stream is.
    if tags.duration_ms == 0
        && tagged.file_type() == FileType::Flac
        && let Some(length) = super::flac::stream_length(path)
    {
        tags.duration_ms = length.duration_ms();
        if tags.bitrate.is_none_or(|b| b == 0) {
            tags.bitrate = length.bitrate();
        }
    }

    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    let cover = tag.and_then(front_cover);
    if let Some(tag) = tag {
        fill_from_tag(&mut tags, tag);
    }
    tags.release_comment = release_comment;
    Ok((tags, cover))
}

/// The embedded front cover (or the first picture) of a file; pictures
/// without data don't count.
pub fn read_front_cover(path: &Path) -> Result<Option<Vec<u8>>, TagError> {
    let tagged = probe(path)?.read()?;
    Ok(tagged
        .primary_tag()
        .or_else(|| tagged.first_tag())
        .and_then(front_cover))
}

fn front_cover(tag: &Tag) -> Option<Vec<u8>> {
    let pictures = || tag.pictures().iter().filter(|p| !p.data().is_empty());
    pictures()
        .find(|p| p.pic_type() == PictureType::CoverFront)
        .or_else(|| pictures().next())
        .map(|p| p.data().to_vec())
}

fn fill_from_tag(tags: &mut TrackTags, tag: &Tag) {
    let text = |key: ItemKey| {
        tag.get_string(key)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let texts = |key: ItemKey| -> Vec<String> {
        tag.get_strings(key)
            .flat_map(|s| s.split('\0'))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    };

    tags.title = text(ItemKey::TrackTitle);
    // Several values are several people (Picard, some shops), as a credit
    // names them.
    let people = |key: ItemKey| {
        let mut names = texts(key);
        let mut seen = std::collections::HashSet::new();
        names.retain(|name| seen.insert(name.clone()));
        names
    };
    let credit = |names: &[String]| (!names.is_empty()).then(|| names.join(", "));
    let artists = people(ItemKey::TrackArtist);
    tags.artist = credit(&artists);
    // One value may be a credit itself ("A feat. B"): no list.
    tags.artists = if artists.len() > 1 {
        super::artists::listed_artist_names(&artists)
    } else {
        Vec::new()
    };
    tags.album = text(ItemKey::AlbumTitle);
    tags.album_artist = text(ItemKey::AlbumArtist);
    tags.album_artists = texts(ItemKey::AlbumArtists);
    tags.album_artist_sort = text(ItemKey::AlbumArtistSortOrder);
    tags.disc = tag.disk();
    tags.number = tag.track();
    tags.year = [
        ItemKey::RecordingDate,
        ItemKey::Year,
        ItemKey::ReleaseDate,
        ItemKey::OriginalReleaseDate,
    ]
    .into_iter()
    .find_map(|key| text(key).as_deref().and_then(parse_year));
    tags.genres = texts(ItemKey::Genre);
    tags.composer = credit(&people(ItemKey::Composer));
    tags.mb_album_id = text(ItemKey::MusicBrainzReleaseId).and_then(|v| mbid(&v));
    tags.mb_release_group_id = text(ItemKey::MusicBrainzReleaseGroupId).and_then(|v| mbid(&v));
    tags.mb_track_id = text(ItemKey::MusicBrainzTrackId).and_then(|v| mbid(&v));
    tags.mb_album_artist_ids = texts(ItemKey::MusicBrainzReleaseArtistId)
        .iter()
        .filter_map(|v| mbid(v))
        .collect();
    let types = texts(ItemKey::MusicBrainzReleaseType);
    tags.release_type = (!types.is_empty()).then(|| types.join("; "));
    tags.compilation = text(ItemKey::FlagCompilation).is_some_and(|v| v == "1" || v == "true");
    tags.isrcs = texts(ItemKey::Isrc);
    if tags.isrcs.is_empty() {
        tags.isrcs
            .extend(text(ItemKey::AppleXid).and_then(isrc_from_xid));
    }
    let mut seen = std::collections::HashSet::new();
    tags.isrcs.retain(|isrc| seen.insert(isrc.to_uppercase()));
    tags.isrc = tags.isrcs.first().cloned();
    tags.barcode = text(ItemKey::Barcode);
    tags.bpm = text(ItemKey::Bpm)
        .or_else(|| text(ItemKey::IntegerBpm))
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|bpm| *bpm > 0.0);
    tags.lyrics = text(ItemKey::Lyrics)
        .or_else(|| text(ItemKey::UnsyncLyrics))
        .and_then(|l| parse_lyrics(&l));
    tags.replaygain_track = text(ItemKey::ReplayGainTrackGain).and_then(|v| parse_gain(&v));
    tags.replaygain_album = text(ItemKey::ReplayGainAlbumGain).and_then(|v| parse_gain(&v));
}

/// Opens a file with the format its name says, or, where that isn't certain
/// (lofty doesn't know ".oga" and ".alac", and ".ogg" may be Opus too), the
/// one its first bytes say.
fn probe(path: &Path) -> Result<Probe<BufReader<File>>, TagError> {
    let probe = Probe::open(path)?;
    Ok(match probe.file_type() {
        None | Some(FileType::Vorbis) => probe.guess_file_type()?,
        _ => probe,
    })
}

/// Reads the file once, as `lofty::read_from_path` does, and takes
/// `RELEASECOMMENT` from the format's own tag on the way: it isn't a generic
/// lofty key, so the generic tag leaves it out (Picard's names for MP4 and
/// ID3v2).
fn read_file(path: &Path) -> Result<(TaggedFile, Option<String>), TagError> {
    const DESCRIPTION: &str = "MusicBrainz Album Comment";
    let probe = probe(path)?;
    let options = ParseOptions::default();
    let (tagged, comment): (TaggedFile, Option<String>) = match probe.file_type() {
        Some(FileType::Flac) => {
            let file = lofty::flac::FlacFile::read_from(&mut probe.into_inner(), options)?;
            let comment = file
                .vorbis_comments()
                .and_then(|tag| tag.get("RELEASECOMMENT"))
                .map(str::to_owned);
            (file.into(), comment)
        }
        Some(FileType::Opus) => {
            let file = lofty::ogg::OpusFile::read_from(&mut probe.into_inner(), options)?;
            let comment = file
                .vorbis_comments()
                .get("RELEASECOMMENT")
                .map(str::to_owned);
            (file.into(), comment)
        }
        Some(FileType::Vorbis) => {
            let file = lofty::ogg::VorbisFile::read_from(&mut probe.into_inner(), options)?;
            let comment = file
                .vorbis_comments()
                .get("RELEASECOMMENT")
                .map(str::to_owned);
            (file.into(), comment)
        }
        Some(FileType::Mp4) => {
            let file = lofty::mp4::Mp4File::read_from(&mut probe.into_inner(), options)?;
            let ident = lofty::mp4::AtomIdent::Freeform {
                mean: "com.apple.iTunes".into(),
                name: DESCRIPTION.into(),
            };
            let comment = file
                .ilst()
                .and_then(|ilst| ilst.get(&ident))
                .and_then(|atom| {
                    atom.data().find_map(|data| match data {
                        lofty::mp4::AtomData::UTF8(text) => Some(text.clone()),
                        _ => None,
                    })
                });
            (file.into(), comment)
        }
        Some(FileType::Mpeg) => {
            let file = lofty::mpeg::MpegFile::read_from(&mut probe.into_inner(), options)?;
            let comment = file
                .id3v2()
                .and_then(|tag| tag.get_user_text(DESCRIPTION))
                .map(str::to_owned);
            (file.into(), comment)
        }
        _ => (probe.read()?, None),
    };
    let comment = comment
        .map(|c| c.trim().to_owned())
        .filter(|c| !c.is_empty());
    Ok((tagged, comment))
}

fn format_name(file_type: FileType) -> &'static str {
    match file_type {
        FileType::Flac => "FLAC",
        FileType::Mp4 => "MPEG-4",
        FileType::Mpeg => "MP3",
        FileType::Opus => "Opus",
        FileType::Vorbis => "Ogg Vorbis",
        FileType::Wav => "WAV",
        FileType::Aiff => "AIFF",
        FileType::Aac => "AAC",
        FileType::Ape => "APE",
        FileType::WavPack => "WavPack",
        FileType::Mpc => "Musepack",
        FileType::Speex => "Speex",
        _ => "Audio",
    }
}

/// The MusicBrainz ID (a UUID) in a tag value, lowercased. Tolerates
/// slips like `MUSICBRAINZ_ALBUMID=<uuid>` or surrounding text; anything
/// without a UUID is ignored.
fn mbid(value: &str) -> Option<String> {
    let is_uuid = |s: &str| {
        s.len() == 36
            && s.char_indices().all(|(i, c)| match i {
                8 | 13 | 18 | 23 => c == '-',
                _ => c.is_ascii_hexdigit(),
            })
    };
    let value = value.trim();
    (0..value.len().saturating_sub(35))
        .rev()
        .filter_map(|start| value.get(start..start + 36))
        .find(|candidate| is_uuid(candidate))
        .map(str::to_lowercase)
}

fn parse_year(date: &str) -> Option<i32> {
    let digits: String = date.chars().take_while(char::is_ascii_digit).collect();
    (digits.len() == 4).then(|| digits.parse().ok()).flatten()
}

/// "-7.53 dB" → -7.53
fn parse_gain(value: &str) -> Option<f64> {
    value
        .trim()
        .trim_end_matches(|c: char| c.is_alphabetic() || c.is_whitespace())
        .parse()
        .ok()
}

/// iTunes `xid ` atoms look like `label:isrc:DEQ021801392`.
fn isrc_from_xid(xid: String) -> Option<String> {
    let (_, isrc) = xid.split_once(":isrc:")?;
    let isrc = isrc.trim();
    (!isrc.is_empty()).then(|| isrc.to_owned())
}

fn parse_lyrics(text: &str) -> Option<Lyrics> {
    let mut synced = false;
    let lines: Vec<&str> = text
        .lines()
        .map(|line| {
            let (stripped, timed) = strip_lrc_tags(line);
            synced |= timed;
            stripped.trim()
        })
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    let excerpt = lines.iter().take(2).copied().collect::<Vec<_>>().join("\n");
    Some(Lyrics { synced, excerpt })
}

/// Removes leading `[mm:ss.xx]` / `[ar:…]` tags of an LRC line, and says
/// whether one was a time ("[Verse 1: RM]" isn't).
fn strip_lrc_tags(mut line: &str) -> (&str, bool) {
    let mut timed = false;
    while let Some(rest) = line.trim_start().strip_prefix('[') {
        match rest.split_once(']') {
            Some((inner, after)) if inner.contains(':') => {
                timed |= inner
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, ':' | '.' | ' '));
                line = after;
            }
            _ => break,
        }
    }
    (line, timed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn years() {
        assert_eq!(parse_year("2021-05-03"), Some(2021));
        assert_eq!(parse_year("1999"), Some(1999));
        assert_eq!(parse_year("99"), None);
    }

    #[test]
    fn mbids() {
        let id = "4cca6504-4aa2-4b6a-98e3-2f112210d5be";
        assert_eq!(mbid(id).as_deref(), Some(id));
        assert_eq!(
            mbid(&format!("MUSICBRAINZ_ALBUMID={id}")).as_deref(),
            Some(id)
        );
        assert_eq!(mbid(&id.to_uppercase()).as_deref(), Some(id));
        assert_eq!(mbid("not an id"), None);
        assert_eq!(mbid(""), None);
    }

    #[test]
    fn gains() {
        assert_eq!(parse_gain("-7.53 dB"), Some(-7.53));
        assert_eq!(parse_gain("+1.20 dB"), Some(1.2));
        assert_eq!(parse_gain("bogus"), None);
    }

    #[test]
    fn isrc() {
        assert_eq!(
            isrc_from_xid("label:isrc:DEQ021801392".into()),
            Some("DEQ021801392".into())
        );
        assert_eq!(isrc_from_xid("label:upc:123".into()), None);
    }

    /// A FLAC stream with these Vorbis comments and no audio.
    fn flac_with_comments(comments: &[&str]) -> Vec<u8> {
        let mut flac = b"fLaC".to_vec();
        // STREAMINFO: 44.1 kHz, stereo, 16 bit, 10 s.
        flac.extend([0x00, 0x00, 0x00, 0x22]);
        flac.extend([0x10, 0x00, 0x10, 0x00, 0, 0, 0, 0, 0, 0]);
        flac.extend([0x0a, 0xc4, 0x42, 0xf0, 0x00, 0x06, 0xba, 0xa8]);
        flac.extend([0; 16]);
        let mut block = Vec::new();
        let vendor = b"test";
        block.extend((vendor.len() as u32).to_le_bytes());
        block.extend(vendor);
        block.extend((comments.len() as u32).to_le_bytes());
        for comment in comments {
            block.extend((comment.len() as u32).to_le_bytes());
            block.extend(comment.as_bytes());
        }
        let len = block.len() as u32;
        flac.push(0x80 | 4); // the last block, VORBIS_COMMENT
        flac.extend(&len.to_be_bytes()[1..]);
        flac.extend(block);
        flac
    }

    #[test]
    fn every_isrc_of_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.flac");
        std::fs::write(
            &path,
            flac_with_comments(&[
                "TITLE=Airbag",
                "ISRC=GBAYE9701274",
                "ISRC=GBBKS1700107",
                "ISRC=gbaye9701274",
            ]),
        )
        .unwrap();
        let (tags, _) = read_tags(&path).unwrap();
        assert_eq!(tags.isrcs, ["GBAYE9701274", "GBBKS1700107"]);
        assert_eq!(tags.isrc.as_deref(), Some("GBAYE9701274"));

        std::fs::write(&path, flac_with_comments(&["TITLE=Airbag"])).unwrap();
        let (tags, _) = read_tags(&path).unwrap();
        assert!(tags.isrcs.is_empty() && tags.isrc.is_none());
    }

    /// An Ogg page (CRC as in RFC 3533) around one packet.
    fn ogg_page(flags: u8, granule: u64, sequence: u32, packet: &[u8]) -> Vec<u8> {
        let mut page = b"OggS\0".to_vec();
        page.push(flags);
        page.extend(granule.to_le_bytes());
        page.extend(7u32.to_le_bytes()); // the stream's serial number
        page.extend(sequence.to_le_bytes());
        page.extend([0; 4]); // the CRC, filled in below
        let mut lacing = vec![255; packet.len() / 255];
        lacing.push((packet.len() % 255) as u8);
        page.push(lacing.len() as u8);
        page.extend(lacing);
        page.extend(packet);
        let mut crc = 0u32;
        for byte in &page {
            crc ^= u32::from(*byte) << 24;
            for _ in 0..8 {
                crc = if crc & 0x8000_0000 != 0 {
                    (crc << 1) ^ 0x04c1_1db7
                } else {
                    crc << 1
                };
            }
        }
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        page
    }

    /// An Ogg Opus stream with these comments and 20 ms of silence.
    fn opus_with_comments(comments: &[&str]) -> Vec<u8> {
        let mut head = b"OpusHead".to_vec();
        head.extend([1, 2]); // version, stereo
        head.extend(312u16.to_le_bytes()); // pre-skip
        head.extend(48_000u32.to_le_bytes());
        head.extend([0, 0, 0]); // gain, channel mapping
        let mut tags = b"OpusTags".to_vec();
        tags.extend(4u32.to_le_bytes());
        tags.extend(b"test");
        tags.extend((comments.len() as u32).to_le_bytes());
        for comment in comments {
            tags.extend((comment.len() as u32).to_le_bytes());
            tags.extend(comment.as_bytes());
        }
        [
            ogg_page(0x02, 0, 0, &head),
            ogg_page(0x00, 0, 1, &tags),
            ogg_page(0x04, 312 + 960, 2, &[0xf8, 0xff, 0xfe]),
        ]
        .concat()
    }

    /// `RELEASECOMMENT` (an edition such as "L version") comes from the same
    /// read as the other tags, in Opus files too.
    #[test]
    fn the_release_comment_of_flac_and_opus() {
        let dir = tempfile::tempdir().unwrap();
        let flac = dir.path().join("a.flac");
        std::fs::write(
            &flac,
            flac_with_comments(&["TITLE=Airbag", "RELEASECOMMENT= L version "]),
        )
        .unwrap();
        let (tags, _) = read_tags(&flac).unwrap();
        assert_eq!(tags.title.as_deref(), Some("Airbag"));
        assert_eq!(tags.release_comment.as_deref(), Some("L version"));
        assert_eq!(tags.duration_ms, 10_000);

        let opus = dir.path().join("a.opus");
        std::fs::write(
            &opus,
            opus_with_comments(&["TITLE=Airbag", "RELEASECOMMENT=F version"]),
        )
        .unwrap();
        let (tags, _) = read_tags(&opus).unwrap();
        assert_eq!(tags.format, "Opus");
        assert_eq!(tags.title.as_deref(), Some("Airbag"));
        assert_eq!(tags.release_comment.as_deref(), Some("F version"));

        std::fs::write(&opus, opus_with_comments(&["TITLE=Airbag"])).unwrap();
        assert_eq!(read_tags(&opus).unwrap().0.release_comment, None);
    }

    #[test]
    fn several_artists_and_release_types_are_all_kept() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("a.flac");
        let comments = [
            "ARTIST=A",
            "ARTIST=B",
            "ARTIST=A",
            "COMPOSER=C",
            "COMPOSER=D",
            "RELEASETYPE=album",
            "RELEASETYPE=soundtrack",
        ];
        std::fs::write(&path, flac_with_comments(&comments)).unwrap();
        let (tags, _) = read_tags(&path).unwrap();
        assert_eq!(tags.artist.as_deref(), Some("A, B"));
        assert_eq!(tags.artists, ["A", "B"]);
        assert_eq!(tags.composer.as_deref(), Some("C, D"));
        assert_eq!(tags.release_type.as_deref(), Some("album; soundtrack"));

        // A value may be a credit itself.
        let comments = ["ARTIST=RM (feat. eAeon)", "ARTIST=Tyler, The Creator"];
        std::fs::write(&path, flac_with_comments(&comments)).unwrap();
        let (tags, _) = read_tags(&path).unwrap();
        assert_eq!(tags.artists, ["RM", "eAeon", "Tyler, The Creator"]);
    }

    #[test]
    fn opus_under_other_ogg_names() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.oga", "a.ogg"] {
            let path = dir.path().join(name);
            std::fs::write(&path, opus_with_comments(&["TITLE=Airbag"])).unwrap();
            let (tags, _) = read_tags(&path).unwrap();
            assert_eq!(tags.format, "Opus", "{name}");
            assert_eq!(tags.title.as_deref(), Some("Airbag"), "{name}");
            read_front_cover(&path).unwrap();
        }
    }

    /// A file without read permission (as on a NAS share whose files lost
    /// their mode) is skipped as unreadable, not as a file that couldn't
    /// be parsed.
    #[test]
    fn an_unreadable_file_names_the_real_cause() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.flac");
        std::fs::write(&path, flac_with_comments(&["TITLE=Airbag"])).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if File::open(&path).is_ok() {
            // Root reads it anyway: nothing to test.
            return;
        }
        let message = read_tags(&path).unwrap_err().to_string();
        assert!(message.contains("ermission denied"), "{message}");
        let message = read_front_cover(&path).unwrap_err().to_string();
        assert!(message.contains("ermission denied"), "{message}");

        // A file that isn't one still says what lofty found.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::write(&path, b"not a flac file").unwrap();
        let message = read_tags(&path).unwrap_err().to_string();
        assert!(message.starts_with("cannot read tags: "), "{message}");
        assert!(
            message.len() > "cannot read tags: failed to parse file".len(),
            "{message}"
        );
    }

    #[test]
    fn an_empty_picture_is_no_cover() {
        use lofty::picture::Picture;
        let picture =
            |data: &[u8], pic_type| Picture::unchecked(data.to_vec()).pic_type(pic_type).build();
        let mut tag = Tag::new(lofty::tag::TagType::Id3v2);
        tag.push_picture(picture(b"", PictureType::CoverFront));
        assert_eq!(front_cover(&tag), None);
        tag.push_picture(picture(b"back", PictureType::CoverBack));
        assert_eq!(front_cover(&tag).as_deref(), Some(&b"back"[..]));
    }

    #[test]
    fn lyrics_excerpt() {
        let lrc = "[ar:BTS]\n[00:01.00]First line\n[00:03.50][00:40.00]Second line\n\nThird";
        assert_eq!(
            parse_lyrics(lrc),
            Some(Lyrics {
                synced: true,
                excerpt: "First line\nSecond line".into()
            })
        );
        let plain = "Hello\nWorld";
        assert!(!parse_lyrics(plain).unwrap().synced);
        assert!(!parse_lyrics("[Verse 1: RM]\nHello").unwrap().synced);
        assert_eq!(parse_lyrics("[ar:x]\n\n"), None);
    }
}
