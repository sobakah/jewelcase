//! The NAS's files over WebDAV (HTTPS, Basic login; CONCEPT.md §6.5): the
//! listing (`PROPFIND`, the whole tree at once, or one level at a time where
//! the server refuses that) and downloads from an offset (`Range`, with
//! `If-Range` so a file changed meanwhile comes whole). Jewelcase Mobile's
//! `nas/WebDav.kt` does the same; the NAS side is an `rclone serve webdav`
//! behind Caddy (nas-services, `docs/jewelcase-mobile.md`).

use std::fmt;
use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::plan::is_below;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use quick_xml::events::Event;
use quick_xml::name::{Namespace, ResolveResult};
use ureq::tls::{RootCerts, TlsConfig};

/// A file or folder on the NAS, below the folder it was listed from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DavEntry {
    /// "Artist/Album/01 Song.flac", relative to the listed folder.
    pub path: String,
    pub folder: bool,
    pub size: u64,
    /// Last change, Unix ms (0 when the server doesn't say).
    pub modified: i64,
}

/// Why a call failed, in words for Preferences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DavError {
    /// Not an http(s) address.
    Address(String),
    /// No answer (name, network, the NAS down), or the answer broke off.
    Unreachable(String),
    /// The certificate isn't one this computer trusts.
    Certificate(String),
    /// 401.
    Login,
    /// 404: the folder or file.
    NotFound(String),
    /// The music folder is there, with nothing in it.
    Empty(String),
    /// Any other refusal.
    Refused(u16),
    /// An answer that isn't WebDAV.
    Answer(String),
}

impl DavError {
    /// The HTTP status of a refusal (0 for the others).
    pub fn status(&self) -> u16 {
        match self {
            Self::Login => 401,
            Self::NotFound(_) => 404,
            Self::Refused(status) => *status,
            _ => 0,
        }
    }
}

impl fmt::Display for DavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Address(address) => write!(f, "“{address}” isn't an https:// address"),
            Self::Unreachable(why) => write!(f, "the NAS doesn't answer: {why}"),
            Self::Certificate(why) => write!(f, "its certificate isn't trusted here: {why}"),
            Self::Login => write!(f, "the NAS doesn't accept the user and password"),
            Self::NotFound(path) => write!(f, "not found on the NAS: {path}"),
            Self::Empty(folder) => write!(f, "“{folder}” on the NAS has no files"),
            Self::Refused(403) => write!(f, "the NAS refused (403)"),
            Self::Refused(status) => write!(f, "the NAS answered {status}"),
            Self::Answer(why) => write!(f, "the NAS's answer isn't WebDAV: {why}"),
        }
    }
}

impl std::error::Error for DavError {}

impl From<DavError> for std::io::Error {
    fn from(err: DavError) -> Self {
        std::io::Error::other(err)
    }
}

/// A download's body: `partial` when it starts at the offset asked for.
pub struct Download {
    pub reader: Box<dyn Read + Send>,
    pub partial: bool,
}

/// How servers refuse `Depth: infinity`: 403 (RFC 4918's
/// `propfind-finite-depth`), 400, or not at all (405, 501).
const INFINITY_REFUSED: [u16; 4] = [400, 403, 405, 501];

const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/><d:getlastmodified/></d:prop></d:propfind>"#;

/// What a path segment keeps as it is: RFC 3986's unreserved characters.
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// One WebDAV server: its address and the login.
#[derive(Clone)]
pub struct WebDav {
    /// `https://nas.local:8447/`, always with the trailing slash.
    base: String,
    /// The base's path (`/`, or `/dav/`), as the hrefs start.
    base_path: String,
    authorization: String,
    agent: ureq::Agent,
}

impl fmt::Debug for WebDav {
    // Never the login: it may go to the log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebDav")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl WebDav {
    /// `address` like `https://nas.local:8447` (https:// is added when no
    /// scheme is given; plain http only for tests); `certificates`: PEM text
    /// of certificates to trust besides the system's.
    pub fn new(
        address: &str,
        user: &str,
        password: &str,
        certificates: &str,
    ) -> Result<Self, DavError> {
        let (base, base_path) = normalize(address)?;
        let mut roots = jewelcase_tools::lyrembed_server::system_certificates();
        roots.extend(jewelcase_tools::lyrembed_server::parse_certificates(
            certificates,
        ));
        let agent = ureq::Agent::config_builder()
            .user_agent(format!("Jewelcase/{}", env!("CARGO_PKG_VERSION")))
            .timeout_connect(Some(Duration::from_secs(15)))
            // A transfer goes on as long as bytes keep coming.
            .timeout_per_read(Some(Duration::from_secs(60)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .max_redirects(0)
            .allow_non_standard_methods(true)
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::Specific(Arc::new(roots)))
                    .build(),
            )
            .build()
            .into();
        Ok(Self {
            base,
            base_path,
            authorization: basic(user, password),
            agent,
        })
    }

    /// The URL of `path` below the address, each segment encoded.
    pub fn url(&self, path: &str) -> String {
        let mut url = self.base.clone();
        let segments: Vec<String> = segments(path)
            .map(|s| utf8_percent_encode(s, SEGMENT).to_string())
            .collect();
        url.push_str(&segments.join("/"));
        url
    }

    fn folder_url(&self, path: &str) -> String {
        let url = self.url(path);
        if url.ends_with('/') { url } else { url + "/" }
    }

    fn run(
        &self,
        request: ureq::http::Request<impl ureq::AsSendBody>,
    ) -> Result<ureq::http::Response<ureq::Body>, DavError> {
        let uri = request.uri().path().to_owned();
        let response = self.agent.run(request).map_err(transport_error)?;
        let status = response.status().as_u16();
        match status {
            200..=299 => Ok(response),
            401 => Err(DavError::Login),
            404 => Err(DavError::NotFound(decode(&uri))),
            _ => Err(DavError::Refused(status)),
        }
    }

    /// The folder's direct children (not the folder itself).
    pub fn list(&self, folder: &str) -> Result<Vec<DavEntry>, DavError> {
        self.propfind(folder, "1")
    }

    /// What's below `folder` (not the folder itself) to `depth`: `1`, or
    /// `infinity` (all of it).
    fn propfind(&self, folder: &str, depth: &str) -> Result<Vec<DavEntry>, DavError> {
        let url = self.folder_url(folder);
        let request = ureq::http::Request::builder()
            .method("PROPFIND")
            .uri(&url)
            .header("Authorization", &self.authorization)
            .header("Depth", depth)
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(PROPFIND_BODY)
            .map_err(|e| DavError::Address(e.to_string()))?;
        let mut response = self.run(request)?;
        let xml = response
            .body_mut()
            .with_config()
            .limit(256 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| DavError::Unreachable(e.to_string()))?;
        let prefix = decode(&format!("{}{}", self.base_path, folder_path(folder)));
        let entries = parse_multistatus(&xml)?;
        // An answer names the folder itself and what's below it. One about
        // another folder (a proxy that rewrites paths), or about nothing,
        // says nothing of this one: taken as an empty folder, it would make
        // every copy here look gone from the NAS.
        if entries.is_empty() {
            return Err(DavError::Answer("it names no files".into()));
        }
        if let Some((href, _)) = entries.iter().find(|(href, _)| {
            !format!("{}/", decode(href_path(href)).trim_end_matches('/')).starts_with(&prefix)
        }) {
            return Err(DavError::Answer(format!("it names {href}")));
        }
        Ok(entries
            .into_iter()
            .filter_map(|(href, entry)| {
                let path = decode(href_path(&href));
                let path = path.strip_prefix(&prefix)?.trim_matches('/').to_owned();
                (!path.is_empty()).then_some(DavEntry { path, ..entry })
            })
            .collect())
    }

    /// Every file below `folder`; names starting with a dot (and what's in
    /// such folders) are left out, as the library's scan does. One
    /// `Depth: infinity` request (rclone answers it with the whole tree); a
    /// server that refuses it, or answers only one level, is walked one
    /// level at a time, a request per folder. Folders `left_out` (below
    /// `folder`) are passed over.
    pub fn walk(&self, folder: &str, left_out: &[String]) -> Result<Vec<DavEntry>, DavError> {
        let all = match self.propfind(folder, "infinity") {
            Ok(all) => Some(all),
            Err(err) if INFINITY_REFUSED.contains(&err.status()) => None,
            Err(err) => return Err(err),
        };
        // An answer of one level only has folders but nothing below any of them.
        if let Some(all) = all
            && (!all.iter().any(|e| e.folder) || all.iter().any(|e| e.path.contains('/')))
        {
            return Ok(all
                .into_iter()
                .filter(|e| !e.folder && !e.path.split('/').any(|s| s.starts_with('.')))
                .filter(|e| !left_out.iter().any(|folder| is_below(&e.path, folder)))
                .collect());
        }
        self.walk_by_level(folder, left_out)
    }

    fn walk_by_level(&self, folder: &str, left_out: &[String]) -> Result<Vec<DavEntry>, DavError> {
        let mut files = Vec::new();
        let mut pending = std::collections::VecDeque::from([String::new()]);
        while let Some(below) = pending.pop_front() {
            let path = if below.is_empty() {
                folder.to_owned()
            } else {
                format!("{folder}/{below}")
            };
            for entry in self.list(&path)? {
                let name = entry.path.rsplit('/').next().unwrap_or_default();
                if name.starts_with('.') {
                    continue;
                }
                let relative = if below.is_empty() {
                    entry.path.clone()
                } else {
                    format!("{below}/{}", entry.path)
                };
                if entry.folder {
                    if !left_out.contains(&relative) {
                        pending.push_back(relative);
                    }
                } else {
                    files.push(DavEntry {
                        path: relative,
                        ..entry
                    });
                }
            }
        }
        Ok(files)
    }

    /// The folder exists and the login works.
    pub fn check(&self, folder: &str) -> Result<(), DavError> {
        self.list(folder).map(|_| ())
    }

    /// `path` from byte `from` on; `modified` (Unix ms) is the date the
    /// caller listed, so a file changed since comes whole (`partial` false)
    /// instead of a mix of two versions.
    pub fn download(&self, path: &str, from: u64, modified: i64) -> Result<Download, DavError> {
        let mut request = ureq::http::Request::builder()
            .method("GET")
            .uri(self.url(path))
            .header("Authorization", &self.authorization);
        if from > 0 {
            request = request.header("Range", format!("bytes={from}-"));
            if modified > 0 {
                request = request.header("If-Range", http_date(modified));
            }
        }
        let request = request
            .body(())
            .map_err(|e| DavError::Address(e.to_string()))?;
        let response = self.run(request)?;
        let partial = if response.status().as_u16() == 206 {
            // Where the bytes start: as asked, or from the file's start (the
            // whole file); anything else would mix into the part.
            let start = response
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok())
                .and_then(range_start);
            match start {
                Some(start) if start == from => from > 0,
                Some(0) => false,
                _ => {
                    return Err(DavError::Answer(format!(
                        "a range not from byte {from} for {path}"
                    )));
                }
            }
        } else {
            false
        };
        Ok(Download {
            reader: Box::new(Body(response.into_body().into_reader())),
            partial,
        })
    }
}

/// A download's bytes: a connection that breaks off is the NAS not
/// answering, as one that isn't made.
struct Body<R>(R);

impl<R: Read> Read for Body<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buffer).map_err(|err| match err.kind() {
            std::io::ErrorKind::Interrupted => err,
            _ => DavError::Unreachable(err.to_string()).into(),
        })
    }
}

/// The first byte of a `Content-Range: bytes 100-199/200`.
fn range_start(value: &str) -> Option<u64> {
    value
        .trim()
        .strip_prefix("bytes ")?
        .split_once('-')?
        .0
        .trim()
        .parse()
        .ok()
}

/// `https://host[:port][/path]/` and its path; https:// when no scheme is
/// given.
fn normalize(address: &str) -> Result<(String, String), DavError> {
    let trimmed = address.trim();
    let bad = || DavError::Address(trimmed.to_owned());
    if trimmed.is_empty() {
        return Err(bad());
    }
    let (scheme, rest) = trimmed.split_once("://").unwrap_or(("https", trimmed));
    if !matches!(scheme, "http" | "https") {
        return Err(bad());
    }
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if host.is_empty() || host.contains(['?', '#', ' ', '@']) || path.contains(['?', '#', ' ']) {
        return Err(bad());
    }
    let path = path.trim_matches('/');
    let base_path = if path.is_empty() {
        "/".to_owned()
    } else {
        format!("/{path}/")
    };
    Ok((format!("{scheme}://{host}{base_path}"), base_path))
}

fn segments(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|s| !s.is_empty())
}

/// `Music/Ab` → `Music/Ab/` (empty for the root), unencoded.
fn folder_path(folder: &str) -> String {
    segments(folder).map(|s| format!("{s}/")).collect()
}

fn decode(text: &str) -> String {
    percent_decode_str(text).decode_utf8_lossy().into_owned()
}

/// An href is a path, or a whole URL.
fn href_path(href: &str) -> &str {
    match href.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("/", |i| &rest[i..]),
        None => href,
    }
}

fn basic(user: &str, password: &str) -> String {
    use base64::Engine;
    let login = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
    format!("Basic {login}")
}

fn transport_error(err: ureq::Error) -> DavError {
    match err {
        ureq::Error::Rustls(why) => DavError::Certificate(why.to_string()),
        ureq::Error::Tls(why) => DavError::Certificate(why.to_owned()),
        // rustls refuses the certificate inside the handshake, which ureq
        // reports as an I/O error ("invalid peer certificate: …").
        ureq::Error::Io(io) if io.to_string().contains("certificate") => {
            DavError::Certificate(io.to_string())
        }
        other => DavError::Unreachable(other.to_string()),
    }
}

/// HTTP's fixed date form, the day always with two digits ("Thu, 03 Dec
/// 2026 10:00:00 GMT"): Go's servers (rclone) don't take "Thu, 3 Dec" as a
/// date, and a resumed download would start over (found on the phone).
pub fn http_date(millis: i64) -> String {
    let time = UNIX_EPOCH + Duration::from_millis(millis.max(0) as u64);
    httpdate::fmt_http_date(time)
}

/// An HTTP date, Unix ms (0 when it isn't one). A one-digit day ("Thu, 3
/// Dec …", which RFC 1123 allows) is read too.
pub fn parse_http_date(text: &str) -> i64 {
    let text = text.trim();
    let parsed = httpdate::parse_http_date(text).or_else(|err| {
        // "Thu, 3 Dec 2026 …" → "Thu, 03 Dec 2026 …"
        match text.as_bytes() {
            [_, _, _, b',', b' ', d, b' ', ..] if d.is_ascii_digit() => {
                httpdate::parse_http_date(&format!("{}0{}", &text[..5], &text[5..]))
            }
            _ => Err(err),
        }
    });
    parsed
        .ok()
        .and_then(|t: SystemTime| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

/// (href, entry) for each `response` of a 207 Multi-Status. quick-xml
/// reads no DTD and loads no external entities.
///
/// A listing that broke off is an error, as the files missing from it would
/// look deleted. Go's server (rclone's) has sent its 207 by the time reading
/// a folder fails: it closes the XML and writes the error's text after it.
pub fn parse_multistatus(xml: &[u8]) -> Result<Vec<(String, DavEntry)>, DavError> {
    const DAV: ResolveResult = ResolveResult::Bound(Namespace(b"DAV:"));
    let mut reader = quick_xml::NsReader::from_reader(xml);
    let mut buf = Vec::new();
    let mut found = Vec::new();
    let broke_off = || DavError::Unreachable("the listing broke off".to_owned());
    let mut seen_multistatus = false;
    let mut complete = false;
    // Inside a response: its href, whether it's a collection, size, date.
    let mut current: Option<(String, bool, u64, i64)> = None;
    let mut element: Vec<u8> = Vec::new();
    let mut value = String::new();
    loop {
        let (namespace, event) = reader
            .read_resolved_event_into(&mut buf)
            .map_err(|e| DavError::Answer(e.to_string()))?;
        let in_dav = namespace == DAV;
        match event {
            Event::Start(start) => {
                let name = start.local_name().as_ref().to_vec();
                if in_dav && name == b"multistatus" {
                    seen_multistatus = true;
                }
                if in_dav && name == b"response" {
                    current = Some((String::new(), false, 0, 0));
                }
                if in_dav
                    && name == b"collection"
                    && let Some(c) = current.as_mut()
                {
                    c.1 = true;
                }
                element = if in_dav { name } else { Vec::new() };
                value.clear();
            }
            Event::Empty(empty) => {
                if in_dav
                    && empty.local_name().as_ref() == b"collection"
                    && let Some(c) = current.as_mut()
                {
                    c.1 = true;
                }
            }
            Event::Text(text) => {
                if let Ok(text) = text.decode() {
                    if complete && !text.trim().is_empty() {
                        return Err(broke_off());
                    }
                    value.push_str(&text);
                }
            }
            Event::CData(data) => {
                if let Ok(text) = data.decode() {
                    value.push_str(&text);
                }
            }
            Event::GeneralRef(reference) => {
                if let Ok(Some(c)) = reference.resolve_char_ref() {
                    value.push(c);
                } else {
                    value.push_str(match reference.as_ref() {
                        b"amp" => "&",
                        b"lt" => "<",
                        b"gt" => ">",
                        b"quot" => "\"",
                        b"apos" => "'",
                        _ => "",
                    });
                }
            }
            Event::End(end) => {
                let name = end.local_name();
                if in_dav && name.as_ref() == b"multistatus" {
                    complete = true;
                }
                if in_dav && let Some(c) = current.as_mut() {
                    let text = value.trim();
                    match name.as_ref() {
                        b"href" if element == b"href" => c.0 = text.to_owned(),
                        b"getcontentlength" => c.2 = text.parse().unwrap_or(0),
                        b"getlastmodified" => c.3 = parse_http_date(text),
                        _ => {}
                    }
                }
                if in_dav
                    && name.as_ref() == b"response"
                    && let Some((href, folder, size, modified)) = current.take()
                    && !href.is_empty()
                {
                    found.push((
                        href.clone(),
                        DavEntry {
                            path: href,
                            folder,
                            size,
                            modified,
                        },
                    ));
                }
                element.clear();
                value.clear();
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    if !seen_multistatus {
        return Err(DavError::Answer("no multistatus".to_owned()));
    }
    if !complete {
        return Err(broke_off());
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let base = |a| normalize(a).map(|(b, _)| b);
        assert_eq!(base("nas.local:8447").unwrap(), "https://nas.local:8447/");
        assert_eq!(
            base(" https://nas.local:8447/ ").unwrap(),
            "https://nas.local:8447/"
        );
        assert_eq!(base("https://nas/dav").unwrap(), "https://nas/dav/");
        assert_eq!(normalize("https://nas/dav/").unwrap().1, "/dav/");
        assert!(base("ftp://nas").is_err());
        assert!(base("").is_err());
        assert!(base("https://user@nas").is_err());
    }

    #[test]
    fn urls_encode_each_segment() {
        let dav = WebDav::new("http://127.0.0.1:1", "u", "p", "").unwrap();
        assert_eq!(
            dav.url("Music/AC & DC/100% Ü.flac"),
            "http://127.0.0.1:1/Music/AC%20%26%20DC/100%25%20%C3%9C.flac"
        );
        assert_eq!(dav.folder_url("Music"), "http://127.0.0.1:1/Music/");
        assert_eq!(dav.folder_url(""), "http://127.0.0.1:1/");
    }

    #[test]
    fn basic_login() {
        assert_eq!(
            basic("Aladdin", "open sesame"),
            "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ=="
        );
        assert_eq!(basic("a", ""), "Basic YTo=");
        assert_eq!(basic("ab", ""), "Basic YWI6");
    }

    #[test]
    fn dates_are_written_in_the_fixed_form() {
        // 2026-12-03 10:00:00 UTC: the 3rd, written with two digits.
        let millis = 1_796_292_000_000;
        assert_eq!(http_date(millis), "Thu, 03 Dec 2026 10:00:00 GMT");
        assert_eq!(parse_http_date("Thu, 03 Dec 2026 10:00:00 GMT"), millis);
        assert_eq!(parse_http_date("Thu, 3 Dec 2026 10:00:00 GMT"), millis);
        assert_eq!(parse_http_date("yesterday"), 0);
    }

    #[test]
    fn multistatus_is_read() {
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<D:multistatus xmlns:D="DAV:">
 <D:response><D:href>/Music/</D:href><D:propstat><D:prop>
  <D:resourcetype><D:collection/></D:resourcetype>
  <D:getlastmodified>Thu, 03 Dec 2026 10:00:00 GMT</D:getlastmodified>
 </D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>
 <D:response><D:href>https://nas:8447/Music/AC%20%26%20DC/01%20Song.flac</D:href><D:propstat><D:prop>
  <D:resourcetype></D:resourcetype>
  <D:getcontentlength>1234</D:getcontentlength>
  <D:getlastmodified>Thu, 03 Dec 2026 10:00:00 GMT</D:getlastmodified>
 </D:prop></D:propstat></D:response>
 <x:response xmlns:x="urn:other"><x:href>/nope</x:href></x:response>
</D:multistatus>"#;
        let found = parse_multistatus(xml).unwrap();
        assert_eq!(found.len(), 2);
        assert!(found[0].1.folder);
        assert_eq!(found[1].1.size, 1234);
        assert_eq!(found[1].1.modified, 1_796_292_000_000);
        assert_eq!(
            decode(href_path(&found[1].0)),
            "/Music/AC & DC/01 Song.flac"
        );
        assert!(parse_multistatus(b"<html>nope</html>").is_err());
    }

    #[test]
    fn a_listing_that_broke_off_is_refused() {
        let start = r#"<D:multistatus xmlns:D="DAV:"><D:response><D:href>/Music/a.flac</D:href></D:response>"#;
        let read = |end: &str| parse_multistatus(format!("{start}{end}").as_bytes());
        assert_eq!(read("</D:multistatus>\n").unwrap().len(), 1);
        for end in ["", "<D:response>", "</D:multistatus>Internal Server Error"] {
            let refused = read(end);
            assert!(
                matches!(refused, Err(DavError::Unreachable(_))),
                "{end}: {refused:?}"
            );
        }
    }

    #[test]
    fn doctypes_load_nothing() {
        let xml = br#"<?xml version="1.0"?>
<!DOCTYPE d [<!ENTITY x SYSTEM "file:///etc/passwd">]>
<d:multistatus xmlns:d="DAV:"><d:response><d:href>/a&x;</d:href></d:response></d:multistatus>"#;
        let found = parse_multistatus(xml).unwrap();
        assert_eq!(found[0].0, "/a");
    }
}
