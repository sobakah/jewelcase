//! The pull end to end against a WebDAV stand-in on 127.0.0.1 (never a real
//! NAS): it serves a temporary folder as `/Music` with a Basic login, answers
//! `PROPFIND` (or refuses `Depth: infinity`), and `GET` with `Range` and
//! `If-Range` (compared in its own fixed date form, as Go's servers do).

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jewelcase_nas::pull::RemoteLibrary;
use jewelcase_nas::{
    DavError, DavLibrary, FolderTarget, MountedLibrary, PullError, PulledFiles, Puller, WebDav,
};

const USER: &str = "desktop";
const PASSWORD: &str = "s3cret & more";

#[derive(Default)]
struct Behaviour {
    /// Answer `Depth: infinity` with this status instead.
    refuse_infinity: Option<u16>,
    /// Answer `Depth: infinity` with one level only.
    one_level: bool,
    /// Break the next GET off after this many body bytes.
    break_after: AtomicU64,
    /// Break every GET off there, not only the next.
    always_break: bool,
    /// Answer a Range with 206 but from the file's start.
    range_from_start: bool,
    /// Name every path below this folder, as a proxy that rewrites paths.
    named_below: &'static str,
    /// Hang up on every GET without an answer: the NAS is gone.
    gone: bool,
}

/// (method, path, depth, range, if-range).
type Seen = Arc<Mutex<Vec<(String, String, String, String, String)>>>;

struct StandIn {
    address: String,
    seen: Seen,
    root: PathBuf,
    _dir: tempfile::TempDir,
}

fn stand_in(behaviour: Behaviour, tls: bool) -> StandIn {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    fs::create_dir_all(root.join("Music")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let address = if tls {
        format!("https://localhost:{port}")
    } else {
        format!("http://127.0.0.1:{port}")
    };
    let seen: Seen = Arc::default();
    let record = seen.clone();
    let served = root.clone();
    let behaviour = Arc::new(behaviour);
    let config = tls.then(server_config);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let (served, record, behaviour, config) = (
                served.clone(),
                record.clone(),
                behaviour.clone(),
                config.clone(),
            );
            std::thread::spawn(move || match config {
                Some(config) => {
                    let connection = rustls::ServerConnection::new(config).unwrap();
                    serve(
                        rustls::StreamOwned::new(connection, stream),
                        &served,
                        &record,
                        &behaviour,
                    );
                }
                None => serve(stream, &served, &record, &behaviour),
            });
        }
    });
    StandIn {
        address,
        seen,
        root,
        _dir: dir,
    }
}

fn server_config() -> Arc<rustls::ServerConfig> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let chain =
        CertificateDer::pem_slice_iter(include_bytes!("../../tools/testdata/localhost.crt"))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
    let key = PrivateKeyDer::from_pem_slice(include_bytes!("../../tools/testdata/localhost.key"))
        .unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Arc::new(
        rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap(),
    )
}

fn encode(path: &str) -> String {
    path.split('/')
        .map(|s| {
            s.bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            out.push(u8::from_str_radix(&path[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// The stand-in's own date form: Go's `http.TimeFormat`, two-digit days.
fn date(modified: SystemTime) -> String {
    jewelcase_nas::webdav::http_date(modified.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64)
}

fn serve(stream: impl Read + Write, root: &Path, seen: &Seen, behaviour: &Behaviour) {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() || request_line.is_empty() {
        return;
    }
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() {
            return;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(": ") {
            headers.insert(name.to_ascii_lowercase(), value.to_owned());
        }
    }
    let length: usize = headers
        .get("content-length")
        .map_or(0, |l| l.parse().unwrap());
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or_default().to_owned();
    let path = decode(parts.next().unwrap_or_default());
    let header = |name: &str| headers.get(name).cloned().unwrap_or_default();
    seen.lock().unwrap().push((
        method.clone(),
        path.clone(),
        header("depth"),
        header("range"),
        header("if-range"),
    ));
    let stream = reader.get_mut();
    let respond = |stream: &mut dyn Write, status: &str, extra: &str, body: &[u8]| {
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(body);
        let _ = stream.flush();
    };
    use base64_check::expected;
    if header("authorization") != expected() {
        respond(
            stream,
            "401 Unauthorized",
            "WWW-Authenticate: Basic realm=\"x\"\r\n",
            b"",
        );
        return;
    }
    let file = root.join(path.trim_start_matches('/'));
    match method.as_str() {
        "PROPFIND" => {
            let depth = header("depth");
            if depth == "infinity"
                && let Some(status) = behaviour.refuse_infinity
            {
                respond(stream, &format!("{status} No"), "", b"");
                return;
            }
            if !file.is_dir() {
                respond(stream, "404 Not Found", "", b"");
                return;
            }
            let recursive = depth == "infinity" && !behaviour.one_level;
            let mut xml = String::from(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><d:multistatus xmlns:d=\"DAV:\">",
            );
            let mut entries = vec![file.clone()];
            let mut i = 0;
            while i < entries.len() {
                let entry = entries[i].clone();
                let meta = fs::metadata(&entry).unwrap();
                let relative = entry
                    .strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned();
                let href = format!(
                    "{}/{}{}",
                    behaviour.named_below,
                    encode(&relative),
                    if meta.is_dir() { "/" } else { "" }
                );
                if meta.is_dir() {
                    xml += &format!(
                        "<d:response><d:href>{}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>",
                        href.replace('&', "&amp;")
                    );
                    if i == 0 || recursive {
                        let mut children: Vec<_> = fs::read_dir(&entry)
                            .unwrap()
                            .map(|e| e.unwrap().path())
                            .collect();
                        children.sort();
                        entries.extend(children);
                    }
                } else {
                    xml += &format!(
                        "<d:response><d:href>{}</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>{}</d:getcontentlength><d:getlastmodified>{}</d:getlastmodified></d:prop></d:propstat></d:response>",
                        href.replace('&', "&amp;"),
                        meta.len(),
                        date(meta.modified().unwrap())
                    );
                }
                i += 1;
            }
            xml += "</d:multistatus>";
            respond(
                stream,
                "207 Multi-Status",
                "Content-Type: application/xml\r\n",
                xml.as_bytes(),
            );
        }
        "GET" => {
            if behaviour.gone {
                return;
            }
            let Ok(data) = fs::read(&file) else {
                respond(stream, "404 Not Found", "", b"");
                return;
            };
            let modified = date(fs::metadata(&file).unwrap().modified().unwrap());
            let range = header("range");
            let if_range = header("if-range");
            let from: Option<usize> = range
                .strip_prefix("bytes=")
                .and_then(|r| r.strip_suffix('-'))
                .and_then(|n| n.parse().ok())
                .filter(|_| if_range.is_empty() || if_range == modified)
                .map(|from| if behaviour.range_from_start { 0 } else { from });
            let (status, extra, body) = match from {
                Some(from) => (
                    "206 Partial Content",
                    format!(
                        "Content-Range: bytes {from}-{}/{}\r\n",
                        data.len() - 1,
                        data.len()
                    ),
                    &data[from..],
                ),
                None => ("200 OK", String::new(), &data[..]),
            };
            let cut = if behaviour.always_break {
                behaviour.break_after.load(Ordering::SeqCst)
            } else {
                behaviour.break_after.swap(0, Ordering::SeqCst)
            } as usize;
            if cut > 0 && cut < body.len() {
                // Promise the whole body, send part of it, hang up.
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body[..cut]);
                let _ = stream.flush();
                return;
            }
            respond(stream, status, &extra, body);
        }
        _ => respond(stream, "405 Method Not Allowed", "", b""),
    }
}

mod base64_check {
    pub fn expected() -> String {
        use base64::Engine;
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!(
                "{}:{}",
                super::USER,
                super::PASSWORD
            ))
        )
    }
}

/// A file on the NAS with its date set (whole seconds, as WebDAV says).
fn put(root: &Path, path: &str, data: &[u8], modified_secs: u64) {
    let file = root.join("Music").join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, data).unwrap();
    let handle = fs::File::options().write(true).open(&file).unwrap();
    handle
        .set_modified(UNIX_EPOCH + Duration::from_secs(modified_secs))
        .unwrap();
}

/// 2026-12-03 10:00:00 UTC: a one-digit day.
const DEC_3: u64 = 1_796_292_000;

fn data(n: usize, seed: u8) -> Vec<u8> {
    (0..n)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

struct Here {
    dir: tempfile::TempDir,
    record: PathBuf,
}

impl Here {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("music")).unwrap();
        let record = dir.path().join("data/nas-pulled.json");
        Self { dir, record }
    }

    fn music(&self) -> PathBuf {
        self.dir.path().join("music")
    }

    /// Where removed files go: the app's trash stands in.
    fn trash(&self) -> PathBuf {
        self.dir.path().join("trash")
    }

    /// What's in the trash, in the order it came.
    fn trashed(&self) -> Vec<Vec<u8>> {
        let mut names: Vec<_> = fs::read_dir(self.trash())
            .map(|entries| entries.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        names.sort();
        names.iter().map(|path| fs::read(path).unwrap()).collect()
    }

    fn target(&self) -> FolderTarget {
        let trash = self.trash();
        FolderTarget::with_remover(self.music(), move |path| {
            fs::create_dir_all(&trash)?;
            let n = fs::read_dir(&trash)?.count();
            fs::rename(path, trash.join(format!("{n:03}")))
        })
    }

    fn puller(&self, nas: &StandIn, certificates: &str) -> Puller {
        let dav = WebDav::new(&nas.address, USER, PASSWORD, certificates).unwrap();
        let mut puller = Puller::new(
            Box::new(DavLibrary::new(dav, "Music")),
            Box::new(self.target()),
            PulledFiles::new(self.record.clone(), &self.music()),
            Arc::new(AtomicBool::new(false)),
        );
        // Temporary folders share the disk with everything else.
        puller.reserve = 0;
        puller
    }
}

fn pull(puller: &Puller) -> jewelcase_nas::PullResult {
    let plan = puller.plan().unwrap();
    puller.run(&plan, &mut |_| {}).unwrap()
}

#[test]
fn the_whole_library_is_pulled_once() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "AC & DC/01 100% Ü.flac", &data(70_000, 1), DEC_3);
    put(&nas.root, "B/cover.jpg", &data(500, 2), DEC_3);
    put(&nas.root, ".hidden/x.flac", b"no", DEC_3);
    let here = Here::new();
    let puller = here.puller(&nas, "");
    let plan = puller.plan().unwrap();
    assert_eq!(plan.download.len(), 2);
    assert_eq!(plan.bytes(), 70_500);
    let result = puller.run(&plan, &mut |_| {}).unwrap();
    assert_eq!(result.downloaded, 2);
    assert!(result.failed.is_empty());
    assert_eq!(
        fs::read(here.music().join("AC & DC/01 100% Ü.flac")).unwrap(),
        data(70_000, 1)
    );
    assert_eq!(
        fs::read(here.music().join("B/cover.jpg")).unwrap(),
        data(500, 2)
    );
    assert!(!here.music().join(".hidden").exists());
    // One listing of the whole tree.
    let propfinds: Vec<_> = nas
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.0 == "PROPFIND")
        .map(|s| s.2.clone())
        .collect();
    assert_eq!(propfinds, ["infinity"]);
    // Nothing more to do; a tag change (size and date) comes again.
    assert!(puller.plan().unwrap().nothing_to_do());
    put(&nas.root, "B/cover.jpg", &data(600, 3), DEC_3 + 60);
    let plan = puller.plan().unwrap();
    assert_eq!(plan.download.len(), 1);
    assert_eq!(plan.up_to_date, 1);
    puller.run(&plan, &mut |_| {}).unwrap();
    assert_eq!(
        fs::read(here.music().join("B/cover.jpg")).unwrap(),
        data(600, 3)
    );
}

#[test]
fn a_server_refusing_depth_infinity_is_walked_a_level_at_a_time() {
    for behaviour in [
        Behaviour {
            refuse_infinity: Some(403),
            ..Default::default()
        },
        Behaviour {
            one_level: true,
            ..Default::default()
        },
    ] {
        let nas = stand_in(behaviour, false);
        put(&nas.root, "A/X/1.flac", b"one", DEC_3);
        put(&nas.root, "B/2.flac", b"two", DEC_3);
        let here = Here::new();
        let result = pull(&here.puller(&nas, ""));
        assert_eq!(result.downloaded, 2);
        assert_eq!(fs::read(here.music().join("A/X/1.flac")).unwrap(), b"one");
        let depths: Vec<_> = nas
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.0 == "PROPFIND")
            .map(|s| s.2.clone())
            .collect();
        assert_eq!(depths[0], "infinity");
        assert!(depths[1..].iter().all(|d| d == "1"), "{depths:?}");
        assert_eq!(depths.len(), 5); // Music, A, B, A/X
    }
}

#[test]
fn a_wrong_password_is_refused() {
    let nas = stand_in(Behaviour::default(), false);
    let dav = WebDav::new(&nas.address, USER, "wrong", "").unwrap();
    assert_eq!(dav.check("Music"), Err(DavError::Login));
    let dav = WebDav::new(&nas.address, USER, PASSWORD, "").unwrap();
    assert_eq!(dav.check("Music"), Ok(()));
    assert!(matches!(dav.check("Nope"), Err(DavError::NotFound(_))));
}

/// A proxy names another folder than the one asked for: no reason to offer
/// every copy as gone.
#[test]
fn an_answer_about_another_folder_is_refused() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "A/1.flac", &data(500, 1), DEC_3);
    let here = Here::new();
    pull(&here.puller(&nas, ""));
    let rewriting = stand_in(
        Behaviour {
            named_below: "/dav",
            ..Default::default()
        },
        false,
    );
    put(&rewriting.root, "A/1.flac", &data(500, 1), DEC_3);
    let plan = here.puller(&rewriting, "").plan();
    assert!(
        matches!(plan, Err(PullError::Nas(DavError::Answer(_)))),
        "{plan:?}"
    );
}

/// The NAS's disk isn't mounted: its music folder is there, but empty.
#[test]
fn an_empty_music_folder_is_no_reason_to_remove_copies() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "A/1.flac", &data(500, 1), DEC_3);
    let here = Here::new();
    let puller = here.puller(&nas, "");
    pull(&puller);
    fs::remove_dir_all(nas.root.join("Music/A")).unwrap();
    assert_eq!(
        puller.plan(),
        Err(PullError::Nas(DavError::Empty("/Music".into())))
    );
}

#[test]
fn a_broken_download_resumes_with_range_and_a_fixed_form_if_range() {
    let behaviour = Behaviour::default();
    behaviour.break_after.store(30_000, Ordering::SeqCst);
    let nas = stand_in(behaviour, false);
    put(&nas.root, "A/big.flac", &data(100_000, 7), DEC_3);
    let here = Here::new();
    let puller = here.puller(&nas, "");
    let result = pull(&puller);
    assert_eq!(result.failed.len(), 1);
    assert!(!here.music().join("A/big.flac").exists());
    let part = fs::metadata(here.music().join("A/.jcpull-big.flac"))
        .unwrap()
        .len();
    assert_eq!(part, 30_000);
    // The next pull asks for the rest only, with the date as the NAS wrote it.
    let result = pull(&puller);
    assert!(result.failed.is_empty(), "{:?}", result.failed);
    assert_eq!(
        fs::read(here.music().join("A/big.flac")).unwrap(),
        data(100_000, 7)
    );
    assert!(!here.music().join("A/.jcpull-big.flac").exists());
    let gets: Vec<_> = nas
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.0 == "GET")
        .cloned()
        .collect();
    assert_eq!(gets.len(), 2);
    assert_eq!(gets[1].3, "bytes=30000-");
    assert_eq!(gets[1].4, "Thu, 03 Dec 2026 10:00:00 GMT");
}

/// A 206 that doesn't start where it was asked to: from the start, it's
/// the whole file; the part isn't added to.
#[test]
fn a_range_answered_from_the_start_is_the_whole_file() {
    let behaviour = Behaviour {
        range_from_start: true,
        ..Behaviour::default()
    };
    behaviour.break_after.store(30_000, Ordering::SeqCst);
    let nas = stand_in(behaviour, false);
    put(&nas.root, "A/big.flac", &data(100_000, 7), DEC_3);
    let here = Here::new();
    let puller = here.puller(&nas, "");
    assert_eq!(pull(&puller).failed.len(), 1);
    let result = pull(&puller);
    assert!(result.failed.is_empty(), "{:?}", result.failed);
    assert_eq!(
        fs::read(here.music().join("A/big.flac")).unwrap(),
        data(100_000, 7)
    );
}

#[test]
fn a_part_of_an_older_version_starts_over() {
    let behaviour = Behaviour::default();
    behaviour.break_after.store(10_000, Ordering::SeqCst);
    let nas = stand_in(behaviour, false);
    put(&nas.root, "a.flac", &data(50_000, 1), DEC_3);
    let here = Here::new();
    let puller = here.puller(&nas, "");
    pull(&puller);
    assert_eq!(
        fs::metadata(here.music().join(".jcpull-a.flac"))
            .unwrap()
            .len(),
        10_000
    );
    // Changed on the NAS (lyrics added) before the pull went on.
    put(&nas.root, "a.flac", &data(60_000, 9), DEC_3 + 3600);
    let result = pull(&puller);
    assert!(result.failed.is_empty());
    assert_eq!(
        fs::read(here.music().join("a.flac")).unwrap(),
        data(60_000, 9)
    );
    let last_get = nas
        .seen
        .lock()
        .unwrap()
        .iter()
        .rfind(|s| s.0 == "GET")
        .cloned()
        .unwrap();
    assert_eq!(last_get.3, "", "no Range for a part of another version");
}

/// The same, with the NAS gone before the new version's first byte: what's
/// there of the old one mustn't pass for the new one's start.
#[test]
fn a_part_of_an_older_version_is_emptied_before_the_nas_is_asked() {
    let old = Behaviour::default();
    old.break_after.store(10_000, Ordering::SeqCst);
    let old = stand_in(old, false);
    put(&old.root, "a.flac", &data(50_000, 1), DEC_3);
    let here = Here::new();
    pull(&here.puller(&old, ""));
    let gone = Behaviour {
        gone: true,
        ..Default::default()
    };
    for behaviour in [gone, Behaviour::default()] {
        let nas = stand_in(behaviour, false);
        put(&nas.root, "a.flac", &data(50_000, 9), DEC_3 + 3600);
        pull(&here.puller(&nas, ""));
    }
    assert_eq!(
        fs::read(here.music().join("a.flac")).unwrap(),
        data(50_000, 9)
    );
}

#[test]
fn a_part_of_a_file_gone_from_the_nas_is_removed() {
    let behaviour = Behaviour::default();
    behaviour.break_after.store(10_000, Ordering::SeqCst);
    let nas = stand_in(behaviour, false);
    put(&nas.root, "A/a.flac", &data(50_000, 1), DEC_3);
    let here = Here::new();
    let puller = here.puller(&nas, "");
    assert_eq!(pull(&puller).failed.len(), 1);
    assert!(here.music().join("A/.jcpull-a.flac").exists());
    // Renamed on the NAS before the pull went on.
    fs::remove_dir_all(nas.root.join("Music/A")).unwrap();
    put(&nas.root, "B/a.flac", &data(50_000, 1), DEC_3);
    assert!(pull(&puller).failed.is_empty());
    assert!(here.music().join("B/a.flac").exists());
    assert!(!here.music().join("A").exists());
}

#[test]
fn without_room_nothing_is_written() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "a.flac", &data(1000, 1), DEC_3);
    let here = Here::new();
    let mut puller = here.puller(&nas, "");
    puller.reserve = u64::MAX / 2;
    let plan = puller.plan().unwrap();
    assert!(matches!(
        puller.run(&plan, &mut |_| {}),
        Err(PullError::NoRoom { .. })
    ));
    assert_eq!(fs::read_dir(here.music()).unwrap().count(), 0);
    assert!(!nas.seen.lock().unwrap().iter().any(|s| s.0 == "GET"));
    // Copied by hand meanwhile: counting it as pulled needs no room.
    fs::write(here.music().join("a.flac"), data(1000, 1)).unwrap();
    let plan = puller.plan().unwrap();
    assert_eq!(puller.run(&plan, &mut |_| {}).unwrap().adopted, 1);
}

#[test]
fn a_copy_made_by_hand_is_adopted_and_only_own_copies_are_removed() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "hand.flac", &data(800, 1), DEC_3);
    put(&nas.root, "pulled.flac", &data(900, 2), DEC_3);
    let here = Here::new();
    fs::write(here.music().join("hand.flac"), data(800, 1)).unwrap();
    fs::write(here.music().join("mine.flac"), b"not the NAS's").unwrap();
    let puller = here.puller(&nas, "");
    let plan = puller.plan().unwrap();
    assert_eq!(plan.adopt.len(), 1);
    assert_eq!(plan.download.len(), 1);
    let result = puller.run(&plan, &mut |_| {}).unwrap();
    assert_eq!((result.downloaded, result.adopted), (1, 1));
    let gets: Vec<_> = nas
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.0 == "GET")
        .map(|s| s.1.clone())
        .collect();
    assert_eq!(gets, ["/Music/pulled.flac"]);
    // Both gone from the NAS: both were the pull's (one adopted); mine.flac never was.
    fs::remove_file(nas.root.join("Music/hand.flac")).unwrap();
    fs::remove_file(nas.root.join("Music/pulled.flac")).unwrap();
    put(&nas.root, "other.flac", b"x", DEC_3);
    let plan = puller.plan().unwrap();
    assert_eq!(plan.gone, ["hand.flac", "pulled.flac"]);
    let failed = puller
        .remove_gone(&[plan.gone.clone(), vec!["mine.flac".to_owned()]].concat())
        .unwrap();
    assert!(failed.is_empty());
    assert!(!here.music().join("pulled.flac").exists());
    assert!(!here.music().join("hand.flac").exists());
    assert!(here.music().join("mine.flac").exists());
    assert!(puller.plan().unwrap().gone.is_empty());
}

/// A file here that the pull didn't write, or its own copy changed here
/// since (lyrics embedded, tags edited), goes to the trash before the NAS's
/// version takes its place; the pull's own unchanged copy is just replaced.
#[test]
fn a_file_changed_here_goes_to_the_trash_before_it_is_replaced() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "hand.flac", &data(800, 1), DEC_3);
    put(&nas.root, "edited.flac", &data(900, 2), DEC_3);
    put(&nas.root, "plain.flac", &data(700, 3), DEC_3);
    let here = Here::new();
    // Copied by hand, another version: not adopted.
    fs::write(here.music().join("hand.flac"), b"my own version").unwrap();
    let puller = here.puller(&nas, "");
    let result = pull(&puller);
    assert_eq!(result.downloaded, 3);
    assert_eq!(
        fs::read(here.music().join("hand.flac")).unwrap(),
        data(800, 1)
    );
    assert_eq!(here.trashed(), [b"my own version".to_vec()]);
    // The NAS's date: a copy made by hand later is adopted by the same rule.
    let modified = fs::metadata(here.music().join("plain.flac"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(modified, UNIX_EPOCH + Duration::from_secs(DEC_3));

    // Changed here: it stays while the NAS's file is the one pulled.
    fs::write(here.music().join("edited.flac"), b"with lyrics from here").unwrap();
    let plan = puller.plan().unwrap();
    assert!(plan.nothing_to_do(), "{plan:?}");
    assert_eq!(
        fs::read(here.music().join("edited.flac")).unwrap(),
        b"with lyrics from here"
    );
    // Once the NAS's file changes, it goes to the trash and is replaced.
    put(&nas.root, "edited.flac", &data(950, 4), DEC_3 + 60);
    put(&nas.root, "plain.flac", &data(750, 5), DEC_3 + 60);
    let result = pull(&puller);
    assert_eq!(result.downloaded, 2);
    assert_eq!(
        fs::read(here.music().join("edited.flac")).unwrap(),
        data(950, 4)
    );
    assert_eq!(
        fs::read(here.music().join("plain.flac")).unwrap(),
        data(750, 5)
    );
    assert_eq!(
        here.trashed(),
        [
            b"my own version".to_vec(),
            b"with lyrics from here".to_vec()
        ]
    );
}

/// An artist's folder moved to another disk, with a symlink in its place:
/// the pull stays out of it.
#[test]
fn a_symlinked_folder_is_left_alone() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "Artist/a.flac", &data(800, 1), DEC_3);
    put(&nas.root, "Artists/b.flac", &data(800, 2), DEC_3);
    let here = Here::new();
    let elsewhere = here.dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("a.flac"), b"my own version").unwrap();
    std::os::unix::fs::symlink(&elsewhere, here.music().join("Artist")).unwrap();
    let puller = here.puller(&nas, "");
    let result = pull(&puller);
    assert_eq!((result.downloaded, result.failed.len()), (1, 0));
    assert!(here.music().join("Artists/b.flac").exists());
    assert_eq!(
        fs::read(elsewhere.join("a.flac")).unwrap(),
        b"my own version"
    );
    assert!(here.trashed().is_empty());
    assert!(puller.plan().unwrap().nothing_to_do());
    // The link made only after the plan: not followed either.
    put(&nas.root, "New/c.flac", &data(800, 3), DEC_3);
    let plan = puller.plan().unwrap();
    std::os::unix::fs::symlink(&elsewhere, here.music().join("New")).unwrap();
    let result = puller.run(&plan, &mut |_| {}).unwrap();
    assert_eq!(result.failed.len(), 1);
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 1);
}

/// A tag editor may keep a file's date, and new tags fit into a FLAC's
/// padding: size and date say nothing then.
#[test]
fn a_copy_edited_with_its_date_kept_goes_to_the_trash_too() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "a.flac", &data(900, 1), DEC_3);
    let here = Here::new();
    let puller = here.puller(&nas, "");
    pull(&puller);
    let copy = here.music().join("a.flac");
    let before = fs::metadata(&copy).unwrap().modified().unwrap();
    fs::write(&copy, data(900, 2)).unwrap();
    let file = fs::File::options().write(true).open(&copy).unwrap();
    file.set_modified(before).unwrap();
    put(&nas.root, "a.flac", &data(950, 3), DEC_3 + 60);
    assert_eq!(pull(&puller).downloaded, 1);
    assert_eq!(fs::read(&copy).unwrap(), data(950, 3));
    assert_eq!(here.trashed(), [data(900, 2)]);
}

/// Records from before the change time was kept: not known to be unchanged.
#[test]
fn a_copy_from_an_older_record_goes_to_the_trash() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "a.flac", &data(900, 1), DEC_3);
    let here = Here::new();
    let puller = here.puller(&nas, "");
    pull(&puller);
    let record = PulledFiles::new(here.record.clone(), &here.music());
    let mut old = record.load();
    old.files.get_mut("a.flac").unwrap().changed = None;
    record.save(&old).unwrap();
    assert!(puller.plan().unwrap().nothing_to_do());
    put(&nas.root, "a.flac", &data(950, 3), DEC_3 + 60);
    pull(&puller);
    assert_eq!(here.trashed(), [data(900, 1)]);
}

/// Without a trash (a disk that has none), a file here isn't replaced.
#[test]
fn a_file_that_cant_go_to_the_trash_stays() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "hand.flac", &data(800, 1), DEC_3);
    let here = Here::new();
    fs::write(here.music().join("hand.flac"), b"my own version").unwrap();
    let dav = WebDav::new(&nas.address, USER, PASSWORD, "").unwrap();
    let mut puller = Puller::new(
        Box::new(DavLibrary::new(dav, "Music")),
        Box::new(FolderTarget::with_remover(here.music(), |_| {
            Err(std::io::Error::other("no trash here"))
        })),
        PulledFiles::new(here.record.clone(), &here.music()),
        Arc::new(AtomicBool::new(false)),
    );
    puller.reserve = 0;
    let result = pull(&puller);
    assert_eq!(result.downloaded, 0);
    assert_eq!(result.failed.len(), 1);
    assert!(
        result.failed[0].1.contains("no trash here"),
        "{:?}",
        result.failed
    );
    assert_eq!(
        fs::read(here.music().join("hand.flac")).unwrap(),
        b"my own version"
    );
    // Tried again at the next pull, but not downloaded again.
    assert_eq!(pull(&puller).failed.len(), 1);
    let gets = nas.seen.lock().unwrap();
    assert_eq!(gets.iter().filter(|s| s.0 == "GET").count(), 1);
}

/// The disk with the music folder is missing: nothing is copied below its
/// mount point before the user agrees.
#[test]
fn an_empty_music_folder_here_is_asked_about() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "A/a.flac", b"one", DEC_3);
    let here = Here::new();
    // Empty before the first pull: nothing to ask.
    assert_eq!(pull(&here.puller(&nas, "")).downloaded, 1);
    fs::remove_dir_all(here.music()).unwrap();
    fs::create_dir(here.music()).unwrap();
    let mut puller = here.puller(&nas, "");
    assert_eq!(puller.plan().unwrap_err(), PullError::EmptyHere(1));
    puller.refill = true;
    assert_eq!(pull(&puller).downloaded, 1);
}

/// Folders left out aren't asked for, and what was pulled from them before
/// is neither offered for removal nor kept up to date.
#[test]
fn folders_left_out_are_passed_over() {
    for refuse_infinity in [None, Some(403)] {
        let nas = stand_in(
            Behaviour {
                refuse_infinity,
                ..Behaviour::default()
            },
            false,
        );
        put(&nas.root, "Pop/a.flac", b"one", DEC_3);
        put(&nas.root, "Talk/Old/b.flac", b"two", DEC_3);
        put(&nas.root, "Talk/New/c.flac", b"three", DEC_3);
        put(&nas.root, "Talk/Newer/d.flac", b"four", DEC_3);
        let here = Here::new();
        assert_eq!(pull(&here.puller(&nas, "")).downloaded, 4);

        put(&nas.root, "Talk/New/c.flac", b"three, new", DEC_3 + 60);
        fs::remove_file(nas.root.join("Music/Talk/New").join("c.flac")).unwrap();
        put(&nas.root, "Talk/New/e.flac", b"five", DEC_3);
        nas.seen.lock().unwrap().clear();
        let mut puller = here.puller(&nas, "");
        puller.left_out = vec!["Talk/New".to_owned()];
        let plan = puller.plan().unwrap();
        assert_eq!((plan.up_to_date, plan.nothing_to_do()), (3, true));
        assert!(plan.gone.is_empty());
        if refuse_infinity.is_some() {
            let seen = nas.seen.lock().unwrap();
            assert!(seen.iter().all(|s| !s.1.contains("/Talk/New/")), "{seen:?}");
        }
        // Taken in again: what changed meanwhile comes.
        let plan = here.puller(&nas, "").plan().unwrap();
        assert_eq!((plan.download.len(), plan.gone.len()), (1, 1));
    }
}

#[test]
fn the_nas_s_folders_are_listed_one_level_at_a_time() {
    let nas = stand_in(Behaviour::default(), false);
    for path in ["b/x/1.flac", "A/2.flac", ".hidden/3.flac", "c.flac"] {
        put(&nas.root, path, b"x", DEC_3);
    }
    let dav = WebDav::new(&nas.address, USER, PASSWORD, "").unwrap();
    let webdav = DavLibrary::new(dav, "Music");
    let mounted = MountedLibrary::new(nas.root.join("Music"));
    let both: [&dyn RemoteLibrary; 2] = [&webdav, &mounted];
    for library in both {
        assert_eq!(library.folders("").unwrap(), ["A", "b"]);
        assert_eq!(library.folders("b").unwrap(), ["x"]);
        assert!(library.folders("b/x").unwrap().is_empty());
    }
}

/// A memory card with FAT: names it refuses, and folders that differ only in
/// case, come once, and stay the NAS's files later on.
#[test]
fn names_fat_cant_store_are_known_again() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "A/Live: Seoul/Who?.flac", b"one", DEC_3);
    put(&nas.root, "TWICE/a.flac", b"two", DEC_3);
    put(&nas.root, "Twice/b.flac", b"three", DEC_3);
    let here = Here::new();
    let puller = || {
        let mut target = here.target();
        target.fat = true;
        let dav = WebDav::new(&nas.address, USER, PASSWORD, "").unwrap();
        let mut puller = Puller::new(
            Box::new(DavLibrary::new(dav, "Music")),
            Box::new(target),
            PulledFiles::new(here.record.clone(), &here.music()),
            Arc::new(AtomicBool::new(false)),
        );
        puller.reserve = 0;
        puller
    };
    let result = pull(&puller());
    assert_eq!((result.downloaded, result.failed.len()), (3, 0));
    let read = |path: &str| fs::read(here.music().join(path)).unwrap();
    assert_eq!(read("A/Live_ Seoul/Who_.flac"), b"one");
    assert_eq!(read("TWICE/b.flac"), b"three");
    let plan = puller().plan().unwrap();
    assert_eq!((plan.up_to_date, plan.nothing_to_do()), (3, true));

    // A file that would get the same name comes beside it, not in its place.
    put(&nas.root, "A/Live: Seoul/Who:.flac", b"four", DEC_3);
    let plan = puller().plan().unwrap();
    assert_eq!((plan.up_to_date, plan.download.len()), (3, 1));
    assert_eq!(pull(&puller()).downloaded, 1);
    assert_eq!(read("A/Live_ Seoul/Who_.flac"), b"one");
    assert_eq!(read("A/Live_ Seoul/Who_ (2).flac"), b"four");

    // Changed on the NAS: replaced here. Gone there: offered for removal.
    put(
        &nas.root,
        "A/Live: Seoul/Who?.flac",
        b"one, new",
        DEC_3 + 60,
    );
    fs::remove_file(nas.root.join("Music/A/Live: Seoul/Who:.flac")).unwrap();
    let plan = puller().plan().unwrap();
    assert_eq!(plan.gone, ["A/Live_ Seoul/Who_ (2).flac"]);
    assert_eq!(pull(&puller()).downloaded, 1);
    assert_eq!(read("A/Live_ Seoul/Who_.flac"), b"one, new");
}

/// FAT rounds dates down to two seconds: a copy made by hand isn't older.
#[test]
fn a_copy_made_by_hand_is_adopted_from_fat_too() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "a.flac", b"one", DEC_3 + 1);
    let here = Here::new();
    let copy = here.music().join("a.flac");
    fs::write(&copy, b"one").unwrap();
    let file = fs::File::options().write(true).open(&copy).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(DEC_3))
        .unwrap();
    let plan = |fat: bool| {
        let mut target = here.target();
        target.fat = fat;
        let dav = WebDav::new(&nas.address, USER, PASSWORD, "").unwrap();
        Puller::new(
            Box::new(DavLibrary::new(dav, "Music")),
            Box::new(target),
            PulledFiles::new(here.record.clone(), &here.music()),
            Arc::new(AtomicBool::new(false)),
        )
        .plan()
        .unwrap()
    };
    assert_eq!(plan(true).adopt.len(), 1);
    assert_eq!(plan(false).download.len(), 1);
}

#[test]
fn https_with_the_servers_own_authority() {
    let nas = stand_in(Behaviour::default(), true);
    put(&nas.root, "a.flac", b"tls", DEC_3);
    let dav = WebDav::new(&nas.address, USER, PASSWORD, "").unwrap();
    assert!(
        matches!(dav.check("Music"), Err(DavError::Certificate(_))),
        "{:?}",
        dav.check("Music")
    );
    let authority = include_str!("../../tools/testdata/test-authority.crt");
    let here = Here::new();
    let result = pull(&here.puller(&nas, authority));
    assert_eq!(result.downloaded, 1);
    assert_eq!(fs::read(here.music().join("a.flac")).unwrap(), b"tls");
}

#[test]
fn the_mounted_share_is_copied_the_same_way() {
    let nas = tempfile::tempdir().unwrap();
    fs::create_dir_all(nas.path().join("Music/A")).unwrap();
    fs::write(nas.path().join("Music/A/1.flac"), data(5000, 4)).unwrap();
    let here = Here::new();
    let puller = Puller::new(
        Box::new(MountedLibrary::new(nas.path().join("Music"))),
        Box::new(FolderTarget::new(here.music())),
        PulledFiles::new(here.record.clone(), &here.music()),
        Arc::new(AtomicBool::new(false)),
    );
    let mut puller = puller;
    puller.reserve = 0;
    let result = pull(&puller);
    assert_eq!(result.downloaded, 1);
    assert_eq!(
        fs::read(here.music().join("A/1.flac")).unwrap(),
        data(5000, 4)
    );
    assert!(puller.plan().unwrap().nothing_to_do());
}

/// The share is there, its music folder isn't (a disk of its own, renamed):
/// the share's other files aren't the music.
#[test]
fn a_share_without_its_music_folder_isnt_pulled() {
    let share = tempfile::tempdir().unwrap();
    for name in ["Music/A/1.flac", "Photos/2.jpg"] {
        let file = share.path().join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data(500, 1)).unwrap();
    }
    let here = Here::new();
    let puller = |folder: &Path, missing: Option<PathBuf>| {
        let mut puller = Puller::new(
            Box::new(MountedLibrary::new(folder.to_path_buf())),
            Box::new(here.target()),
            PulledFiles::new(here.record.clone(), &here.music()),
            Arc::new(AtomicBool::new(false)),
        );
        puller.reserve = 0;
        puller.missing = missing;
        puller
    };
    let music = share.path().join("Music");
    pull(&puller(&music, None));
    fs::remove_dir_all(&music).unwrap();
    assert_eq!(
        puller(share.path(), Some(music.clone())).plan(),
        Err(PullError::NoMusicFolder(music.clone()))
    );
    // Nothing pulled yet: the folder chosen may well be the music.
    fs::remove_file(&here.record).unwrap();
    let plan = puller(share.path(), Some(music)).plan().unwrap();
    assert_eq!(plan.download.len(), 1);
}

/// A folder of the mounted share that can't be read is not a deleted one.
#[test]
fn an_unreadable_folder_of_the_share_isnt_gone() {
    use std::os::unix::fs::PermissionsExt;
    let share = tempfile::tempdir().unwrap();
    for name in ["A/1.flac", "B/2.flac"] {
        let file = share.path().join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data(500, 1)).unwrap();
    }
    let here = Here::new();
    let mut puller = Puller::new(
        Box::new(MountedLibrary::new(share.path().to_path_buf())),
        Box::new(here.target()),
        PulledFiles::new(here.record.clone(), &here.music()),
        Arc::new(AtomicBool::new(false)),
    );
    puller.reserve = 0;
    pull(&puller);
    let folder = share.path().join("B");
    // Not to be opened; and to be listed, but not its files looked at.
    for mode in [0o000, 0o444] {
        fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
        let plan = puller.plan();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        let plan = plan.unwrap();
        assert_eq!(plan.gone, Vec::<String>::new());
        assert_eq!(plan.forget, Vec::<String>::new());
    }
}

/// Nor is an unfinished download from there one that isn't wanted.
#[test]
fn an_unreadable_folder_of_the_share_keeps_its_parts() {
    use std::os::unix::fs::PermissionsExt;
    let share = tempfile::tempdir().unwrap();
    let folder = share.path().join("B");
    fs::create_dir_all(&folder).unwrap();
    fs::write(share.path().join("a.flac"), data(500, 1)).unwrap();
    fs::write(folder.join("b.flac"), data(300_000, 2)).unwrap();
    let here = Here::new();
    let stop = Arc::new(AtomicBool::new(false));
    let mut puller = Puller::new(
        Box::new(MountedLibrary::new(share.path().to_path_buf())),
        Box::new(here.target()),
        PulledFiles::new(here.record.clone(), &here.music()),
        stop.clone(),
    );
    puller.reserve = 0;
    let plan = puller.plan().unwrap();
    let stopped = puller.run(&plan, &mut |p| {
        let current = p.current.as_deref();
        if p.done_bytes > 500 && current == Some("B/b.flac") {
            stop.store(true, Ordering::SeqCst);
        }
    });
    assert_eq!(stopped, Err(PullError::Stopped));
    stop.store(false, Ordering::SeqCst);
    let part = here.music().join("B/.jcpull-b.flac");
    assert!(part.exists());

    fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
    // Root (as in a CI container) reads it anyway; that case is left out.
    let can_lock = fs::read_dir(&folder).is_err();
    let plan = puller.plan();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    if can_lock {
        puller.run(&plan.unwrap(), &mut |_| {}).unwrap();
        assert!(part.exists());
    }

    // Left out by the user: not wanted any more.
    puller.left_out = vec!["B".to_owned()];
    pull(&puller);
    assert!(!part.exists());
}

#[test]
fn a_stopped_pull_keeps_its_part() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "a.flac", &data(300_000, 1), DEC_3);
    let here = Here::new();
    let stop = Arc::new(AtomicBool::new(false));
    let dav = WebDav::new(&nas.address, USER, PASSWORD, "").unwrap();
    let mut puller = Puller::new(
        Box::new(DavLibrary::new(dav, "Music")),
        Box::new(FolderTarget::new(here.music())),
        PulledFiles::new(here.record.clone(), &here.music()),
        stop.clone(),
    );
    puller.reserve = 0;
    let plan = puller.plan().unwrap();
    let result = puller.run(&plan, &mut |p| {
        if p.done_bytes > 0 {
            stop.store(true, Ordering::SeqCst);
        }
    });
    assert_eq!(result, Err(PullError::Stopped));
    assert!(!here.music().join("a.flac").exists());
    assert!(here.music().join(".jcpull-a.flac").exists());
}

#[test]
fn a_record_of_another_folder_counts_as_none() {
    let nas = stand_in(Behaviour::default(), false);
    put(&nas.root, "a.flac", b"aaa", DEC_3);
    let here = Here::new();
    pull(&here.puller(&nas, ""));
    // The music folder changed: the old copies are never offered as gone.
    let other = here.dir.path().join("other");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("b.flac"), b"b").unwrap();
    let record = PulledFiles::new(here.record.clone(), &other);
    assert!(record.load().files.is_empty());
    // Removing what an earlier check found gone, now in the other folder:
    // nothing to remove there, and the old folder's record stays.
    let dav = WebDav::new(&nas.address, USER, PASSWORD, "").unwrap();
    let puller = Puller::new(
        Box::new(DavLibrary::new(dav, "Music")),
        Box::new(FolderTarget::new(other)),
        record,
        Arc::new(AtomicBool::new(false)),
    );
    puller.remove_gone(&["a.flac".to_owned()]).unwrap();
    let old = PulledFiles::new(here.record.clone(), &here.music());
    assert_eq!(old.load().files.len(), 1);
}

/// The NAS stops answering: the pull ends instead of trying every file.
#[test]
fn a_nas_that_is_gone_ends_the_pull() {
    let nas = stand_in(
        Behaviour {
            gone: true,
            ..Default::default()
        },
        false,
    );
    for i in 0..10 {
        put(&nas.root, &format!("A/{i}.flac"), &data(500, 1), DEC_3);
    }
    let here = Here::new();
    let puller = here.puller(&nas, "");
    let plan = puller.plan().unwrap();
    let result = puller.run(&plan, &mut |_| {});
    assert!(
        matches!(result, Err(PullError::Nas(DavError::Unreachable(_)))),
        "{result:?}"
    );
    let tried: std::collections::HashSet<String> = nas
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.0 == "GET")
        .map(|s| s.1.clone())
        .collect();
    assert_eq!(tried.len(), 2);
}

/// Broken off while its bytes come, twice in a row: gone as well. One file
/// alone that breaks off is that file's.
#[test]
fn downloads_that_break_off_count_as_no_answer() {
    for (cut, files) in [(true, 2), (false, 10)] {
        let nas = stand_in(
            Behaviour {
                break_after: AtomicU64::new(100),
                always_break: cut,
                ..Default::default()
            },
            false,
        );
        for i in 0..10 {
            put(&nas.root, &format!("A/{i}.flac"), &data(500, 1), DEC_3);
        }
        let here = Here::new();
        let puller = here.puller(&nas, "");
        let result = puller.run(&puller.plan().unwrap(), &mut |_| {});
        let tried = nas
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.0 == "GET")
            .count();
        assert_eq!(tried, files);
        match result {
            Err(PullError::Nas(DavError::Unreachable(_))) => assert!(cut),
            Ok(result) => assert_eq!((cut, result.failed.len()), (false, 1)),
            other => panic!("{other:?}"),
        }
    }
}
