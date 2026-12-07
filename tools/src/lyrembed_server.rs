//! lyrembed on a server (a NAS) through its network API v1 (CONCEPT.md
//! §10.1; lyrembed's README, "The network API").
//!
//! With the music library on a NAS, a lyrembed running there in server mode
//! does the work where the files are; Jewelcase asks it over HTTPS instead of
//! starting one here. The calls are the D-Bus interface's:
//!
//! - `GET /api/v1/info`: version, `musicFolder` (the server's root), the
//!   romanization layout, the languages it romanizes.
//! - `GET /api/v1/aliases`, `POST /api/v1/romanize`.
//! - `POST /api/v1/pages {folder}` → `{page, url}`: the album's page, which
//!   Jewelcase opens in the browser (the browser logs in itself);
//!   `GET /api/v1/pages/<id>` answers 404 once it is done,
//!   `POST /api/v1/pages/<id>/stop` ends it.
//! - `POST /api/v1/runs {folder}`: `--auto` on the folder, without a page;
//!   `GET /api/v1/runs/<id>` has `exitCode` once it ended;
//!   `POST /api/v1/runs/<id>/stop` as Ctrl+C.
//!
//! Every request carries Jewelcase's key (`Authorization: Bearer`). Folders
//! go as paths below the server's music folder ([`folder_on_server`]).
//! Changes made on the server don't reach the library's file watcher: the
//! app re-reads the library when a run or page has ended.
//!
//! The server's certificate is checked against the system's certificates
//! (where `trust anchor` puts a home server's authority on Fedora) and the
//! certificates set in Preferences, which a Flatpak needs: it sees only its
//! runtime's certificates.

use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig};

use crate::{Version, parse_version};

/// lyrembed's API version this client speaks.
pub const API_VERSION: u64 = 1;
/// A request takes this long at most (romanizing a long song in Japanese
/// takes a few seconds; a NAS waking its disks up to ten).
const TIMEOUT: Duration = Duration::from_secs(30);
/// Where distributions keep the system's certificates, as one file.
const SYSTEM_BUNDLES: [&str; 3] = [
    // Fedora, RHEL (from /etc/pki/ca-trust, which `trust anchor` changes)
    "/etc/pki/tls/certs/ca-bundle.crt",
    // Debian, Ubuntu, Arch, the Flatpak runtimes
    "/etc/ssl/certs/ca-certificates.crt",
    // openSUSE, Alpine
    "/etc/ssl/cert.pem",
];

/// Why a call failed, in words for a toast or Preferences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerError {
    /// The address isn't an http(s) address.
    Address(String),
    /// No answer (name, network, the server down).
    Unreachable(String),
    /// The certificate isn't one this computer trusts.
    Certificate(String),
    /// 401: no key, or a key the server doesn't know.
    Key,
    /// 409: another run works on the folder.
    Busy(String),
    /// 404: no such page or run (any more), or no API (no keys file).
    NotFound(String),
    /// Any other refusal, with the server's own message.
    Refused(u16, String),
    /// An answer that isn't lyrembed's.
    Answer(String),
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Address(address) => write!(f, "“{address}” isn't an http:// or https:// address"),
            Self::Unreachable(why) => write!(f, "the server doesn't answer: {why}"),
            Self::Certificate(why) => write!(f, "its certificate isn't trusted here: {why}"),
            Self::Key => write!(f, "the server doesn't accept Jewelcase's key"),
            Self::Busy(message) | Self::NotFound(message) => write!(f, "{message}"),
            Self::Refused(status, message) if message.is_empty() => {
                write!(f, "the server refused ({status})")
            }
            Self::Refused(_, message) => write!(f, "{message}"),
            Self::Answer(why) => write!(f, "an answer that isn't lyrembed's: {why}"),
        }
    }
}

impl std::error::Error for ServerError {}

/// `GET /api/v1/info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub version: Option<Version>,
    pub api_version: u64,
    /// The server's root, as the server sees it.
    pub music_folder: PathBuf,
    pub romanization_layout: Option<String>,
    pub max_file_count: Option<u64>,
    /// The languages it can romanize (`ko`, `ja`, `zh`, `yue`, `any`).
    pub romanizes: Vec<String>,
}

impl Info {
    /// It can romanize for display (some language's package is installed).
    pub fn can_romanize(&self) -> bool {
        !self.romanizes.is_empty()
    }

    /// It reads Chinese as Cantonese when asked (`han_hint` "yue"); older
    /// versions refuse the hint.
    pub fn romanizes_cantonese(&self) -> bool {
        self.romanizes.iter().any(|lang| lang == "yue")
    }

    /// lyrembed's default ("replace") drops the original script (§10.1).
    pub fn keeps_original(&self) -> bool {
        self.romanization_layout.as_deref() == Some("below")
    }
}

/// A page on the server: its ID and its address for the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub id: String,
    pub url: String,
}

/// One lyrembed server: its address and Jewelcase's key for it.
#[derive(Clone)]
pub struct Server {
    address: String,
    key: String,
    agent: ureq::Agent,
}

impl fmt::Debug for Server {
    // Never the key: it goes to the log with the detection.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Server")
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

impl Server {
    /// `address` like `https://nas.local:8443`; `certificates`: PEM text of
    /// certificates to trust besides the system's (empty: none).
    pub fn new(address: &str, key: &str, certificates: &str) -> Result<Self, ServerError> {
        let address = normalize_address(address)?;
        let mut roots = system_certificates();
        roots.extend(parse_certificates(certificates));
        let agent = ureq::Agent::config_builder()
            .user_agent(format!("Jewelcase/{}", env!("CARGO_PKG_VERSION")))
            .timeout_global(Some(TIMEOUT))
            // lyrembed's refusals carry a message in JSON: read it.
            .http_status_as_error(false)
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::Specific(Arc::new(roots)))
                    .build(),
            )
            .build()
            .into();
        Ok(Self {
            address,
            key: key.to_owned(),
            agent,
        })
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    fn call(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, ServerError> {
        let url = format!("{}{path}", self.address);
        let authorization = format!("Bearer {}", self.key);
        let result = match (method, body) {
            ("POST", body) => self
                .agent
                .post(&url)
                .header("Authorization", &authorization)
                .header("Accept", "application/json")
                .header("Content-Type", "application/json")
                .send(body.unwrap_or_else(|| json!({})).to_string()),
            _ => self
                .agent
                .get(&url)
                .header("Authorization", &authorization)
                .header("Accept", "application/json")
                .call(),
        };
        let mut response = result.map_err(|err| match err {
            ureq::Error::Rustls(why) => ServerError::Certificate(why.to_string()),
            ureq::Error::Tls(why) => ServerError::Certificate(why.to_owned()),
            // rustls refuses the certificate inside the handshake, which
            // ureq reports as an I/O error ("invalid peer certificate: …").
            ureq::Error::Io(io) if io.to_string().contains("certificate") => {
                ServerError::Certificate(io.to_string())
            }
            other => ServerError::Unreachable(other.to_string()),
        })?;
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .read_to_string()
            .map_err(|e| ServerError::Unreachable(e.to_string()))?;
        let answer: Option<Value> = serde_json::from_str(&text).ok();
        if status < 400 {
            return answer.ok_or_else(|| ServerError::Answer(format!("not JSON ({status})")));
        }
        let message = answer
            .as_ref()
            .and_then(|a| a.get("error"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        Err(match status {
            401 => ServerError::Key,
            404 => ServerError::NotFound(if message.is_empty() {
                "not found on the server: is it lyrembed, with its API set up?".to_owned()
            } else {
                message
            }),
            409 => ServerError::Busy(message),
            _ => ServerError::Refused(status, message),
        })
    }

    /// `GET /api/v1/info`; an API version other than 1 is refused.
    pub fn info(&self) -> Result<Info, ServerError> {
        let answer = self.call("GET", "/api/v1/info", None)?;
        let info = parse_info(&answer)?;
        if info.api_version != API_VERSION {
            return Err(ServerError::Answer(format!(
                "API version {}, Jewelcase speaks {API_VERSION}",
                info.api_version
            )));
        }
        Ok(info)
    }

    /// The artist alias groups in effect.
    pub fn aliases(&self) -> Result<Vec<Vec<String>>, ServerError> {
        let answer = self.call("GET", "/api/v1/aliases", None)?;
        let groups = answer
            .get("groups")
            .and_then(Value::as_array)
            .ok_or_else(|| ServerError::Answer("no alias groups".to_owned()))?;
        Ok(groups
            .iter()
            .filter_map(Value::as_array)
            .map(|group| {
                group
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .collect())
    }

    /// Lyrics with romanization under their lines (layout "below"), or
    /// `None` when lyrembed left them as they are (and says why).
    pub fn romanize(
        &self,
        lyrics: &str,
        han_hint: Option<&str>,
    ) -> Result<Option<String>, ServerError> {
        let answer = self.call(
            "POST",
            "/api/v1/romanize",
            Some(json!({"lyrics": lyrics, "han_hint": han_hint})),
        )?;
        Ok(answer
            .get("lyrics")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned))
    }

    /// The page on `folder` (below the music folder); a page already open
    /// on it comes back again.
    pub fn open_page(&self, folder: &str) -> Result<Page, ServerError> {
        let answer = self.call("POST", "/api/v1/pages", Some(json!({"folder": folder})))?;
        parse_page(&answer)
    }

    /// The page while it's open; `None` once it is done or gone.
    pub fn page(&self, id: &str) -> Result<Option<Page>, ServerError> {
        match self.call("GET", &format!("/api/v1/pages/{}", path_part(id)), None) {
            Ok(answer) => parse_page(&answer).map(Some),
            Err(ServerError::NotFound(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Ends the page, as its Done would (gone already is fine).
    pub fn stop_page(&self, id: &str) -> Result<(), ServerError> {
        match self.call(
            "POST",
            &format!("/api/v1/pages/{}/stop", path_part(id)),
            None,
        ) {
            Ok(_) | Err(ServerError::NotFound(_)) => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// `--auto` on `folder` (below the music folder): the run's ID.
    pub fn start_run(&self, folder: &str) -> Result<String, ServerError> {
        let answer = self.call("POST", "/api/v1/runs", Some(json!({"folder": folder})))?;
        answer
            .get("run")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ServerError::Answer("no run ID".to_owned()))
    }

    /// The run's exit code once it ended (lyrembed's: 0, 1 some files
    /// failed, 130 stopped), `None` while it goes on.
    pub fn run_exit_code(&self, id: &str) -> Result<Option<i32>, ServerError> {
        // `since` far ahead: only the state, not the run's rows.
        let answer = self.call(
            "GET",
            &format!("/api/v1/runs/{}?since=1000000", path_part(id)),
            None,
        )?;
        Ok(answer
            .get("exitCode")
            .and_then(Value::as_i64)
            .and_then(|code| i32::try_from(code).ok()))
    }

    /// As Ctrl+C: the current track finishes first.
    pub fn stop_run(&self, id: &str) -> Result<(), ServerError> {
        match self.call(
            "POST",
            &format!("/api/v1/runs/{}/stop", path_part(id)),
            None,
        ) {
            Ok(_) | Err(ServerError::NotFound(_)) => Ok(()),
            Err(err) => Err(err),
        }
    }
}

/// `https://` added when no scheme is given, no trailing `/`.
fn normalize_address(address: &str) -> Result<String, ServerError> {
    let address = address.trim();
    let (scheme, rest) = address.split_once("://").unwrap_or(("https", address));
    let host = rest.trim_end_matches('/');
    let usable = matches!(scheme, "http" | "https")
        && !host.is_empty()
        && !host.contains(['/', '?', '#', ' ', '@']);
    if usable {
        Ok(format!("{scheme}://{host}"))
    } else {
        Err(ServerError::Address(address.to_owned()))
    }
}

/// IDs come from the server; only safe characters go into an address.
fn path_part(id: &str) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect()
}

fn parse_info(answer: &Value) -> Result<Info, ServerError> {
    let text = |key: &str| {
        answer
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let music_folder = text("musicFolder")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| ServerError::Answer("no music folder".to_owned()))?;
    Ok(Info {
        version: text("version").as_deref().and_then(parse_version),
        api_version: answer
            .get("apiVersion")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        music_folder,
        romanization_layout: text("romanizationLayout"),
        max_file_count: answer.get("maxFileCount").and_then(Value::as_u64),
        romanizes: answer
            .get("romanizes")
            .and_then(Value::as_array)
            .map(|langs| {
                langs
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

fn parse_page(answer: &Value) -> Result<Page, ServerError> {
    let text = |key: &str| answer.get(key).and_then(Value::as_str).map(str::to_owned);
    match (text("page"), text("url")) {
        (Some(id), Some(url)) if url.starts_with("https://") || url.starts_with("http://") => {
            Ok(Page { id, url })
        }
        _ => Err(ServerError::Answer("no page address".to_owned())),
    }
}

/// The album folder as the server names it: relative to its music folder.
/// `here` is where that folder is mounted on this computer, when not at the
/// same path as on the server (empty or `None`: the same path). `None`: the
/// album isn't in the server's music folder.
pub fn folder_on_server(album: &Path, music_folder: &Path, here: Option<&Path>) -> Option<String> {
    let here = here.filter(|h| !h.as_os_str().is_empty());
    let relative = here
        .and_then(|h| album.strip_prefix(h).ok())
        .or_else(|| album.strip_prefix(music_folder).ok())?;
    if relative
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return None;
    }
    // JSON carries text: a folder name that isn't UTF-8 can't be named.
    relative.to_str().map(str::to_owned)
}

/// Only the certificate blocks of PEM text (a file may hold a key too,
/// which mustn't go into the settings), one after another.
pub fn certificate_blocks(text: &str) -> String {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let mut blocks = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(BEGIN) {
        let Some(length) = rest[start..].find(END) else {
            break;
        };
        let end = start + length + END.len();
        blocks.push_str(&rest[start..end]);
        blocks.push('\n');
        rest = &rest[end..];
    }
    blocks
}

/// The certificates in PEM text (other items and broken ones are skipped).
pub fn parse_certificates(pem: &str) -> Vec<Certificate<'static>> {
    ureq::tls::parse_pem(pem.as_bytes())
        .filter_map(|item| match item {
            Ok(PemItem::Certificate(cert)) => Some(cert),
            _ => None,
        })
        .collect()
}

/// The system's certificates: `SSL_CERT_FILE`, else the distribution's
/// bundle.
pub fn system_certificates() -> Vec<Certificate<'static>> {
    let chosen = std::env::var_os("SSL_CERT_FILE").map(PathBuf::from);
    chosen
        .into_iter()
        .chain(SYSTEM_BUNDLES.iter().map(PathBuf::from))
        .find_map(|path| std::fs::read_to_string(path).ok())
        .map(|text| parse_certificates(&text))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    /// A stand-in lyrembed on 127.0.0.1: answers each request with the
    /// next canned (status, body) and records what came. With `tls`, over
    /// HTTPS with the test authority's certificate for localhost
    /// (`testdata/`); a handshake the client refuses uses up no answer.
    struct StandIn {
        address: String,
        seen: Arc<Mutex<Vec<(String, String, String)>>>,
    }

    type Seen = Arc<Mutex<Vec<(String, String, String)>>>;

    const AUTHORITY: &str = include_str!("../testdata/test-authority.crt");

    fn stand_in(answers: Vec<(u16, &'static str)>) -> StandIn {
        start_stand_in(answers, false)
    }

    fn start_stand_in(answers: Vec<(u16, &'static str)>, tls: bool) -> StandIn {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let address = if tls {
            format!("https://localhost:{port}")
        } else {
            format!("http://127.0.0.1:{port}")
        };
        let seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        let config = tls.then(server_config);
        std::thread::spawn(move || {
            let mut answers = answers.into_iter();
            let mut next = answers.next();
            while let Some((status, body)) = next {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let answered = match &config {
                    Some(config) => {
                        let connection = rustls::ServerConnection::new(config.clone()).unwrap();
                        answer(
                            rustls::StreamOwned::new(connection, stream),
                            status,
                            body,
                            &record,
                        )
                    }
                    None => answer(stream, status, body, &record),
                };
                if answered {
                    next = answers.next();
                }
            }
        });
        StandIn { address, seen }
    }

    fn server_config() -> Arc<rustls::ServerConfig> {
        use rustls::pki_types::pem::PemObject;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};
        let chain = CertificateDer::pem_slice_iter(include_bytes!("../testdata/localhost.crt"))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key =
            PrivateKeyDer::from_pem_slice(include_bytes!("../testdata/localhost.key")).unwrap();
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

    /// One request on `stream`; false when it broke off (a refused
    /// handshake).
    fn answer(stream: impl Read + Write, status: u16, body: &str, seen: &Seen) -> bool {
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).is_err() || request_line.is_empty() {
            return false;
        }
        let mut length = 0;
        let mut authorization = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(": ").unwrap_or((line, ""));
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.parse().unwrap(),
                "authorization" => authorization = value.to_owned(),
                _ => {}
            }
        }
        let mut body_in = vec![0; length];
        reader.read_exact(&mut body_in).unwrap();
        seen.lock().unwrap().push((
            request_line.trim_end().to_owned(),
            authorization,
            String::from_utf8(body_in).unwrap(),
        ));
        let stream = reader.get_mut();
        write!(
            stream,
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        stream.flush().unwrap();
        true
    }

    const INFO: &str = r#"{"version": "1.2.0", "apiVersion": 1, "musicFolder": "/music",
        "romanizationLayout": "below", "maxFileCount": 500, "romanizes": ["ko", "ja"]}"#;

    #[test]
    fn asks_for_info_with_the_key() {
        let server = stand_in(vec![(200, INFO)]);
        let info = Server::new(&server.address, "k3y", "")
            .unwrap()
            .info()
            .unwrap();
        assert_eq!(info.version, Some(Version(1, 2, 0)));
        assert_eq!(info.music_folder, Path::new("/music"));
        assert!(info.can_romanize() && info.keeps_original());
        assert!(
            !info.romanizes_cantonese(),
            "1.2.0 refuses the hint \"yue\""
        );
        assert_eq!(info.max_file_count, Some(500));
        let seen = server.seen.lock().unwrap();
        assert_eq!(seen[0].0, "GET /api/v1/info HTTP/1.1");
        assert_eq!(seen[0].1, "Bearer k3y");
    }

    #[test]
    fn certificates_are_checked() {
        let server = start_stand_in(vec![(200, INFO)], true);
        // A home server's own authority: not among the system's.
        let untrusted = Server::new(&server.address, "k", "").unwrap();
        let refused = untrusted.info().unwrap_err();
        assert!(
            matches!(refused, ServerError::Certificate(_)),
            "{refused:?}"
        );
        assert!(
            refused
                .to_string()
                .starts_with("its certificate isn't trusted here")
        );
        // Its root certificate set in Preferences: trusted.
        let trusted = Server::new(&server.address, "k", AUTHORITY).unwrap();
        assert_eq!(trusted.info().unwrap().music_folder, Path::new("/music"));
        assert_eq!(server.seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn refusals_say_why() {
        let server = stand_in(vec![
            (401, r#"{"error": "A program key is needed"}"#),
            (409, r#"{"error": "Another run works on Artist/Album."}"#),
            (403, r#"{"error": "Outside the music folder."}"#),
            (
                200,
                r#"{"version": "1.2.0", "apiVersion": 2, "musicFolder": "/music"}"#,
            ),
            (200, "<html>not lyrembed</html>"),
            (404, "<html>Caddy</html>"),
        ]);
        let api = Server::new(&server.address, "k", "").unwrap();
        assert_eq!(api.info(), Err(ServerError::Key));
        assert_eq!(
            api.start_run("Artist/Album"),
            Err(ServerError::Busy(
                "Another run works on Artist/Album.".into()
            ))
        );
        assert_eq!(
            api.open_page("../x").unwrap_err().to_string(),
            "Outside the music folder."
        );
        assert!(
            matches!(api.info(), Err(ServerError::Answer(_))),
            "API version 2"
        );
        assert!(matches!(api.info(), Err(ServerError::Answer(_))), "HTML");
        assert!(api.info().unwrap_err().to_string().contains("API set up"));
    }

    #[test]
    fn runs_report_their_end() {
        let server = stand_in(vec![
            (200, r#"{"run": "r1", "running": true}"#),
            (200, r#"{"run": "r1", "running": true, "exitCode": null}"#),
            (200, r#"{"run": "r1", "running": false, "exitCode": 1}"#),
            (200, r#"{"run": "r1"}"#),
            (404, r#"{"error": "There is no such run (any more)."}"#),
        ]);
        let api = Server::new(&server.address, "k", "").unwrap();
        assert_eq!(api.start_run("Artist/Album").unwrap(), "r1");
        assert_eq!(api.run_exit_code("r1").unwrap(), None);
        assert_eq!(api.run_exit_code("r1").unwrap(), Some(1));
        assert!(api.stop_run("r1").is_ok());
        assert!(api.stop_run("r1").is_ok(), "ended meanwhile");
        let seen = server.seen.lock().unwrap();
        assert_eq!(seen[0].0, "POST /api/v1/runs HTTP/1.1");
        assert_eq!(seen[0].2, r#"{"folder":"Artist/Album"}"#);
        assert_eq!(seen[3].0, "POST /api/v1/runs/r1/stop HTTP/1.1");
    }

    #[test]
    fn pages_open_and_end() {
        let page = r#"{"page": "p1", "url": "https://nas:8443/p/p1/", "folder": "A/B"}"#;
        let server = stand_in(vec![
            (200, page),
            (200, page),
            (404, r#"{"error": "There is no such page (any more)"}"#),
            (200, page),
            (200, r#"{"page": "x", "url": "javascript:alert(1)"}"#),
        ]);
        let api = Server::new(&server.address, "k", "").unwrap();
        let opened = api.open_page("A/B").unwrap();
        assert_eq!(opened.url, "https://nas:8443/p/p1/");
        assert_eq!(api.page("p1").unwrap(), Some(opened.clone()));
        assert_eq!(api.page("p1").unwrap(), None, "done");
        assert!(api.stop_page("../p1?").is_ok());
        assert!(matches!(api.open_page("A/B"), Err(ServerError::Answer(_))));
        let seen = server.seen.lock().unwrap();
        assert_eq!(seen[3].0, "POST /api/v1/pages/p1/stop HTTP/1.1");
    }

    #[test]
    fn romanizes_and_lists_aliases() {
        let server = stand_in(vec![
            (
                200,
                r#"{"lyrics": "사랑\nsarang", "language": "ko", "reason": ""}"#,
            ),
            (
                200,
                r#"{"lyrics": null, "language": "", "reason": "Latin"}"#,
            ),
            (
                200,
                r#"{"groups": [["BTS", "방탄소년단"], ["IU", "아이유"]]}"#,
            ),
        ]);
        let api = Server::new(&server.address, "k", "").unwrap();
        assert_eq!(
            api.romanize("사랑", None).unwrap().as_deref(),
            Some("사랑\nsarang")
        );
        assert_eq!(api.romanize("love", Some("ja")).unwrap(), None);
        assert_eq!(api.aliases().unwrap()[1], ["IU", "아이유"]);
        let seen = server.seen.lock().unwrap();
        assert_eq!(seen[1].2, r#"{"han_hint":"ja","lyrics":"love"}"#);
    }

    #[test]
    fn a_server_with_jyutping_romanizes_cantonese() {
        let info = |romanizes: &[&str]| Info {
            version: Some(Version(1, 3, 0)),
            api_version: 1,
            music_folder: "/music".into(),
            romanization_layout: None,
            max_file_count: None,
            romanizes: romanizes.iter().map(|&lang| lang.to_owned()).collect(),
        };
        assert!(info(&["ko", "ja", "zh", "yue"]).romanizes_cantonese());
        assert!(!info(&["ko", "ja", "zh"]).romanizes_cantonese());
    }

    #[test]
    fn no_answer_is_unreachable() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let api = Server::new(&address, "k", "").unwrap();
        assert!(matches!(api.info(), Err(ServerError::Unreachable(_))));
    }

    #[test]
    fn addresses() {
        assert_eq!(
            normalize_address("nas.local:8443/").unwrap(),
            "https://nas.local:8443"
        );
        assert_eq!(
            normalize_address(" http://192.168.1.2:8080 ").unwrap(),
            "http://192.168.1.2:8080"
        );
        for bad in [
            "",
            "ftp://nas",
            "https://",
            "https://nas/api",
            "nas local",
            "u@nas",
        ] {
            assert!(normalize_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn folders_on_the_server() {
        let root = Path::new("/mnt/nas/share/Music");
        let album = Path::new("/mnt/nas/share/Music/Artist/Album");
        // Mounted at the same path as in the container.
        assert_eq!(
            folder_on_server(album, root, None).as_deref(),
            Some("Artist/Album")
        );
        assert_eq!(
            folder_on_server(album, root, Some(Path::new(""))).as_deref(),
            Some("Artist/Album")
        );
        // Mounted elsewhere here.
        let here = Path::new("/media/music");
        assert_eq!(
            folder_on_server(
                Path::new("/media/music/A/B"),
                Path::new("/volume1/Music"),
                Some(here)
            )
            .as_deref(),
            Some("A/B")
        );
        // Elsewhere: not on the server.
        assert_eq!(
            folder_on_server(Path::new("/home/u/Music/A"), root, Some(here)),
            None
        );
        assert_eq!(
            folder_on_server(Path::new("/mnt/nas/share/Music/../x"), root, None),
            None
        );
        assert_eq!(
            folder_on_server(Path::new("/mnt/nas/share/Musical/A"), root, None),
            None
        );
    }

    #[test]
    fn certificates_from_pem() {
        // A self-signed test certificate (no use outside this test).
        const PEM: &str = "-----BEGIN CERTIFICATE-----
MIIBXDCCAQKgAwIBAgIUaoPAIMjCLf5YNl7UUJQhlaBTBYYwCgYIKoZIzj0EAwIw
FDESMBAGA1UEAwwJdGVzdCByb290MB4XDTI2MTIwMTE2NDgyOFoXDTM2MTEyODE2
NDgyOFowFDESMBAGA1UEAwwJdGVzdCByb290MFkwEwYHKoZIzj0CAQYIKoZIzj0D
AQcDQgAEF8VSgl872M6Zy9HRuOcj8XAv3pAG1TuOok/l6r6IEYTVx5Tc0ZUXxxpu
EmaQIw1lsaIiaDiuNNEEVOOiSSlDJ6MyMDAwHQYDVR0OBBYEFK9cCtXGw2Y1Bq9f
hdRM0EUPKkN9MA8GA1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSAAwRQIhAO+2
hq4bP3E5Xroibn9KjaumLWxmsJir9yrpch5poNadAiAv6UgZ75DSkafqGzfr2/At
4Uk+26Yg4gFqyIPLF7AwqQ==
-----END CERTIFICATE-----
";
        assert_eq!(parse_certificates(PEM).len(), 1);
        assert_eq!(parse_certificates(&format!("{PEM}{PEM}")).len(), 2);
        assert!(parse_certificates("not a certificate").is_empty());
        let key = "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n";
        let blocks = certificate_blocks(&format!("{key}{PEM}junk{PEM}"));
        assert!(!blocks.contains("PRIVATE") && !blocks.contains("junk"));
        assert_eq!(parse_certificates(&blocks).len(), 2);
        assert_eq!(certificate_blocks(key), "");
        assert!(parse_certificates("").is_empty());
    }
}
