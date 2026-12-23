//! Companion tools (CONCEPT.md §10): lyrembed, cdport and the tag editor.
//!
//! Tools run as `gio::Subprocess`es with their output read on the main
//! loop. A tool with a page (lyrembed's editor, cdport) prints its local
//! address, which opens in the default browser; a status bar offers
//! "Show Page" and "Stop" (SIGINT, as Ctrl+C). Results arrive through the
//! files: the library's inotify watcher picks them up.
//!
//! cdport and lyrembed are reached over D-Bus when their service is set up
//! (`--install-dbus-service`): their runs then belong to them, not to
//! Jewelcase, and it's the only way from a Flatpak.
//!
//! lyrembed can also run on a server (a NAS with the library), reached over
//! its network API (`jewelcase_tools::lyrembed_server`): albums in its music
//! folder go there, the rest to the lyrembed here. Romanization and aliases
//! ask the one here first (no network wait), the server without one. Its
//! changes don't reach the file watcher: the library is read again when its
//! run or page has ended.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use adw::prelude::*;
use gettextrs::gettext;
use gtk::glib::subclass::Signal;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use jewelcase_tools::editor::{self, Editor};
use jewelcase_tools::lyrembed::AutoResult;
use jewelcase_tools::lyrembed_server::{self, Server, ServerError};
use jewelcase_tools::{Version, cdport, find_program, lyrembed, parse_version};

use crate::application::JewelcaseApplication;
use crate::config::APP_ID;
use crate::library_folders;

/// SIGINT: the tools stop as with Ctrl+C (cdport finishes cyanrip's log).
const SIGINT: i32 = 2;
/// cdport's Import and lyrembed's OpenPage answer once the page is up,
/// within 20 s.
const START_TIMEOUT_MS: i32 = 30_000;
/// How often a run and a page on the server are asked whether they ended.
const SERVER_RUN_POLL_S: u32 = 2;
const SERVER_PAGE_POLL_S: u32 = 4;
/// A lyrics search on a server that stopped answering is given up after
/// this many failed questions in a row (five minutes).
const SERVER_RUN_MISSES: u32 = 150;

/// A found tool: its program and version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolInfo {
    pub path: PathBuf,
    pub version: Option<Version>,
}

/// What detection found (runs on a background thread).
#[derive(Debug, Clone, Default)]
pub struct Detected {
    pub lyrembed: Lyrembed,
    pub cdport: Cdport,
    /// The lyrembed program has `romanize --stdio` (without D-Bus).
    pub romanize_stdio: bool,
    /// Its `romanize --stdio` takes the `han_hint` "yue".
    pub romanize_stdio_cantonese: bool,
    pub ear_tag: bool,
    /// lyrembed on a server, when its address is set.
    pub server: Option<ServerFound>,
}

impl Detected {
    /// Automatic romanization for display is possible (§5.1).
    pub fn can_romanize(&self) -> bool {
        self.can_romanize_here() || self.server_info().is_some_and(|i| i.can_romanize())
    }

    /// The lyrembed on this computer romanizes (no network wait).
    pub fn can_romanize_here(&self) -> bool {
        self.lyrembed.dbus || (self.lyrembed.program.is_some() && self.romanize_stdio)
    }

    /// The lyrembed that romanizes here reads Chinese as Cantonese when
    /// asked: its D-Bus service has `yue` in `Romanizes` (ToJyutping
    /// installed), or `romanize --stdio` lists the hint.
    pub fn romanizes_cantonese_here(&self) -> bool {
        if self.lyrembed.dbus {
            self.lyrembed
                .config
                .romanizes
                .iter()
                .any(|lang| lang == "yue")
        } else {
            self.romanize_stdio_cantonese
        }
    }

    /// The lyrembed that romanizes for display (here, else the server)
    /// reads Chinese as Cantonese when asked.
    pub fn romanizes_cantonese(&self) -> bool {
        if self.can_romanize_here() {
            self.romanizes_cantonese_here()
        } else {
            self.server_info()
                .is_some_and(lyrembed_server::Info::romanizes_cantonese)
        }
    }

    /// The server's information, when it answered.
    pub fn server_info(&self) -> Option<&lyrembed_server::Info> {
        self.server.as_ref().and_then(|s| s.info.as_ref().ok())
    }
}

/// lyrembed on a server as detection found it.
#[derive(Debug, Clone)]
pub struct ServerFound {
    pub server: Server,
    /// Its `info`, or why it can't be used (in words for Preferences).
    pub info: Result<lyrembed_server::Info, String>,
}

/// What lyrembed on a server needs, read on the main thread for detection.
#[derive(Debug, Clone, Default)]
struct ServerSettings {
    address: String,
    key: Option<String>,
    certificates: String,
}

/// A companion tool as found: over D-Bus, as a program here, or both.
#[derive(Debug, Clone, Default)]
pub struct Companion<C> {
    /// The program. A Flatpak doesn't see it.
    pub program: Option<ToolInfo>,
    /// Its D-Bus service answered.
    pub dbus: bool,
    /// Why its D-Bus service didn't start, when it's set up but broken
    /// (e.g. the program was removed or moved since).
    pub dbus_error: Option<String>,
    pub version: Option<Version>,
    pub config: C,
}

pub type Cdport = Companion<cdport::Config>;
pub type Lyrembed = Companion<lyrembed::Config>;

impl<C> Companion<C> {
    /// Jewelcase can use it.
    pub fn usable(&self) -> bool {
        self.dbus || self.program.is_some()
    }

    /// The program is here, its D-Bus service isn't set up.
    pub fn can_set_up_service(&self) -> bool {
        !self.dbus && self.program.is_some()
    }
}

/// The companion tools with a page (and a D-Bus interface).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageTool {
    Lyrembed,
    Cdport,
}

impl PageTool {
    pub fn name(self) -> &'static str {
        match self {
            Self::Lyrembed => "lyrembed",
            Self::Cdport => "cdport",
        }
    }

    fn bus_name(self) -> &'static str {
        match self {
            Self::Lyrembed => lyrembed::BUS_NAME,
            Self::Cdport => cdport::BUS_NAME,
        }
    }

    fn object_path(self) -> &'static str {
        match self {
            Self::Lyrembed => lyrembed::OBJECT_PATH,
            Self::Cdport => cdport::OBJECT_PATH,
        }
    }

    fn interface(self) -> &'static str {
        match self {
            Self::Lyrembed => lyrembed::INTERFACE,
            Self::Cdport => cdport::INTERFACE,
        }
    }

    fn status(self) -> String {
        match self {
            Self::Lyrembed => gettext("lyrembed is open in your browser"),
            Self::Cdport => gettext("Importing a CD with cdport"),
        }
    }
}

/// A tool with a page, while it runs.
#[derive(Debug, Clone)]
pub enum PageRun {
    /// Started by Jewelcase: it ends with Jewelcase.
    Process(gio::Subprocess),
    /// A run of the tool's D-Bus service (its ID; empty until the service
    /// answered): it runs on without Jewelcase.
    Service(String),
    /// lyrembed's page on the server (its page ID; empty until the server
    /// answered): it stays there until its Done, or Stop here.
    Server(String),
}

/// What a page is for: the tool's main one (cdport's import, after which
/// "New album" notices follow; lyrembed's album page), or only cdport's
/// tag editor on one album folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageJob {
    Main,
    EditTags,
}

/// A page to open (now, or once the running one has closed).
#[derive(Debug, Clone)]
pub enum PageStart {
    Command {
        tool: PageTool,
        argv: Vec<OsString>,
        status: String,
        job: PageJob,
    },
    /// Over D-Bus: cdport (`folder` continues an unfinished import, or is
    /// the album whose tags to edit) or lyrembed (`folder`'s page).
    Service {
        tool: PageTool,
        folder: Option<PathBuf>,
        job: PageJob,
    },
    /// lyrembed's page on the server, on `folder` (below its music folder).
    Server { folder: String },
}

mod imp {
    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::Tools)]
    pub struct Tools {
        /// The status bar text while a tool page is open; empty otherwise.
        #[property(get)]
        pub page_status: RefCell<String>,
        /// An audio CD is in a drive.
        #[property(get)]
        pub cd_present: Cell<bool>,
        /// Album folders with an unfinished cdport run.
        #[property(get)]
        pub unfinished_imports: Cell<u32>,
        /// lyrembed --auto jobs running or waiting.
        #[property(get)]
        pub lyrics_jobs: Cell<u32>,

        pub detected: RefCell<Detected>,
        /// Counts detections; an older one finishing later is dropped.
        pub detect_generation: Cell<u64>,
        pub page_run: RefCell<Option<PageRun>>,
        pub page_tool: Cell<Option<PageTool>>,
        pub page_url: RefCell<Option<String>>,
        /// Counts the pages opened, to tell them apart later.
        pub page_generation: Cell<u64>,
        /// Stop was asked for before the service's run started.
        pub stop_when_started: Cell<bool>,
        /// A page to open once the running one has closed.
        pub pending_page: RefCell<Option<PageStart>>,
        /// The session bus (the tools' D-Bus interfaces).
        pub bus: OnceCell<gio::DBusConnection>,
        pub finished_signals: RefCell<Vec<gio::SignalSubscription>>,
        pub auto_queue: RefCell<VecDeque<PathBuf>>,
        pub auto_running: Cell<bool>,
        /// The lyrics search running over D-Bus (lyrembed's run ID).
        pub auto_run: RefCell<Option<String>>,
        /// The lyrics search running on the server (its run ID).
        pub auto_server_run: RefCell<Option<String>>,
        /// Runs that ended before their start's reply was handled (the
        /// signal can be dispatched first): checked when it is.
        pub early_finished: RefCell<VecDeque<(PageTool, String, i32)>>,
        pub unfinished: RefCell<Vec<PathBuf>>,
        /// When the last cdport run started (Unix seconds), for the
        /// "New album" toast.
        pub import_started: Cell<Option<i64>>,
        pub volume_monitor: OnceCell<gio::VolumeMonitor>,
        pub settings: OnceCell<gio::Settings>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Tools {
        const NAME: &'static str = "JewelcaseTools";
        type Type = super::Tools;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Tools {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    // Detection finished (Preferences and menus update).
                    Signal::builder("detected").build(),
                    // A message for the user (toast).
                    Signal::builder("message")
                        .param_types([String::static_type()])
                        .build(),
                    // A tool is needed but not set up (its name): the
                    // window offers the instructions in Preferences.
                    Signal::builder("missing")
                        .param_types([String::static_type()])
                        .build(),
                ]
            })
        }
    }
}

glib::wrapper! {
    pub struct Tools(ObjectSubclass<imp::Tools>);
}

impl Tools {
    pub fn new() -> Self {
        glib::Object::new()
    }

    pub fn start(&self) {
        let settings = gio::Settings::new(APP_ID);
        migrate_cdimport_settings(&settings);
        for key in [
            "lyrembed-path",
            "cdport-path",
            "lyrembed-server",
            "lyrembed-server-certificate",
        ] {
            settings.connect_changed(
                Some(key),
                glib::clone!(
                    #[weak(rename_to = tools)]
                    self,
                    move |_, _| tools.detect()
                ),
            );
        }
        let _ = self.imp().settings.set(settings);
        self.detect();
        self.watch_cds();
        self.watch_services();
    }

    fn settings(&self) -> &gio::Settings {
        self.imp().settings.get().expect("set in start()")
    }

    pub fn detected(&self) -> Detected {
        self.imp().detected.borrow().clone()
    }

    fn message(&self, text: &str) {
        self.emit_by_name::<()>("message", &[&text]);
    }

    // Detection (§10.0) ------------------------------------------------------

    pub fn detect(&self) {
        let overrides = (
            PathBuf::from(self.settings().string("lyrembed-path").as_str()),
            PathBuf::from(self.settings().string("cdport-path").as_str()),
        );
        let mut server = ServerSettings {
            address: self.settings().string("lyrembed-server").trim().to_owned(),
            key: None,
            certificates: self
                .settings()
                .string("lyrembed-server-certificate")
                .to_string(),
        };
        let generation = self.imp().detect_generation.get() + 1;
        self.imp().detect_generation.set(generation);
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = tools)]
            self,
            async move {
                if !server.address.is_empty() {
                    server.key = match crate::spotify::keyring::load_lyrembed_server_key().await {
                        Ok(key) => key.filter(|k| !k.trim().is_empty()),
                        Err(err) => {
                            tracing::warn!("Cannot read lyrembed's server key: {err}");
                            None
                        }
                    };
                }
                let detected = gio::spawn_blocking(move || {
                    // At the same time: each check starts a program or asks
                    // over the network.
                    std::thread::scope(|scope| {
                        let server = scope.spawn(|| detect_server(server));
                        let mut detected = detect(&overrides.0, &overrides.1);
                        detected.server = server.join().ok().flatten();
                        detected
                    })
                })
                .await
                .unwrap_or_default();
                // A changed path started a newer detection meanwhile.
                if tools.imp().detect_generation.get() != generation {
                    return;
                }
                tracing::info!("Companion tools: {detected:?}");
                let services = [
                    (PageTool::Cdport, detected.cdport.dbus),
                    (PageTool::Lyrembed, detected.lyrembed.dbus),
                ];
                tools.imp().detected.replace(detected);
                tools.check_unfinished_imports();
                for (tool, dbus) in services {
                    if dbus {
                        tools.adopt_service_run(tool);
                    }
                }
                tools.emit_by_name::<()>("detected", &[]);
            }
        ));
    }

    /// The lyrembed program (without D-Bus: `romanize --stdio`).
    pub fn lyrembed_path(&self) -> Option<PathBuf> {
        self.lyrembed().program.map(|t| t.path)
    }

    fn lyrembed(&self) -> Lyrembed {
        self.imp().detected.borrow().lyrembed.clone()
    }

    /// lyrembed can be used (over D-Bus, as a program, or on a server).
    pub fn lyrembed_usable(&self) -> bool {
        let detected = self.imp().detected.borrow();
        detected.lyrembed.usable() || detected.server_info().is_some()
    }

    /// lyrembed on a server, when it answered at the last detection.
    pub fn server(&self) -> Option<Server> {
        let detected = self.imp().detected.borrow();
        detected
            .server
            .as_ref()
            .filter(|found| found.info.is_ok())
            .map(|found| found.server.clone())
    }

    /// The server and the album's folder there, when the album is in its
    /// music folder.
    fn server_folder(&self, album_dir: &Path) -> Option<(Server, String)> {
        let detected = self.imp().detected.borrow();
        let found = detected.server.as_ref()?;
        let info = found.info.as_ref().ok()?;
        let here = self.settings().string("lyrembed-server-folder");
        let here = crate::tools::host_path(Path::new(here.trim()));
        let folder = lyrembed_server::folder_on_server(
            &host_path(album_dir),
            &info.music_folder,
            Some(&here),
        )?;
        Some((found.server.clone(), folder))
    }

    /// An album the server can't reach, with no lyrembed here: says so.
    fn not_on_server(&self) {
        let address = self
            .imp()
            .detected
            .borrow()
            .server
            .as_ref()
            .map(|s| s.server.address().to_owned())
            .unwrap_or_default();
        // Translators: {} is the server's address.
        self.message(
            &gettext("This album isn't in the music folder of lyrembed on {}")
                .replace("{}", &address),
        );
    }

    // Running tools ----------------------------------------------------------

    /// Starts a process; `on_line` gets stdout and stderr lines, `on_exit`
    /// the exit code (130 when stopped by a signal).
    fn spawn(
        &self,
        argv: &[OsString],
        on_line: impl Fn(&str) + Clone + 'static,
        on_exit: impl FnOnce(i32) + 'static,
    ) -> Option<gio::Subprocess> {
        let args: Vec<&OsStr> = argv.iter().map(OsString::as_os_str).collect();
        let process = match gio::Subprocess::newv(
            &args,
            gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE,
        ) {
            Ok(process) => process,
            Err(err) => {
                tracing::warn!("Cannot start {:?}: {err}", argv.first());
                self.message(&gettext("The tool couldn't be started"));
                return None;
            }
        };
        for pipe in [process.stdout_pipe(), process.stderr_pipe()]
            .into_iter()
            .flatten()
        {
            let on_line = on_line.clone();
            glib::spawn_future_local(async move {
                let stream = gio::DataInputStream::new(&pipe);
                // As bytes: a line that isn't UTF-8 (a file name in
                // Latin-1) mustn't end the reading, or the tool stalls
                // once the pipe is full.
                while let Ok(Some(bytes)) = stream.read_line_future(glib::Priority::DEFAULT).await {
                    let line = String::from_utf8_lossy(&bytes);
                    tracing::debug!("tool: {line}");
                    on_line(&line);
                }
            });
        }
        let waiting = process.clone();
        glib::spawn_future_local(async move {
            let _ = waiting.wait_future().await;
            let code = if waiting.has_exited() {
                waiting.exit_status()
            } else {
                130
            };
            on_exit(code);
        });
        Some(process)
    }

    /// Opens a tool's page: one at a time (§10.0).
    fn open_page(&self, start: PageStart) {
        let imp = self.imp();
        if imp.page_run.borrow().is_some() {
            // One at a time: offer to close the running one first.
            let open = imp.page_tool.get();
            glib::spawn_future_local(glib::clone!(
                #[weak(rename_to = tools)]
                self,
                async move {
                    if !tools.confirm_replace_page(open).await {
                        return;
                    }
                    if tools.imp().page_run.borrow().is_none() {
                        // It closed while the dialog was open: nothing
                        // to stop, the new one opens now.
                        tools.open_page(start);
                    } else {
                        tools.imp().pending_page.replace(Some(start));
                        tools.stop_page();
                    }
                }
            ));
            return;
        }
        match start {
            PageStart::Command {
                tool,
                argv,
                status,
                job,
            } => self.run_page_command(tool, &argv, status, job),
            PageStart::Service { tool, folder, job } => self.start_service_run(tool, folder, job),
            PageStart::Server { folder } => self.start_server_page(folder),
        }
    }

    fn run_page_command(&self, tool: PageTool, argv: &[OsString], status: String, job: PageJob) {
        let process = self.spawn(
            argv,
            glib::clone!(
                #[weak(rename_to = tools)]
                self,
                move |line| {
                    if let Some(url) = jewelcase_tools::page_url(line)
                        && tools.imp().page_url.borrow().is_none()
                    {
                        tools.imp().page_url.replace(Some(url));
                        tools.show_page();
                    }
                }
            ),
            glib::clone!(
                #[weak(rename_to = tools)]
                self,
                move |code| tools.page_closed(tool, code)
            ),
        );
        let Some(process) = process else { return };
        self.page_opened(tool, PageRun::Process(process), None, status, job);
        if tool == PageTool::Lyrembed {
            // lyrembed's editor plays the track in the page (§10.0).
            JewelcaseApplication::get().player().pause();
        }
    }

    fn page_opened(
        &self,
        tool: PageTool,
        run: PageRun,
        url: Option<String>,
        status: String,
        job: PageJob,
    ) {
        let imp = self.imp();
        if tool == PageTool::Cdport && job == PageJob::Main {
            // Only now, not when asked: the replace dialog may be
            // cancelled, or cdport not start.
            imp.import_started.set(Some(crate::metadata::now()));
        }
        imp.page_run.replace(Some(run));
        imp.page_tool.set(Some(tool));
        imp.page_url.replace(url);
        imp.page_generation.set(imp.page_generation.get() + 1);
        imp.stop_when_started.set(false);
        imp.page_status.replace(status);
        self.notify_page_status();
    }

    fn page_closed(&self, tool: PageTool, code: i32) {
        let imp = self.imp();
        imp.page_run.replace(None);
        imp.page_tool.set(None);
        imp.page_url.replace(None);
        imp.page_status.replace(String::new());
        self.notify_page_status();
        tracing::info!("{tool:?} page closed with {code}");
        let library = JewelcaseApplication::get().library();
        library.rescan();
        if tool == PageTool::Cdport {
            // cdport may have saved new settings (its folders on a first
            // run): asked again, unfinished imports included.
            self.detect();
        }
        if let Some(start) = imp.pending_page.take() {
            self.open_page(start);
        }
    }

    async fn confirm_replace_page(&self, open: Option<PageTool>) -> bool {
        let name = open.unwrap_or(PageTool::Lyrembed).name();
        let dialog = adw::AlertDialog::builder()
            // Translators: {} is a program name (lyrembed, cdport).
            .heading(gettext("Close the Open {} Page?").replace("{}", name))
            .body(gettext(
                "Only one tool page can be open at a time. Changes you haven't saved there are lost.",
            ))
            .close_response("cancel")
            .default_response("replace")
            .build();
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("replace", &gettext("_Close and Open New")),
        ]);
        dialog.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
        let window = JewelcaseApplication::get().active_window();
        dialog.choose_future(window.as_ref()).await == "replace"
    }

    /// Reopens the page's address (if the tab was lost). lyrembed's
    /// service opens its pages itself (their address isn't handed out).
    pub fn show_page(&self) {
        let imp = self.imp();
        if imp.page_tool.get() == Some(PageTool::Lyrembed)
            && let Some(PageRun::Service(run)) = imp.page_run.borrow().clone()
            && !run.is_empty()
        {
            glib::spawn_future_local(glib::clone!(
                #[weak(rename_to = tools)]
                self,
                async move {
                    let args = glib::Variant::tuple_from_iter([run.to_variant()]);
                    let reply = tools
                        .call_service(
                            PageTool::Lyrembed,
                            "ShowPage",
                            Some(args),
                            Some("(b)"),
                            10_000,
                        )
                        .await;
                    if !matches!(reply.map(|r| r.get::<(bool,)>()), Ok(Some((true,)))) {
                        tools.message(&gettext("lyrembed couldn't open your browser"));
                    }
                }
            ));
            return;
        }
        let Some(url) = imp.page_url.borrow().clone() else {
            return;
        };
        // Development aid for headless tests: never touch the real browser.
        if std::env::var_os("JEWELCASE_NO_BROWSER").is_some() {
            tracing::info!("Tool page (not opened): {url}");
            return;
        }
        let window = JewelcaseApplication::get().active_window();
        gtk::UriLauncher::new(&url).launch(window.as_ref(), gio::Cancellable::NONE, |result| {
            if let Err(err) = result {
                tracing::warn!("Cannot open the tool page: {err}");
            }
        });
    }

    /// Stops the tool with a page: SIGINT, never SIGKILL (§10.0), so
    /// cdport can finish cyanrip's log and remember where it was (over
    /// D-Bus, its Stop does the same).
    pub fn stop_page(&self) {
        let imp = self.imp();
        let Some(run) = imp.page_run.borrow().clone() else {
            return;
        };
        match run {
            PageRun::Process(process) => process.send_signal(SIGINT),
            // The service hasn't answered yet: stopped once it has.
            PageRun::Service(id) if id.is_empty() => imp.stop_when_started.set(true),
            PageRun::Service(id) => {
                if let Some(tool) = imp.page_tool.get() {
                    self.stop_service_run(tool, id);
                }
            }
            PageRun::Server(id) if id.is_empty() => imp.stop_when_started.set(true),
            PageRun::Server(id) => self.stop_server_page(id),
        }
        let generation = imp.page_generation.get();
        glib::timeout_add_seconds_local_once(
            10,
            glib::clone!(
                #[weak(rename_to = tools)]
                self,
                move || {
                    let imp = tools.imp();
                    if imp.page_run.borrow().is_some() && imp.page_generation.get() == generation {
                        tracing::info!("The tool page is still finishing");
                        tools.message(&gettext("The tool is still finishing; it stops by itself"));
                    }
                }
            ),
        );
    }

    /// A tool with a page runs (a CD import, lyrembed's page).
    pub fn page_running(&self) -> bool {
        self.imp().page_run.borrow().is_some()
    }

    /// The running page tool ends when Jewelcase quits (one Jewelcase
    /// started; runs over D-Bus go on).
    pub fn page_needs_jewelcase(&self) -> bool {
        matches!(*self.imp().page_run.borrow(), Some(PageRun::Process(_)))
    }

    // lyrembed (§10.1) -------------------------------------------------------

    /// "Check & Edit in lyrembed…": the album folder's page.
    pub fn lyrembed_page(&self, album_dir: &Path) {
        if let Some((_, folder)) = self.server_folder(album_dir) {
            self.open_page(PageStart::Server { folder });
            return;
        }
        let lyrembed = self.lyrembed();
        if !lyrembed.usable() && self.server().is_some() {
            self.not_on_server();
            return;
        }
        if lyrembed.dbus {
            self.open_page(PageStart::Service {
                tool: PageTool::Lyrembed,
                folder: Some(album_dir.to_path_buf()),
                job: PageJob::Main,
            });
            return;
        }
        let Some(program) = lyrembed.program.map(|p| p.path) else {
            self.missing_tool("lyrembed");
            return;
        };
        self.open_page(PageStart::Command {
            tool: PageTool::Lyrembed,
            argv: lyrembed::page_args(&program, album_dir),
            status: PageTool::Lyrembed.status(),
            job: PageJob::Main,
        });
    }

    /// "Find Lyrics Automatically": `lyrembed --auto` (or its service's
    /// FetchLyrics), one album folder per call, one job at a time.
    pub fn find_lyrics(&self, album_dir: &Path) {
        if !self.lyrembed_usable() {
            self.missing_tool("lyrembed");
            return;
        }
        let imp = self.imp();
        if !imp.auto_queue.borrow().iter().any(|d| d == album_dir) {
            imp.auto_queue
                .borrow_mut()
                .push_back(album_dir.to_path_buf());
        }
        self.update_lyrics_jobs();
        self.run_next_lyrics_job();
    }

    fn update_lyrics_jobs(&self) {
        let imp = self.imp();
        let jobs = imp.auto_queue.borrow().len() as u32 + u32::from(imp.auto_running.get());
        if imp.lyrics_jobs.replace(jobs) != jobs {
            self.notify_lyrics_jobs();
        }
    }

    fn run_next_lyrics_job(&self) {
        let imp = self.imp();
        if imp.auto_running.get() {
            return;
        }
        let Some(dir) = imp.auto_queue.borrow_mut().pop_front() else {
            return;
        };
        let lyrembed = self.lyrembed();
        imp.auto_running.set(true);
        self.update_lyrics_jobs();
        if let Some((server, folder)) = self.server_folder(&dir) {
            self.fetch_lyrics_on_server(server, folder);
            return;
        }
        if lyrembed.dbus {
            self.fetch_lyrics_over_dbus(dir, lyrembed.program.map(|p| p.path));
            return;
        }
        if lyrembed.program.is_none() && self.server().is_some() {
            // Only the server, and this album isn't there: the next one.
            self.not_on_server();
            imp.auto_running.set(false);
            self.update_lyrics_jobs();
            self.run_next_lyrics_job();
            return;
        }
        let Some(program) = lyrembed.program.map(|p| p.path) else {
            // lyrembed is gone: none of the waiting searches can run.
            imp.auto_queue.borrow_mut().clear();
            imp.auto_running.set(false);
            self.update_lyrics_jobs();
            self.missing_tool("lyrembed");
            return;
        };
        self.fetch_lyrics_with(&program, &dir);
    }

    /// `lyrembed <dir> --auto`.
    fn fetch_lyrics_with(&self, program: &Path, dir: &Path) {
        let imp = self.imp();
        let process = self.spawn(
            &lyrembed::auto_args(program, dir),
            |_| {},
            glib::clone!(
                #[weak(rename_to = tools)]
                self,
                move |code| {
                    tools.imp().auto_running.set(false);
                    tools.update_lyrics_jobs();
                    tools.lyrics_job_done(code);
                    tools.run_next_lyrics_job();
                }
            ),
        );
        if process.is_none() {
            imp.auto_running.set(false);
            self.update_lyrics_jobs();
            self.run_next_lyrics_job();
        }
    }

    /// lyrembed's FetchLyrics. It only searches inside the music folder;
    /// elsewhere the program does it, when Jewelcase sees it.
    fn fetch_lyrics_over_dbus(&self, dir: PathBuf, program: Option<PathBuf>) {
        let args = fetch_lyrics_args(&dir);
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = tools)]
            self,
            async move {
                let reply = tools
                    .call_service(
                        PageTool::Lyrembed,
                        "FetchLyrics",
                        Some(args),
                        Some("(s)"),
                        10_000,
                    )
                    .await;
                match reply.map(|r| r.get::<(String,)>()) {
                    Ok(Some((run,))) => {
                        tracing::info!("lyrembed lyrics search {run} on {}", dir.display());
                        tools.imp().auto_run.replace(Some(run.clone()));
                        tools.check_early_finished(PageTool::Lyrembed, &run);
                    }
                    Ok(None) => tools.lyrics_job_ended(None),
                    Err(mut err) => {
                        gio::DBusError::strip_remote_error(&mut err);
                        tracing::info!("lyrembed's FetchLyrics: {err}");
                        if let Some(program) = program {
                            tools.fetch_lyrics_with(&program, &dir);
                        } else {
                            tools.message(err.message());
                            tools.lyrics_job_ended(None);
                        }
                    }
                }
            }
        ));
    }

    /// A lyrics search over D-Bus ended (`None`: it didn't start).
    fn lyrics_job_ended(&self, code: Option<i32>) {
        let imp = self.imp();
        imp.auto_run.replace(None);
        imp.auto_server_run.replace(None);
        imp.auto_running.set(false);
        self.update_lyrics_jobs();
        if let Some(code) = code {
            self.lyrics_job_done(code);
        }
        self.run_next_lyrics_job();
    }

    fn lyrics_job_done(&self, code: i32) {
        let text = match lyrembed::auto_result(code) {
            // 0 may also mean nothing confident was found; the rescan shows.
            AutoResult::Done => gettext("Lyrics search finished"),
            AutoResult::SomeFailed => gettext("Some files couldn't be updated by lyrembed"),
            AutoResult::Unusable => gettext("lyrembed can't use this folder"),
            AutoResult::Cancelled => gettext("Lyrics search stopped"),
            AutoResult::Other(_) => gettext("lyrembed failed"),
        };
        self.message(&text);
        JewelcaseApplication::get().library().rescan();
    }

    // lyrembed on a server (§10.1) -------------------------------------------

    /// `--auto` on the server, followed until its exit code comes: then the
    /// library is read again (the file watcher misses the server's writes).
    fn fetch_lyrics_on_server(&self, server: Server, folder: String) {
        let weak = self.downgrade();
        glib::spawn_future_local(async move {
            let asked = server.clone();
            let started = gio::spawn_blocking(move || asked.start_run(&folder))
                .await
                .unwrap_or_else(|_| Err(ServerError::Answer("the request failed".into())));
            let Some(tools) = weak.upgrade() else { return };
            let run = match started {
                Ok(run) => run,
                Err(err) => {
                    tracing::info!("lyrembed on {}: {err}", server.address());
                    tools.message(&server_message(&err));
                    tools.lyrics_job_ended(None);
                    return;
                }
            };
            tracing::info!("lyrembed lyrics search {run} on {}", server.address());
            tools.imp().auto_server_run.replace(Some(run.clone()));
            drop(tools);
            let mut misses = 0;
            loop {
                glib::timeout_future_seconds(SERVER_RUN_POLL_S).await;
                let asked = server.clone();
                let id = run.clone();
                let state = gio::spawn_blocking(move || asked.run_exit_code(&id))
                    .await
                    .unwrap_or_else(|_| Err(ServerError::Answer("the request failed".into())));
                let Some(tools) = weak.upgrade() else { return };
                if tools.imp().auto_server_run.borrow().as_deref() != Some(run.as_str()) {
                    return;
                }
                match state {
                    Ok(None) => misses = 0,
                    Ok(Some(code)) => {
                        tracing::info!("lyrembed lyrics search {run} finished with {code}");
                        tools.lyrics_job_ended(Some(code));
                        return;
                    }
                    // Gone from the server (restarted): it ended unseen.
                    Err(ServerError::NotFound(_)) => {
                        tools.lyrics_job_ended(Some(-1));
                        return;
                    }
                    Err(err) => {
                        misses += 1;
                        tracing::debug!("lyrembed's run {run}: {err}");
                        if misses >= SERVER_RUN_MISSES {
                            tracing::warn!(
                                "lyrembed on {} stopped answering: {err}",
                                server.address()
                            );
                            tools.message(&server_message(&err));
                            tools.lyrics_job_ended(Some(-1));
                            return;
                        }
                    }
                }
            }
        });
    }

    /// lyrembed's page on the server: opened in the browser, followed until
    /// its Done (then the library is read again).
    fn start_server_page(&self, folder: String) {
        let Some(server) = self.server() else {
            self.not_on_server();
            return;
        };
        self.page_opened(
            PageTool::Lyrembed,
            PageRun::Server(String::new()),
            None,
            PageTool::Lyrembed.status(),
            PageJob::Main,
        );
        // lyrembed's editor plays the track in the page (§10.0).
        JewelcaseApplication::get().player().pause();
        let generation = self.imp().page_generation.get();
        let weak = self.downgrade();
        glib::spawn_future_local(async move {
            let asked = server.clone();
            let opened = gio::spawn_blocking(move || asked.open_page(&folder))
                .await
                .unwrap_or_else(|_| Err(ServerError::Answer("the request failed".into())));
            let Some(tools) = weak.upgrade() else { return };
            let imp = tools.imp();
            if imp.page_generation.get() != generation {
                return;
            }
            match opened {
                Ok(page) => {
                    tracing::info!("lyrembed page {} on {}", page.id, server.address());
                    imp.page_run.replace(Some(PageRun::Server(page.id.clone())));
                    imp.page_url.replace(Some(page.url));
                    if imp.stop_when_started.take() {
                        tools.stop_server_page(page.id);
                        return;
                    }
                    tools.show_page();
                    tools.follow_server_page(server, page.id, generation);
                }
                Err(err) => {
                    tracing::warn!(
                        "lyrembed on {} couldn't open a page: {err}",
                        server.address()
                    );
                    tools.page_closed(PageTool::Lyrembed, -1);
                    tools.message(&server_message(&err));
                }
            }
        });
    }

    /// Asks the server whether the page is still open; its end (Done, or
    /// gone after a day without contact) closes it here.
    fn follow_server_page(&self, server: Server, page: String, generation: u64) {
        let weak = self.downgrade();
        glib::spawn_future_local(async move {
            loop {
                glib::timeout_future_seconds(SERVER_PAGE_POLL_S).await;
                let still_ours = |tools: &Tools| {
                    let imp = tools.imp();
                    imp.page_generation.get() == generation
                        && matches!(&*imp.page_run.borrow(), Some(PageRun::Server(id)) if *id == page)
                };
                match weak.upgrade() {
                    Some(tools) if still_ours(&tools) => {}
                    _ => return,
                }
                let asked = server.clone();
                let id = page.clone();
                let state = gio::spawn_blocking(move || asked.page(&id)).await;
                let Some(tools) = weak.upgrade() else { return };
                if !still_ours(&tools) {
                    return;
                }
                match state {
                    Ok(Ok(Some(_))) => {}
                    Ok(Ok(None)) => {
                        tracing::info!("lyrembed page {page} is done");
                        tools.page_closed(PageTool::Lyrembed, 0);
                        return;
                    }
                    // Not reachable for now: asked again (Stop ends it here).
                    Ok(Err(err)) => tracing::debug!("lyrembed page {page}: {err}"),
                    Err(_) => {}
                }
            }
        });
    }

    /// Stop on a server page: ends it there, as its Done would.
    fn stop_server_page(&self, page: String) {
        let Some(server) = self
            .imp()
            .detected
            .borrow()
            .server
            .as_ref()
            .map(|found| found.server.clone())
        else {
            self.page_closed(PageTool::Lyrembed, 130);
            return;
        };
        let weak = self.downgrade();
        glib::spawn_future_local(async move {
            let id = page.clone();
            let stopped = gio::spawn_blocking(move || server.stop_page(&id))
                .await
                .unwrap_or_else(|_| Err(ServerError::Answer("the request failed".into())));
            let Some(tools) = weak.upgrade() else { return };
            if let Err(err) = &stopped {
                tracing::warn!("lyrembed page {page} couldn't be ended: {err}");
                tools.message(&server_message(err));
            }
            // Here it ends either way: a server that doesn't answer mustn't
            // keep the status bar.
            if matches!(&*tools.imp().page_run.borrow(), Some(PageRun::Server(id)) if *id == page) {
                tools.page_closed(PageTool::Lyrembed, 130);
            }
        });
    }

    // cdport (§10.2) ---------------------------------------------------------

    fn cdport(&self) -> Cdport {
        self.imp().detected.borrow().cdport.clone()
    }

    /// The library folder to hand cdport (`None`: its own is in the
    /// player's folders).
    fn cdport_library(&self, config: &cdport::Config) -> Option<PathBuf> {
        cdport_library_of(config, &library_folders::load(self.settings()))
    }

    /// "Import CD…"
    pub fn import_cd(&self) {
        self.start_import(None);
    }

    /// "Continue" an unfinished import (the first one).
    pub fn continue_import(&self) {
        let Some(dir) = self.imp().unfinished.borrow().first().cloned() else {
            return;
        };
        self.start_import(Some(dir));
    }

    fn start_import(&self, folder: Option<PathBuf>) {
        let cdport = self.cdport();
        if !cdport.usable() {
            self.missing_tool("cdport");
            return;
        }
        if cdport.dbus {
            self.open_page(PageStart::Service {
                tool: PageTool::Cdport,
                folder,
                job: PageJob::Main,
            });
            return;
        }
        let Some(program) = cdport.program.map(|p| p.path) else {
            return;
        };
        // Read now: cdport may have changed its settings since detection.
        let library = self.cdport_library(&cdport::Config::read());
        let argv = match folder {
            Some(dir) => cdport::continue_args(&program, &dir, library.as_deref()),
            None => cdport::import_args(&program, library.as_deref()),
        };
        self.open_page(PageStart::Command {
            tool: PageTool::Cdport,
            argv,
            status: PageTool::Cdport.status(),
            job: PageJob::Main,
        });
    }

    /// When the last import started, for the "New album" toast.
    pub fn import_started(&self) -> Option<i64> {
        self.imp().import_started.get()
    }

    pub fn forget_import(&self) {
        self.imp().import_started.set(None);
    }

    fn check_unfinished_imports(&self) {
        let cdport = self.cdport();
        if cdport.dbus {
            glib::spawn_future_local(glib::clone!(
                #[weak(rename_to = tools)]
                self,
                async move {
                    let reply = tools
                        .call_service(
                            PageTool::Cdport,
                            "UnfinishedAlbums",
                            None,
                            Some("(as)"),
                            10_000,
                        )
                        .await;
                    match reply.map(|r| r.get::<(Vec<String>,)>()) {
                        Ok(Some((folders,))) => {
                            tools.set_unfinished(folders.into_iter().map(PathBuf::from).collect());
                        }
                        Ok(None) => {}
                        Err(err) => tracing::info!("cdport's unfinished albums: {err}"),
                    }
                }
            ));
            return;
        }
        if cdport.program.is_none() {
            return;
        }
        let Some(work_dir) = cdport.config.work_dir else {
            return;
        };
        self.set_unfinished(cdport::unfinished_imports(&work_dir));
    }

    fn set_unfinished(&self, found: Vec<PathBuf>) {
        let count = found.len() as u32;
        self.imp().unfinished.replace(found);
        if self.imp().unfinished_imports.replace(count) != count {
            self.notify_unfinished_imports();
        }
    }

    // The tools over D-Bus -----------------------------------------------------

    /// Follows the tools' runs: their end (`Finished`), and a service going
    /// away while one of ours runs (it would have crashed).
    fn watch_services(&self) {
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = tools)]
            self,
            async move {
                let bus = match gio::bus_get_future(gio::BusType::Session).await {
                    Ok(bus) => bus,
                    Err(err) => {
                        tracing::warn!("No session bus for the companion tools: {err}");
                        return;
                    }
                };
                for tool in [PageTool::Cdport, PageTool::Lyrembed] {
                    let finished = bus.subscribe_to_signal(
                        Some(tool.bus_name()),
                        Some(tool.interface()),
                        Some("Finished"),
                        Some(tool.object_path()),
                        None,
                        gio::DBusSignalFlags::NONE,
                        glib::clone!(
                            #[weak]
                            tools,
                            move |signal| {
                                // (run, exit code, …): cdport adds the album.
                                let parameters = signal.parameters;
                                if parameters.n_children() < 2 {
                                    return;
                                }
                                let run = parameters.child_value(0).get::<String>();
                                let code = parameters.child_value(1).get::<i32>();
                                if let (Some(run), Some(code)) = (run, code) {
                                    tools.service_run_finished(tool, &run, code);
                                }
                            }
                        ),
                    );
                    tools.imp().finished_signals.borrow_mut().push(finished);
                    gio::bus_watch_name_on_connection(
                        &bus,
                        tool.bus_name(),
                        gio::BusNameWatcherFlags::NONE,
                        |_, _, _| {},
                        glib::clone!(
                            #[weak]
                            tools,
                            move |_, _| tools.service_gone(tool)
                        ),
                    );
                }
                let _ = tools.imp().bus.set(bus);
            }
        ));
    }

    async fn call_service(
        &self,
        tool: PageTool,
        method: &str,
        args: Option<glib::Variant>,
        reply: Option<&str>,
        timeout_ms: i32,
    ) -> Result<glib::Variant, glib::Error> {
        let bus = match self.imp().bus.get() {
            Some(bus) => bus.clone(),
            None => gio::bus_get_future(gio::BusType::Session).await?,
        };
        bus.call_future(
            Some(tool.bus_name()),
            tool.object_path(),
            tool.interface(),
            method,
            args.as_ref(),
            reply.and_then(|r| glib::VariantTy::new(r).ok()),
            gio::DBusCallFlags::NONE,
            timeout_ms,
        )
        .await
    }

    /// The running page is this run of `tool`'s service.
    fn is_page_run(&self, tool: PageTool, run: &str) -> bool {
        let imp = self.imp();
        imp.page_tool.get() == Some(tool)
            && matches!(&*imp.page_run.borrow(), Some(PageRun::Service(id)) if id == run)
    }

    /// cdport's `Import` or `EditTags` (the page's address comes back,
    /// Jewelcase opens it) or lyrembed's `OpenPage` (it opens the page
    /// itself).
    fn start_service_run(&self, tool: PageTool, folder: Option<PathBuf>, job: PageJob) {
        let status = match job {
            PageJob::EditTags => edit_tags_status(),
            PageJob::Main => tool.status(),
        };
        self.page_opened(tool, PageRun::Service(String::new()), None, status, job);
        if tool == PageTool::Lyrembed {
            // lyrembed's editor plays the track in the page (§10.0).
            JewelcaseApplication::get().player().pause();
        }
        let generation = self.imp().page_generation.get();
        let folder_text = folder
            .as_ref()
            .map(|f| host_path(f).to_string_lossy().into_owned())
            .unwrap_or_default();
        let (method, args, reply) = match tool {
            PageTool::Cdport if job == PageJob::EditTags => (
                "EditTags",
                glib::Variant::tuple_from_iter([
                    folder_text.to_variant(),
                    glib::VariantDict::new(None).end(),
                ]),
                "(ss)",
            ),
            PageTool::Cdport => {
                let options = glib::VariantDict::new(None);
                if let Some(library) = self.cdport_library(&self.cdport().config) {
                    options.insert("Library", library.to_string_lossy().as_ref());
                }
                if folder.is_some() {
                    options.insert("Folder", folder_text.as_str());
                }
                (
                    "Import",
                    glib::Variant::tuple_from_iter([options.end()]),
                    "(ss)",
                )
            }
            PageTool::Lyrembed => (
                "OpenPage",
                glib::Variant::tuple_from_iter([folder_text.to_variant()]),
                "(sb)",
            ),
        };
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = tools)]
            self,
            async move {
                let reply = tools
                    .call_service(tool, method, Some(args), Some(reply), START_TIMEOUT_MS)
                    .await;
                let imp = tools.imp();
                if imp.page_generation.get() != generation {
                    return;
                }
                let started = reply.map(|reply| {
                    let run = reply.child_value(0).get::<String>();
                    // cdport: the address; lyrembed: whether it opened.
                    let second = reply.child_value(1);
                    (run, second.get::<String>(), second.get::<bool>())
                });
                match started {
                    Ok((Some(run), url, opened)) => {
                        tracing::info!("{} run {run} started", tool.name());
                        imp.page_run.replace(Some(PageRun::Service(run.clone())));
                        imp.page_url.replace(url);
                        if imp.stop_when_started.take() {
                            tools.stop_service_run(tool, run.clone());
                        } else if tool == PageTool::Cdport {
                            tools.show_page();
                        } else if opened == Some(false) {
                            tools.message(&gettext("lyrembed couldn't open your browser"));
                        }
                        tools.check_early_finished(tool, &run);
                    }
                    Ok(_) => tools.page_closed(tool, -1),
                    Err(mut err) => {
                        gio::DBusError::strip_remote_error(&mut err);
                        tracing::warn!("{} couldn't start: {err}", tool.name());
                        tools.page_closed(tool, -1);
                        // Translators: {tool} is a program name, {message} its own message.
                        tools.message(
                            &gettext("{tool} couldn't start: {message}")
                                .replace("{tool}", tool.name())
                                .replace("{message}", err.message()),
                        );
                    }
                }
            }
        ));
    }

    fn stop_service_run(&self, tool: PageTool, run: String) {
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = tools)]
            self,
            async move {
                let args = glib::Variant::tuple_from_iter([run.to_variant()]);
                if let Err(err) = tools
                    .call_service(tool, "Stop", Some(args), None, 10_000)
                    .await
                {
                    // Ended meanwhile (UnknownRun): nothing to stop.
                    tracing::info!("{}'s Stop: {err}", tool.name());
                    if tools.is_page_run(tool, &run) {
                        tools.page_closed(tool, -1);
                    }
                }
            }
        ));
    }

    fn service_run_finished(&self, tool: PageTool, run: &str, code: i32) {
        if self.is_page_run(tool, run) {
            tracing::info!("{} run {run} finished with {code}", tool.name());
            self.page_closed(tool, code);
        } else if tool == PageTool::Lyrembed && self.imp().auto_run.borrow().as_deref() == Some(run)
        {
            tracing::info!("lyrembed lyrics search {run} finished with {code}");
            self.lyrics_job_ended(Some(code));
        } else {
            // Perhaps one of ours whose start reply isn't handled yet (or
            // another program's): kept for a moment.
            let mut early = self.imp().early_finished.borrow_mut();
            early.push_back((tool, run.to_owned(), code));
            if early.len() > 8 {
                early.pop_front();
            }
        }
    }

    /// A run of ours that started: if it already ended, now's its end.
    fn check_early_finished(&self, tool: PageTool, run: &str) {
        let ended = {
            let mut early = self.imp().early_finished.borrow_mut();
            let at = early.iter().position(|(t, r, _)| *t == tool && r == run);
            at.and_then(|at| early.remove(at))
        };
        if let Some((_, _, code)) = ended {
            self.service_run_finished(tool, run, code);
        }
    }

    /// A service went away: its runs of ours ended with it.
    fn service_gone(&self, tool: PageTool) {
        let imp = self.imp();
        let page = imp.page_tool.get() == Some(tool)
            && matches!(&*imp.page_run.borrow(), Some(PageRun::Service(id)) if !id.is_empty());
        if page {
            tracing::warn!("{}'s D-Bus service went away during a run", tool.name());
            self.page_closed(tool, -1);
        }
        if tool == PageTool::Lyrembed && imp.auto_run.borrow().is_some() {
            tracing::warn!("lyrembed's D-Bus service went away during a lyrics search");
            self.lyrics_job_ended(Some(-1));
        }
    }

    /// A page run still going (Jewelcase was restarted meanwhile): shown in
    /// the status bar again, so it can be shown and stopped.
    fn adopt_service_run(&self, tool: PageTool) {
        if self.page_running() {
            return;
        }
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = tools)]
            self,
            async move {
                let (signature, kind_at) = match tool {
                    // (run, address)
                    PageTool::Cdport => ("(a(ss))", None),
                    // (run, kind, folder)
                    PageTool::Lyrembed => ("(a(sss))", Some(1)),
                };
                let Ok(reply) = tools
                    .call_service(tool, "Runs", None, Some(signature), 10_000)
                    .await
                else {
                    return;
                };
                let runs = reply.child_value(0);
                let found = (0..runs.n_children())
                    .map(|i| runs.child_value(i))
                    .find(|run| {
                        kind_at.is_none_or(|at| {
                            run.child_value(at).get::<String>().as_deref() == Some("page")
                        })
                    });
                let Some(found) = found else {
                    return;
                };
                let Some(run) = found.child_value(0).get::<String>() else {
                    return;
                };
                if tools.page_running() {
                    return;
                }
                // cdport hands out the page's address, lyrembed doesn't.
                let url = match tool {
                    PageTool::Cdport => found.child_value(1).get::<String>(),
                    PageTool::Lyrembed => None,
                };
                tracing::info!("{} run {run} is still going", tool.name());
                // An import or a tag edit: can't be told apart; taken
                // for an import, as before cdport could edit tags alone.
                tools.page_opened(
                    tool,
                    PageRun::Service(run),
                    url,
                    tool.status(),
                    PageJob::Main,
                );
            }
        ));
    }

    /// Preferences' "Set Up": `<tool> --install-dbus-service`, then a new
    /// detection.
    pub fn set_up_service(&self, tool: PageTool) {
        let (program, arg) = match tool {
            PageTool::Cdport => (self.cdport().program, cdport::SERVICE_ARG),
            PageTool::Lyrembed => (self.lyrembed().program, lyrembed::SERVICE_ARG),
        };
        let Some(program) = program.map(|p| p.path) else {
            return;
        };
        let argv = vec![program.into_os_string(), arg.into()];
        self.spawn(
            &argv,
            |_| {},
            glib::clone!(
                #[weak(rename_to = tools)]
                self,
                move |code| {
                    // Translators: {} is a program name (lyrembed, cdport).
                    if code == 0 {
                        tools.message(
                            &gettext("{}'s D-Bus service is set up").replace("{}", tool.name()),
                        );
                    } else {
                        tracing::warn!("{} --install-dbus-service exited with {code}", tool.name());
                        tools.message(
                            &gettext("{}'s D-Bus service couldn't be set up")
                                .replace("{}", tool.name()),
                        );
                    }
                    tools.detect();
                }
            ),
        );
    }

    /// Audio CDs via GIO (`x-content/audio-cdda`).
    fn watch_cds(&self) {
        let monitor = gio::VolumeMonitor::get();
        let update = glib::clone!(
            #[weak(rename_to = tools)]
            self,
            move || tools.update_cd_present()
        );
        let on_mount = update.clone();
        monitor.connect_mount_added(move |_, _| on_mount());
        let on_unmount = update.clone();
        monitor.connect_mount_removed(move |_, _| on_unmount());
        let _ = self.imp().volume_monitor.set(monitor);
        update();
    }

    fn update_cd_present(&self) {
        let Some(monitor) = self.imp().volume_monitor.get() else {
            return;
        };
        let mounts = monitor.mounts();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = tools)]
            self,
            async move {
                let mut present = false;
                for mount in mounts {
                    if let Ok(types) = mount.guess_content_type_future(false).await
                        && types.iter().any(|t| t == "x-content/audio-cdda")
                    {
                        present = true;
                    }
                }
                if tools.imp().cd_present.replace(present) != present {
                    tools.notify_cd_present();
                }
            }
        ));
    }

    // Tag editor (§10.3) -----------------------------------------------------

    /// The chosen tag editor; cdport's by default, and always in a Flatpak
    /// (it can't start the others, cdport it reaches over D-Bus).
    pub fn editor(&self) -> Editor {
        if crate::config::is_flatpak() {
            return Editor::Cdport;
        }
        let settings = self.settings();
        Editor::from_name(
            &settings.string("tag-editor"),
            &settings.string("tag-editor-command"),
        )
    }

    /// Opens files in the tag editor; saved changes arrive via inotify.
    pub fn edit_tags(&self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        let editor = self.editor();
        if editor == Editor::Cdport {
            self.edit_tags_in_cdport(&files);
            return;
        }
        let ear_tag_known = self.imp().detected.borrow().ear_tag;
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = tools)]
            self,
            async move {
                // Ear Tag may have been installed meanwhile (from the
                // "Install" offer below): asked again before offering it.
                if editor == Editor::EarTag && !ear_tag_known {
                    let installed = gio::spawn_blocking(ear_tag_installed)
                        .await
                        .unwrap_or(false);
                    if !installed {
                        // "Install Ear Tag…": GNOME Software.
                        crate::spotify::open_in_browser(editor::EAR_TAG_INSTALL_URI);
                        return;
                    }
                    tools.imp().detected.borrow_mut().ear_tag = true;
                }
                let templates = editor.templates();
                let command = gio::spawn_blocking(move || {
                    templates
                        .iter()
                        .find_map(|t| runnable(t))
                        .map(|t| editor::expand(&t, &files))
                })
                .await
                .ok()
                .flatten();
                let Some(command) = command else {
                    tools.message(&gettext("{} isn't installed").replace("{}", editor.name()));
                    return;
                };
                let argv: Vec<OsString> = command.into_iter().map(OsString::from).collect();
                // Nothing to wait for, but an editor that fails right away
                // (e.g. Flatpak's sandbox setup) shouldn't do so silently.
                let started = std::time::Instant::now();
                let name = editor.name().to_owned();
                tools.spawn(
                    &argv,
                    |_| {},
                    glib::clone!(
                        #[weak]
                        tools,
                        move |code| {
                            if code == 0 {
                                return;
                            }
                            tracing::info!("Tag editor exited with {code}");
                            if started.elapsed() < std::time::Duration::from_secs(5) {
                                tools.message(
                                    &gettext("{} couldn't be opened").replace("{}", &name),
                                );
                            }
                        }
                    ),
                );
            }
        ));
    }

    /// cdport's tag editor on the files' album folder, a page like an
    /// import's (one page at a time), one folder at a time. Which files it
    /// can edit is cdport's to say (its service refuses with a reason,
    /// shown here; the program says so on its page), so a cdport that
    /// takes more formats needs nothing here.
    fn edit_tags_in_cdport(&self, files: &[PathBuf]) {
        let mut folders: Vec<&Path> = Vec::new();
        for folder in files.iter().filter_map(|f| f.parent()) {
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        let Some(folder) = folders.first().map(|f| f.to_path_buf()) else {
            return;
        };
        let cdport = self.cdport();
        if !cdport.usable() {
            self.missing_tool("cdport");
            return;
        }
        if folders.len() > 1 {
            // An artist's albums, or an album in disc folders.
            let name = folder
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            // Translators: {} is a folder name.
            self.message(
                &gettext("cdport's tag editor opens one folder at a time: “{}” first")
                    .replace("{}", &name),
            );
        }
        if cdport.dbus {
            self.open_page(PageStart::Service {
                tool: PageTool::Cdport,
                folder: Some(folder),
                job: PageJob::EditTags,
            });
            return;
        }
        let Some(program) = cdport.program.map(|p| p.path) else {
            return;
        };
        self.open_page(PageStart::Command {
            tool: PageTool::Cdport,
            argv: cdport::edit_tags_args(&program, &folder),
            status: edit_tags_status(),
            job: PageJob::EditTags,
        });
    }

    /// The window offers the instructions (Preferences › Integrations).
    fn missing_tool(&self, name: &str) {
        self.emit_by_name::<()>("missing", &[&name]);
        // Looked for again, so it's found once installed (no restart).
        self.detect();
    }
}

impl Default for Tools {
    fn default() -> Self {
        Self::new()
    }
}

/// The status bar while cdport's tag editor is open.
fn edit_tags_status() -> String {
    gettext("Editing tags with cdport")
}

/// The settings under cdport's old name (cdimport) carried over to cdport's
/// keys, once: the old keys are reset afterwards.
fn migrate_cdimport_settings(settings: &gio::Settings) {
    let path = settings.string("cdimport-path");
    if !path.is_empty() {
        if settings.string("cdport-path").is_empty() {
            let _ = settings.set_string("cdport-path", &path);
        }
        settings.reset("cdimport-path");
    }
    if settings.boolean("cdimport-folder-offered") {
        let _ = settings.set_boolean("cdport-folder-offered", true);
        settings.reset("cdimport-folder-offered");
    }
}

/// Runs on a background thread: find the tools and ask their versions.
/// The companion programs and services, each checked on its own thread:
/// every check starts a Python program or service (lyrembed's `--version`
/// alone takes 0.3 s), and one after another they added up to about a second.
fn detect(lyrembed_override: &Path, cdport_override: &Path) -> Detected {
    let probe = |name: &str, path: &Path| -> Option<ToolInfo> {
        let path = find_program(name, Some(path).filter(|p| !p.as_os_str().is_empty()))?;
        let version = run_for_output(&[path.as_os_str(), OsStr::new("--version")])
            .as_deref()
            .and_then(parse_version);
        Some(ToolInfo { path, version })
    };
    std::thread::scope(|scope| {
        let cdport = scope.spawn(|| detect_cdport(|| probe(cdport::PROGRAM, cdport_override)));
        let ear_tag = scope.spawn(ear_tag_installed);
        let lyrembed = detect_lyrembed(|| probe("lyrembed", lyrembed_override));
        // Without D-Bus, romanizing needs `romanize --stdio`.
        let romanize_help = lyrembed
            .program
            .as_ref()
            .filter(|_| !lyrembed.dbus)
            .and_then(|tool| {
                run_for_output(&[
                    tool.path.as_os_str(),
                    OsStr::new("romanize"),
                    OsStr::new("--help"),
                ])
            });
        let romanize_stdio = romanize_help
            .as_deref()
            .is_some_and(lyrembed::supports_romanize_stdio);
        Detected {
            cdport: cdport.join().unwrap_or_default(),
            lyrembed,
            romanize_stdio,
            romanize_stdio_cantonese: romanize_stdio
                && romanize_help
                    .as_deref()
                    .is_some_and(lyrembed::understands_cantonese_hint),
            ear_tag: ear_tag.join().unwrap_or(false),
            server: None,
        }
    })
}

/// lyrembed on a server (a worker thread): its information, or why it can't
/// be used. `None` without an address.
fn detect_server(settings: ServerSettings) -> Option<ServerFound> {
    if settings.address.is_empty() {
        return None;
    }
    let key = settings.key.unwrap_or_default();
    let server = match Server::new(&settings.address, key.trim(), &settings.certificates) {
        Ok(server) => server,
        Err(err) => {
            // Kept so Preferences can say what's wrong; nothing asks it.
            let unusable = Server::new("https://invalid", "", "").ok()?;
            return Some(ServerFound {
                server: unusable,
                info: Err(server_error_text(&err)),
            });
        }
    };
    let info = if key.trim().is_empty() {
        Err(gettext("Enter Jewelcase’s key for it"))
    } else {
        server.info().map_err(|err| server_error_text(&err))
    };
    if let Err(why) = &info {
        tracing::info!("lyrembed on {}: {why}", server.address());
    }
    Some(ServerFound { server, info })
}

/// A server's refusal or silence, for a toast.
fn server_message(err: &ServerError) -> String {
    // Translators: {} is the reason, e.g. "the server doesn't answer: …".
    gettext("lyrembed on the server: {}").replace("{}", &server_error_text(err))
}

/// Why lyrembed on a server can't be used, in the UI's language. What the
/// server itself says stays as it is.
fn server_error_text(err: &ServerError) -> String {
    match err {
        ServerError::Address(address) => {
            gettext("“{}” isn’t an http:// or https:// address").replace("{}", address)
        }
        // Translators: {} is the technical reason, in English.
        ServerError::Unreachable(why) => {
            gettext("the server doesn’t answer: {}").replace("{}", why)
        }
        // Translators: {} is the technical reason, in English.
        ServerError::Certificate(why) => {
            gettext("its certificate isn’t trusted here: {}").replace("{}", why)
        }
        ServerError::Key => gettext("the server doesn’t accept Jewelcase’s key"),
        // Translators: {} is an HTTP status, e.g. 403.
        ServerError::Refused(status, message) if message.is_empty() => {
            gettext("the server refused ({})").replace("{}", &status.to_string())
        }
        ServerError::Busy(message)
        | ServerError::NotFound(message)
        | ServerError::Refused(_, message) => message.clone(),
        // Translators: {} is the technical reason, in English.
        ServerError::Answer(why) => {
            gettext("an answer that isn’t lyrembed’s: {}").replace("{}", why)
        }
    }
}

/// cdport over D-Bus (its `GetInfo`) and as a program; the settings from
/// D-Bus, else from its config file.
fn detect_cdport(program: impl FnOnce() -> Option<ToolInfo> + Send) -> Cdport {
    detect_companion(PageTool::Cdport, program, cdport::Config::read, |info| {
        cdport::Config {
            library_dir: info_text(info, "LibraryDir").map(PathBuf::from),
            work_dir: info_text(info, "WorkDir").map(PathBuf::from),
            editor: info_text(info, "Editor"),
        }
    })
}

/// lyrembed over D-Bus (its `GetInfo`) and as a program; the settings from
/// D-Bus, else from its config file.
fn detect_lyrembed(program: impl FnOnce() -> Option<ToolInfo> + Send) -> Lyrembed {
    detect_companion(
        PageTool::Lyrembed,
        program,
        lyrembed::Config::read,
        |info| lyrembed::Config {
            romanization_layout: info_text(info, "RomanizationLayout"),
            max_file_count: info
                .lookup::<u32>("MaxFileCount")
                .ok()
                .flatten()
                .map(u64::from),
            romanizes: info
                .lookup::<Vec<String>>("Romanizes")
                .ok()
                .flatten()
                .unwrap_or_default(),
        },
    )
}

/// A tool over D-Bus (`GetInfo`: version and settings, by `from_info`) and
/// as a program (its version; its settings by `read_config`). The program
/// is looked for while the service is asked: both start the tool.
fn detect_companion<C>(
    tool: PageTool,
    program: impl FnOnce() -> Option<ToolInfo> + Send,
    read_config: impl FnOnce() -> C,
    from_info: impl FnOnce(&glib::VariantDict) -> C,
) -> Companion<C>
where
    Companion<C>: Default,
{
    let (program, info) = std::thread::scope(|scope| {
        let program = scope.spawn(program);
        let info = service_info(tool);
        (program.join().ok().flatten(), info)
    });
    let mut found = Companion::<C> {
        version: program.as_ref().and_then(|p| p.version),
        program,
        ..Companion::default()
    };
    match info {
        Ok(info) => {
            found.dbus = true;
            found.version = info_text(&info, "Version")
                .as_deref()
                .and_then(parse_version)
                .or(found.version);
            found.config = from_info(&info);
        }
        Err(error) => {
            found.dbus_error = error;
            if found.program.is_some() {
                found.config = read_config();
            }
        }
    }
    found
}

fn info_text(info: &glib::VariantDict, key: &str) -> Option<String> {
    info.lookup::<String>(key)
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
}

/// A tool's `GetInfo` over D-Bus. `Err(None)`: no service set up;
/// `Err(Some(why))`: set up, but it didn't answer.
fn service_info(tool: PageTool) -> Result<glib::VariantDict, Option<String>> {
    let reply = call_service_sync(tool, "GetInfo", None, "(a{sv})", 15_000)?;
    Ok(glib::VariantDict::new(Some(&reply.child_value(0))))
}

/// A call from a worker thread. `Err(None)`: the service isn't there (not
/// set up); `Err(Some(why))`: it failed.
fn call_service_sync(
    tool: PageTool,
    method: &str,
    args: Option<&glib::Variant>,
    reply: &str,
    timeout_ms: i32,
) -> Result<glib::Variant, Option<String>> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|e| Some(e.to_string()))?;
    bus.call_sync(
        Some(tool.bus_name()),
        tool.object_path(),
        tool.interface(),
        method,
        args,
        glib::VariantTy::new(reply).ok(),
        gio::DBusCallFlags::NONE,
        timeout_ms,
        gio::Cancellable::NONE,
    )
    .map_err(|mut err| {
        let missing = gio::DBusError::remote_error(&err).is_some_and(|name| {
            name == "org.freedesktop.DBus.Error.ServiceUnknown"
                || name == "org.freedesktop.DBus.Error.NameHasNoOwner"
        });
        if missing {
            return None;
        }
        gio::DBusError::strip_remote_error(&mut err);
        tracing::warn!("{}'s D-Bus service: {err}", tool.name());
        Some(err.message().to_owned())
    })
}

/// lyrembed's alias groups over D-Bus, as `--list-aliases` prints them
/// (from a worker thread: the library scan). `None` without the service.
pub fn lyrembed_aliases_over_dbus() -> Option<String> {
    let reply =
        call_service_sync(PageTool::Lyrembed, "ArtistAliases", None, "(aas)", 20_000).ok()?;
    let (groups,) = reply.get::<(Vec<Vec<String>>,)>()?;
    Some(jewelcase_core::library::artists::Aliases::groups_to_text(
        &groups,
    ))
}

/// lyrembed's `Romanize` (from a worker thread): `Ok(None)` when it left
/// the lyrics as they are.
pub fn romanize_over_dbus(lyrics: &str, hint: Option<&str>) -> Result<Option<String>, String> {
    let args = (lyrics, hint.unwrap_or("")).to_variant();
    let reply = call_service_sync(PageTool::Lyrembed, "Romanize", Some(&args), "(sss)", 30_000)
        .map_err(|e| e.unwrap_or_else(|| "lyrembed's D-Bus service is gone".to_owned()))?;
    let (romanized, _language, reason) = reply
        .get::<(String, String, String)>()
        .ok_or("an unexpected answer")?;
    if romanized.is_empty() {
        tracing::debug!("lyrembed left the lyrics as they are: {reason}");
        return Ok(None);
    }
    Ok(Some(romanized))
}

/// The `-l`/`Library` for cdport from the player's folders, as the host
/// sees them.
fn cdport_library_of(config: &cdport::Config, folders: &[PathBuf]) -> Option<PathBuf> {
    let folders: Vec<PathBuf> = folders.iter().map(|f| host_path(f)).collect();
    cdport::library_arg(config, &folders).map(Path::to_path_buf)
}

/// What lyrembed's FetchLyrics is called with for the album in `dir`.
fn fetch_lyrics_args(dir: &Path) -> glib::Variant {
    let folder = host_path(dir).to_string_lossy().into_owned();
    let options = glib::VariantDict::new(None).end();
    glib::Variant::tuple_from_iter([folder.to_variant(), options])
}

/// Where the host has `path`: a folder chosen in a Flatpak through the
/// folder chooser comes as a document portal path
/// (`/run/flatpak/doc/<id>/Musik/…`), which exists only in the sandbox.
/// cdport and lyrembed run on the host, so paths handed to them are
/// translated through the portal's `user.document-portal.host-path`
/// attribute (on the files below the chosen folder too). Any other path is
/// returned as it is.
pub fn host_path(path: &Path) -> PathBuf {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    const NAME: &std::ffi::CStr = c"user.document-portal.host-path";
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return path.to_path_buf();
    };
    // SAFETY: both strings are NUL-terminated and the buffer is as long as
    // given; a value that grew in between fails with ERANGE.
    let value = unsafe {
        let size = libc::getxattr(c_path.as_ptr(), NAME.as_ptr(), std::ptr::null_mut(), 0);
        if size <= 0 {
            return path.to_path_buf();
        }
        let mut buf = vec![0u8; size as usize];
        let read = libc::getxattr(
            c_path.as_ptr(),
            NAME.as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
        );
        if read <= 0 {
            return path.to_path_buf();
        }
        buf.truncate(read as usize);
        buf
    };
    let value = value.strip_suffix(&[0]).unwrap_or(&value).to_vec();
    let host = PathBuf::from(OsString::from_vec(value));
    if host.is_absolute() {
        host
    } else {
        path.to_path_buf()
    }
}

fn ear_tag_installed() -> bool {
    std::process::Command::new("flatpak")
        .args(["info", editor::EAR_TAG_ID])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Output (stdout + stderr) of a quick command, with a time limit. The
/// output is read while it runs (a full pipe would stall it), and a
/// command that's stopped is reaped (no zombie).
fn run_for_output(argv: &[&OsStr]) -> Option<String> {
    use std::io::Read;
    let mut child = std::process::Command::new(argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                text = String::from_utf8_lossy(&bytes).into_owned();
            }
            text
        })
    };
    let stdout = read(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = read(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while child.try_wait().ok()?.is_none() {
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut text = stdout.join().unwrap_or_default();
    text.push_str(&stderr.join().unwrap_or_default());
    Some(text)
}

/// The command template, if its program exists (Flatpak apps via
/// `flatpak info`), with the program as found: from the GNOME menu,
/// `~/.local/bin` isn't on PATH, where starting it would look.
fn runnable(template: &[String]) -> Option<Vec<String>> {
    match Editor::flatpak_id(template) {
        Some(id) => std::process::Command::new("flatpak")
            .args(["info", id])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
            .then(|| template.to_vec()),
        None => {
            let program = template.first()?;
            let found = find_program(program, None)
                .or_else(|| Path::new(program).is_file().then(|| PathBuf::from(program)))?;
            let mut command = template.to_vec();
            command[0] = found.to_string_lossy().into_owned();
            Some(command)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the document portal puts on its files.
    fn set_host_path(path: &Path, host: &str) {
        use std::os::unix::ffi::OsStrExt;
        let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: NUL-terminated strings, the value's length given.
        let done = unsafe {
            libc::setxattr(
                c_path.as_ptr(),
                c"user.document-portal.host-path".as_ptr(),
                host.as_ptr().cast(),
                host.len(),
                0,
            )
        };
        assert_eq!(done, 0, "user xattrs in {}", path.display());
    }

    #[test]
    fn lyrembed_gets_the_hosts_path_for_a_flatpaks_portal_folder() {
        let dir = tempfile::tempdir().unwrap();
        set_host_path(dir.path(), "/home/u/Musik/Album");
        let args = fetch_lyrics_args(dir.path());
        assert_eq!(args.type_().as_str(), "(sa{sv})");
        assert_eq!(args.child_value(0).str(), Some("/home/u/Musik/Album"));
    }

    #[test]
    fn cdport_gets_the_hosts_paths_for_a_flatpaks_portal_folders() {
        let dir = tempfile::tempdir().unwrap();
        // The library folder as a Flatpak got it from the folder chooser.
        let doc = dir.path().join("doc/bcc9d238/Musik");
        let album = doc.join("Album");
        std::fs::create_dir_all(&album).unwrap();
        set_host_path(&doc, "/home/u/Musik");
        set_host_path(&album, "/home/u/Musik/Album");

        assert_eq!(host_path(&album), Path::new("/home/u/Musik/Album"));
        let plain = dir.path().join("doc");
        assert_eq!(host_path(&plain), plain);
        assert_eq!(
            host_path(Path::new("/nonexistent/x")),
            Path::new("/nonexistent/x")
        );

        // cdport's own library is that folder: no `Library` to pass.
        let inside = cdport::Config {
            library_dir: Some("/home/u/Musik/Rips".into()),
            ..Default::default()
        };
        assert_eq!(cdport_library_of(&inside, std::slice::from_ref(&doc)), None);
        // Elsewhere: the folder, as the host has it.
        let outside = cdport::Config {
            library_dir: Some("/data/Rips".into()),
            ..Default::default()
        };
        assert_eq!(
            cdport_library_of(&outside, &[doc]),
            Some(PathBuf::from("/home/u/Musik"))
        );
    }

    fn program(version: Option<Version>) -> Option<ToolInfo> {
        Some(ToolInfo {
            path: PathBuf::from("/home/u/.local/bin/cdport"),
            version,
        })
    }

    #[test]
    fn companion_states() {
        let none = Cdport::default();
        assert!(!Lyrembed::default().usable());
        assert!(!none.usable() && !none.can_set_up_service());

        // Found as a program, whatever its version: offered the service.
        for version in [Some(Version(1, 0, 0)), None] {
            let without_service = Cdport {
                program: program(version),
                version,
                ..Cdport::default()
            };
            assert!(without_service.usable() && without_service.can_set_up_service());
        }

        // Seen only over D-Bus (from a Flatpak): no program, still usable.
        let dbus = Cdport {
            dbus: true,
            version: Some(Version(1, 0, 0)),
            ..Cdport::default()
        };
        assert!(dbus.usable() && !dbus.can_set_up_service());
    }
}
