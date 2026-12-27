//! The pull of the library from the NAS (CONCEPT.md §6.5): offered when a
//! music folder here is a local folder (not on a network share, not inside
//! the NAS's mounted music folder) and the NAS is set up (WebDAV, or its
//! music folder mounted here). *Check* lists what's new; *Pull* makes a
//! fresh plan and runs it on a thread (jewelcase-nas), then the library
//! scans. Its state is what Preferences → Integrations and the window's
//! banner show.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::{gettext, ngettext};
use glib::subclass::Signal;
use gtk::{gio, glib};
use jewelcase_nas::pull::RemoteLibrary;
use jewelcase_nas::{
    DavError, DavLibrary, FolderTarget, MountedLibrary, Progress, PullError, PullPlan, PullResult,
    PulledFiles, Puller, WebDav,
};

use crate::application::JewelcaseApplication;
use crate::config::APP_ID;

/// Where the pull's files come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The NAS's music folder, mounted here.
    Mounted(PathBuf),
    /// WebDAV: the address, user and the music folder there.
    WebDav {
        address: String,
        user: String,
        folder: String,
    },
}

/// Why the pull isn't offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotOffered {
    /// Neither WebDAV nor a mounted folder is set up.
    NoNas,
    /// Every music folder is on the NAS (a network share, or inside its
    /// mounted music folder): nothing to pull into.
    OnTheNas,
    /// Only the mounted folder is set up, and it isn't mounted.
    NotMounted(PathBuf),
}

/// The pull's source and the music folder it writes into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setup {
    pub source: Source,
    pub target: PathBuf,
    /// The music folder looked for in the mounted share and not found there;
    /// the source is the share itself then.
    pub missing: Option<PathBuf>,
}

/// What the pull needs to know of real folders (a stand-in in tests).
pub trait Folders {
    /// On a network filesystem (nfs, cifs, an rclone or sshfs mount).
    fn is_network(&self, folder: &Path) -> bool;
    /// A mounted share has something in it; an unmounted mount point is
    /// empty.
    fn is_mounted(&self, folder: &Path) -> bool;
    fn is_folder(&self, folder: &Path) -> bool;
    /// Where a folder is on the host: in the Flatpak, a folder from the
    /// folder chooser is under the document portal's `/run/flatpak/doc`.
    fn host(&self, folder: &Path) -> PathBuf;
}

/// The folders of this computer.
pub struct RealFolders;

impl Folders for RealFolders {
    fn is_network(&self, folder: &Path) -> bool {
        jewelcase_nas::is_network_folder(folder)
    }

    fn is_mounted(&self, folder: &Path) -> bool {
        std::fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_some())
    }

    fn is_folder(&self, folder: &Path) -> bool {
        folder.is_dir()
    }

    fn host(&self, folder: &Path) -> PathBuf {
        crate::tools::host_path(folder)
    }
}

/// What the settings and the folders make of the pull. `mounted` is the
/// NAS's share or its music folder, mounted here: a folder in it named as
/// the music folder on the NAS (`music_folder`) is the music.
pub fn plan_setup(
    folders: &[PathBuf],
    address: &str,
    user: &str,
    music_folder: &str,
    mounted: &str,
    real: &impl Folders,
) -> Result<Setup, NotOffered> {
    let mounted = Some(PathBuf::from(mounted.trim())).filter(|m| !m.as_os_str().is_empty());
    let address = address.trim();
    let user = user.trim();
    let music_folder = music_folder.trim().trim_matches('/');
    let webdav = (!address.is_empty() && !user.is_empty()).then(|| Source::WebDav {
        address: address.to_owned(),
        user: user.to_owned(),
        folder: music_folder.to_owned(),
    });
    if webdav.is_none() && mounted.is_none() {
        return Err(NotOffered::NoNas);
    }
    // A folder inside the mount is the NAS's; one holding the mount would
    // get a second copy of the NAS's files beside them. Compared where they
    // are on the host: the portal gives each chosen folder its own path.
    let mounted_host = mounted.as_deref().map(|m| real.host(m));
    let target = folders.iter().find(|folder| {
        let host = real.host(folder);
        !real.is_network(folder)
            && !real.is_network(&host)
            && mounted_host.as_ref().is_none_or(|m| {
                !jewelcase_nas::is_inside(&host, m) && !jewelcase_nas::is_inside(m, &host)
            })
    });
    let Some(target) = target else {
        return Err(NotOffered::OnTheNas);
    };
    let mut missing = None;
    let source = match (mounted, webdav) {
        (Some(mounted), _) if real.is_mounted(&mounted) => {
            let music = mounted.join(music_folder);
            if !music_folder.is_empty() && real.is_folder(&music) {
                Source::Mounted(music)
            } else {
                // Unless the music folder itself was chosen.
                if !mounted_host.is_some_and(|m| m.ends_with(music_folder)) {
                    missing = Some(music);
                }
                Source::Mounted(mounted)
            }
        }
        (_, Some(webdav)) => webdav,
        (Some(mounted), None) => return Err(NotOffered::NotMounted(mounted)),
        (None, None) => unreachable!("checked above"),
    };
    Ok(Setup {
        source,
        target: target.clone(),
        missing,
    })
}

#[derive(Debug, Clone, Default)]
pub enum State {
    #[default]
    Idle,
    Checking,
    Ready(PullPlan),
    Pulling(Progress),
    Done(PullResult),
    NoRoom {
        needed: u64,
        free: u64,
    },
    /// Stopped by the user; what's done stays.
    Stopped,
    /// The music folder here is empty, though this many files were pulled
    /// into it: `refill` once the user agreed.
    EmptyHere(usize),
    Failed(String),
}

enum Message {
    Planned(Result<PullPlan, PullError>),
    /// A pull's plan, before it runs: what's gone from the NAS.
    Gone(Vec<String>),
    Progress(Progress),
    Pulled(Result<(PullResult, PullPlan), PullError>),
    Removed(Result<Vec<(String, String)>, PullError>),
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct NasPull {
        pub state: RefCell<State>,
        /// Files the pull wrote and the NAS no longer has (from the last
        /// check or pull).
        pub gone: RefCell<Vec<String>>,
        /// The music folder that `state` and `gone` are about.
        pub target: RefCell<PathBuf>,
        pub busy: Cell<bool>,
        pub stop: RefCell<Option<Arc<AtomicBool>>>,
        pub settings: OnceLock<gio::Settings>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for NasPull {
        const NAME: &'static str = "JewelcaseNasPull";
        type Type = super::NasPull;
    }

    impl ObjectImpl for NasPull {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    // The state or the gone files changed.
                    Signal::builder("changed").build(),
                    // A message for the user (toast).
                    Signal::builder("message")
                        .param_types([String::static_type()])
                        .build(),
                ]
            })
        }
    }
}

glib::wrapper! {
    pub struct NasPull(ObjectSubclass<imp::NasPull>);
}

impl Default for NasPull {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl NasPull {
    fn settings(&self) -> &gio::Settings {
        self.imp().settings.get_or_init(|| {
            let settings = gio::Settings::new(APP_ID);
            settings.connect_changed(
                Some("library-folders"),
                glib::clone!(
                    #[weak(rename_to = nas)]
                    self,
                    move |_, _| nas.forget_other_folder()
                ),
            );
            // What the last check found is about other folders.
            settings.connect_changed(
                Some("nas-left-out"),
                glib::clone!(
                    #[weak(rename_to = nas)]
                    self,
                    move |_, _| {
                        if !nas.is_busy() {
                            nas.imp().gone.take();
                            nas.set_state(State::Idle);
                        }
                    }
                ),
            );
            settings
        })
    }

    /// Once the pull goes into another music folder, what was found out about
    /// the one before is no longer shown, nor its gone files offered.
    fn forget_other_folder(&self) {
        if self.is_busy() {
            return; // looked at again when it's done
        }
        let imp = self.imp();
        if self
            .setup()
            .is_ok_and(|setup| setup.target != *imp.target.borrow())
        {
            imp.gone.take();
            self.set_state(State::Idle);
        }
    }

    pub fn state(&self) -> State {
        self.imp().state.borrow().clone()
    }

    pub fn gone(&self) -> Vec<String> {
        self.imp().gone.borrow().clone()
    }

    pub fn is_busy(&self) -> bool {
        self.imp().busy.get()
    }

    pub fn is_pulling(&self) -> bool {
        matches!(*self.imp().state.borrow(), State::Pulling(_))
    }

    fn set_state(&self, state: State) {
        self.imp().state.replace(state);
        self.emit_by_name::<()>("changed", &[]);
    }

    fn message(&self, text: &str) {
        self.emit_by_name::<()>("message", &[&text]);
    }

    /// Where the pull would go now, or why it isn't offered.
    pub fn setup(&self) -> Result<Setup, NotOffered> {
        let settings = self.settings();
        let folders = crate::library_folders::load(settings);
        plan_setup(
            &folders,
            &settings.string("nas-address"),
            &settings.string("nas-user"),
            &settings.string("nas-music-folder"),
            &settings.string("nas-folder"),
            &RealFolders,
        )
    }

    /// The folders on the NAS that aren't pulled, below its music folder.
    pub fn left_out(&self) -> Vec<String> {
        self.settings()
            .strv("nas-left-out")
            .iter()
            .map(|folder| folder.to_string())
            .collect()
    }

    pub fn set_left_out(&self, folders: &[String]) {
        let folders: Vec<&str> = folders.iter().map(String::as_str).collect();
        if let Err(err) = self.settings().set_strv("nas-left-out", folders) {
            tracing::warn!("Cannot store the folders to leave out: {err}");
        }
    }

    /// The names of the folders in the NAS's `folder` (the empty one: its
    /// music folder), or why they can't be read.
    pub async fn folders(&self, folder: String) -> Result<Vec<String>, String> {
        let setup = self.setup().map_err(|why| not_offered_text(&why))?;
        let remote = self.remote(&setup).await?;
        let found = gio::spawn_blocking(move || remote.folders(&folder))
            .await
            .unwrap_or_else(|_| Err(std::io::Error::other("the listing failed")));
        found.map_err(|err| match PullError::from(err) {
            PullError::Nas(err) => nas_error_text(&err),
            err => err.to_string(),
        })
    }

    /// Where `setup`'s files come from, with the password from the keyring.
    async fn remote(&self, setup: &Setup) -> Result<Box<dyn RemoteLibrary>, String> {
        Ok(match &setup.source {
            Source::Mounted(folder) => Box::new(MountedLibrary::new(folder.clone())),
            Source::WebDav {
                address,
                user,
                folder,
            } => {
                // The login goes along: plain http only to debug builds' stand-ins.
                if !cfg!(debug_assertions) && address.trim().starts_with("http://") {
                    return Err(gettext("The NAS’s address must start with https://"));
                }
                let password = crate::spotify::keyring::load_nas_password()
                    .await
                    .map_err(|err| {
                        tracing::warn!("Cannot read the NAS password: {err}");
                        gettext("The NAS password couldn't be read from the keyring")
                    })?
                    .unwrap_or_default();
                let certificates = self.settings().string("lyrembed-server-certificate");
                let dav = WebDav::new(address, user, &password, &certificates)
                    .map_err(|err| nas_error_text(&err))?;
                Box::new(DavLibrary::new(dav, folder))
            }
        })
    }

    async fn puller(&self, setup: &Setup) -> Result<(Puller, Arc<AtomicBool>), String> {
        let remote = self.remote(setup).await?;
        let target = FolderTarget::with_remover(setup.target.clone(), |path| {
            gio::File::for_path(path)
                .trash(gio::Cancellable::NONE)
                .map_err(|err| std::io::Error::other(err.to_string()))
        });
        let record = PulledFiles::new(
            glib::user_data_dir().join(APP_ID).join("nas-pulled.json"),
            &setup.target,
        );
        let stop = Arc::new(AtomicBool::new(false));
        let mut puller = Puller::new(remote, Box::new(target), record, stop.clone());
        puller.missing = setup.missing.clone();
        puller.left_out = self.left_out();
        Ok((puller, stop))
    }

    /// Starts `work` on a thread with a fresh puller; its messages come back
    /// to `handle` on the main loop.
    fn start(
        &self,
        first: State,
        work: impl FnOnce(Puller, async_channel::Sender<Message>) + Send + 'static,
    ) {
        if self.is_busy() {
            return;
        }
        let setup = match self.setup() {
            Ok(setup) => setup,
            Err(why) => {
                self.set_state(State::Failed(not_offered_text(&why)));
                return;
            }
        };
        self.imp().busy.set(true);
        self.imp().target.replace(setup.target.clone());
        self.set_state(first);
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = nas)]
            self,
            async move {
                let (puller, stop) = match nas.puller(&setup).await {
                    Ok(made) => made,
                    Err(why) => {
                        nas.imp().busy.set(false);
                        nas.set_state(State::Failed(why));
                        return;
                    }
                };
                nas.imp().stop.replace(Some(stop));
                let (tx, rx) = async_channel::unbounded();
                std::thread::spawn(move || work(puller, tx));
                while let Ok(message) = rx.recv().await {
                    nas.handle(message);
                }
                nas.imp().stop.replace(None);
                nas.imp().busy.set(false);
                nas.emit_by_name::<()>("changed", &[]);
                nas.forget_other_folder();
            }
        ));
    }

    /// Lists the NAS and the folder here: what a pull would do.
    pub fn check(&self) {
        self.start(State::Checking, |puller, tx| {
            let _ = tx.send_blocking(Message::Planned(puller.plan()));
        });
    }

    /// A fresh plan (the NAS may have changed since the check), then the pull.
    pub fn pull(&self) {
        self.pull_into(false);
    }

    /// Pulls everything again into the empty music folder (the user agreed).
    pub fn refill(&self) {
        self.pull_into(true);
    }

    fn pull_into(&self, refill: bool) {
        let first = State::Pulling(Progress {
            done_bytes: 0,
            total_bytes: 0,
            done_files: 0,
            total_files: 0,
            current: None,
        });
        self.start(first, move |mut puller, tx| {
            puller.refill = refill;
            let result = puller.plan().and_then(|plan| {
                let _ = tx.send_blocking(Message::Gone(plan.gone.clone()));
                let mut last = Instant::now() - Duration::from_secs(1);
                let mut file = usize::MAX;
                let result = puller.run(&plan, &mut |progress| {
                    // A few reports a second, and each new file.
                    if progress.done_files != file || last.elapsed() >= Duration::from_millis(200) {
                        file = progress.done_files;
                        last = Instant::now();
                        let _ = tx.send_blocking(Message::Progress(progress.clone()));
                    }
                })?;
                Ok((result, plan))
            });
            let _ = tx.send_blocking(Message::Pulled(result));
        });
    }

    /// Stops the pull; what's downloaded stays and the next pull goes on
    /// from there.
    pub fn stop(&self) {
        if let Some(stop) = self.imp().stop.borrow().as_ref() {
            stop.store(true, Ordering::Relaxed);
        }
    }

    /// Moves the pull's copies of files gone from the NAS to the trash (the
    /// user agreed).
    pub fn remove_gone(&self) {
        let paths = self.gone();
        if paths.is_empty() {
            return;
        }
        let state = self.state();
        self.start(state, move |puller, tx| {
            let _ = tx.send_blocking(Message::Removed(puller.remove_gone(&paths)));
        });
    }

    fn handle(&self, message: Message) {
        match message {
            Message::Planned(Ok(plan)) => {
                self.imp().gone.replace(plan.gone.clone());
                self.set_state(State::Ready(plan));
            }
            Message::Progress(progress) => self.set_state(State::Pulling(progress)),
            Message::Gone(gone) => {
                self.imp().gone.replace(gone);
                self.emit_by_name::<()>("changed", &[]);
            }
            Message::Pulled(result) => {
                let state = match result {
                    Ok((result, plan)) => {
                        self.imp().gone.replace(plan.gone);
                        self.message(&done_message(&result));
                        State::Done(result)
                    }
                    Err(err) => self.failed(err),
                };
                self.set_state(state);
                // What's pulled so far goes into the library, also when stopped.
                JewelcaseApplication::get().library().rescan();
            }
            Message::Planned(Err(err)) => {
                let state = self.failed(err);
                self.set_state(state);
            }
            Message::Removed(result) => {
                match result {
                    Ok(failed) if failed.is_empty() => {
                        self.imp().gone.replace(Vec::new());
                        self.message(&gettext("Moved to the trash"));
                    }
                    Ok(failed) => {
                        tracing::warn!("NAS pull: not moved to the trash: {failed:?}");
                        self.message(
                            &ngettext(
                                "{} file couldn’t be moved to the trash",
                                "{} files couldn’t be moved to the trash",
                                failed.len() as u32,
                            )
                            .replace("{}", &failed.len().to_string()),
                        );
                        self.imp()
                            .gone
                            .replace(failed.into_iter().map(|(path, _)| path).collect());
                    }
                    Err(PullError::Nas(err)) => self.message(&nas_error_text(&err)),
                    Err(err) => self.message(&err.to_string()),
                }
                self.emit_by_name::<()>("changed", &[]);
                JewelcaseApplication::get().library().rescan();
            }
        }
    }

    fn failed(&self, err: PullError) -> State {
        match err {
            PullError::NoRoom { needed, free } => State::NoRoom { needed, free },
            PullError::Stopped => State::Stopped,
            PullError::Nas(err) => {
                tracing::warn!("NAS pull: {err}");
                State::Failed(nas_error_text(&err))
            }
            PullError::EmptyHere(files) => {
                tracing::warn!("NAS pull: the music folder is empty, {files} files were in it");
                State::EmptyHere(files)
            }
            PullError::NoMusicFolder(folder) => {
                let folder = crate::tools::host_path(&folder);
                tracing::warn!("NAS pull: {} isn't there", folder.display());
                // Translators: {} is a folder.
                State::Failed(
                    gettext("The NAS’s music folder {} isn’t there")
                        .replace("{}", &folder.display().to_string()),
                )
            }
            PullError::Failed(why) => {
                tracing::warn!("NAS pull: {why}");
                State::Failed(why)
            }
        }
    }

    /// Stops a running pull when Jewelcase quits (its part file stays).
    pub fn shutdown(&self) {
        self.stop();
    }

    /// The banner's text while pulling.
    pub fn banner_text(&self) -> Option<String> {
        match &*self.imp().state.borrow() {
            State::Pulling(progress) => Some(progress_text(progress)),
            _ => None,
        }
    }
}

/// Why the NAS can't be read, in the UI's language.
fn nas_error_text(err: &DavError) -> String {
    match err {
        DavError::Address(address) => {
            gettext("“{}” isn’t an https:// address").replace("{}", address)
        }
        // Translators: {} is the technical reason, in English.
        DavError::Unreachable(why) => gettext("The NAS doesn’t answer: {}").replace("{}", why),
        // Translators: {} is the technical reason, in English.
        DavError::Certificate(why) => {
            gettext("The NAS’s certificate isn’t trusted here: {}").replace("{}", why)
        }
        DavError::Login => gettext("The NAS doesn’t accept the user and password"),
        // Translators: {} is a path.
        DavError::NotFound(path) => gettext("Not found on the NAS: {}").replace("{}", path),
        // Translators: {} is a path on the NAS.
        DavError::Empty(folder) => {
            gettext("{} on the NAS has no files. Is its disk there?").replace("{}", folder)
        }
        // Translators: {} is an HTTP status, e.g. 403.
        DavError::Refused(status) => {
            gettext("The NAS refused ({})").replace("{}", &status.to_string())
        }
        // Translators: {} is the technical reason, in English.
        DavError::Answer(why) => gettext("The NAS’s answer isn’t WebDAV: {}").replace("{}", why),
    }
}

pub fn not_offered_text(why: &NotOffered) -> String {
    match why {
        NotOffered::NoNas => gettext(
            "Enter the NAS’s address and login below, or choose its folder on this computer",
        ),
        NotOffered::OnTheNas => {
            gettext("Your music folders are all on the NAS. Add one on this computer to copy into")
        }
        // Translators: {} is a folder.
        NotOffered::NotMounted(folder) => gettext("The NAS isn’t mounted at {}")
            .replace("{}", &crate::tools::host_path(folder).display().to_string()),
    }
}

/// "12 of 40 files, 120 MB of 1.2 GB"
pub fn progress_text(progress: &Progress) -> String {
    if progress.total_files == 0 {
        return gettext("Pulling from the NAS…");
    }
    // Translators: {done} and {total} count files, {done_size} and
    // {total_size} are sizes ("120 MB").
    ngettext(
        "Pulling from the NAS: {done} of {total} file, {done_size} of {total_size}",
        "Pulling from the NAS: {done} of {total} files, {done_size} of {total_size}",
        progress.total_files as u32,
    )
    .replace("{done}", &progress.done_files.to_string())
    .replace("{total}", &progress.total_files.to_string())
    .replace("{done_size}", &glib::format_size(progress.done_bytes))
    .replace("{total_size}", &glib::format_size(progress.total_bytes))
}

fn done_message(result: &PullResult) -> String {
    if !result.failed.is_empty() {
        return ngettext(
            "Pulled from the NAS; {} file failed",
            "Pulled from the NAS; {} files failed",
            result.failed.len() as u32,
        )
        .replace("{}", &result.failed.len().to_string());
    }
    if result.downloaded == 0 {
        return gettext("The library is up to date with the NAS");
    }
    ngettext(
        "Pulled {} file from the NAS",
        "Pulled {} files from the NAS",
        result.downloaded as u32,
    )
    .replace("{}", &result.downloaded.to_string())
}

/// The pull row's subtitle for the state.
pub fn state_text(state: &State, setup: &Result<Setup, NotOffered>) -> String {
    let into = |setup: &Setup| {
        let from = match &setup.source {
            Source::Mounted(folder) => crate::tools::host_path(folder).display().to_string(),
            Source::WebDav { address, .. } => address.clone(),
        };
        // Translators: {from} is the NAS's address or mounted folder, {to} a music folder here.
        gettext("From {from} into {to}")
            .replace("{from}", &from)
            .replace(
                "{to}",
                &crate::tools::host_path(&setup.target).display().to_string(),
            )
    };
    match (state, setup) {
        (State::Idle | State::Stopped, Err(why)) => return not_offered_text(why),
        (State::Idle, Ok(setup)) => {
            return format!(
                "{}. {}",
                into(setup),
                gettext("Press Check to see what’s new.")
            );
        }
        _ => {}
    }
    match state {
        State::Idle => unreachable!("answered above"),
        State::Checking => gettext("Checking the NAS…"),
        State::Ready(plan) if !plan.has_work() => ngettext(
            "Up to date: {} file",
            "Up to date: {} files",
            plan.up_to_date as u32,
        )
        .replace("{}", &plan.up_to_date.to_string()),
        State::Ready(plan) => {
            // Translators: {count} files to copy, {size} their size ("1.2 GB").
            let mut text = ngettext(
                "{count} file to copy ({size})",
                "{count} files to copy ({size})",
                plan.download.len() as u32,
            )
            .replace("{count}", &plan.download.len().to_string())
            .replace("{size}", &glib::format_size(plan.bytes()));
            if !plan.adopt.is_empty() {
                text.push_str(", ");
                text.push_str(
                    &ngettext(
                        "{} already here",
                        "{} already here",
                        plan.adopt.len() as u32,
                    )
                    .replace("{}", &plan.adopt.len().to_string()),
                );
            }
            text.push_str(", ");
            text.push_str(
                &ngettext("{} up to date", "{} up to date", plan.up_to_date as u32)
                    .replace("{}", &plan.up_to_date.to_string()),
            );
            text
        }
        State::Pulling(progress) => progress_text(progress),
        State::Done(result) => done_message(result),
        State::NoRoom { needed, free } => {
            // Translators: {needed} and {free} are sizes ("12 GB").
            gettext("Not enough space: {needed} needed (including 1 GB that stays free), {free} free. Nothing was copied.")
                .replace("{needed}", &glib::format_size(*needed))
                .replace("{free}", &glib::format_size(*free))
        }
        State::EmptyHere(_) => match setup {
            // Translators: {} is a folder.
            Ok(setup) => gettext("{} is empty. Is its disk connected?").replace(
                "{}",
                &crate::tools::host_path(&setup.target).display().to_string(),
            ),
            Err(why) => not_offered_text(why),
        },
        State::Stopped => gettext("Stopped. The next pull goes on from there."),
        State::Failed(why) => why.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        network: Vec<PathBuf>,
        mounted: bool,
        folders: Vec<PathBuf>,
        /// Portal paths and where they are on the host.
        hosts: Vec<(PathBuf, PathBuf)>,
    }

    impl Folders for Fake {
        fn is_network(&self, folder: &Path) -> bool {
            self.network.iter().any(|n| folder.starts_with(n))
        }

        fn is_mounted(&self, _: &Path) -> bool {
            self.mounted
        }

        fn is_folder(&self, folder: &Path) -> bool {
            self.folders.iter().any(|f| f == folder)
        }

        fn host(&self, folder: &Path) -> PathBuf {
            self.hosts
                .iter()
                .find_map(|(doc, host)| folder.strip_prefix(doc).ok().map(|rest| host.join(rest)))
                .unwrap_or_else(|| folder.to_path_buf())
        }
    }

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    fn setup(
        folders: &[&str],
        address: &str,
        mounted: &str,
        network: &[&str],
        is_mounted: bool,
    ) -> Result<Setup, NotOffered> {
        let fake = Fake {
            network: paths(network),
            mounted: is_mounted,
            ..Fake::default()
        };
        setup_with(folders, address, mounted, &fake)
    }

    fn setup_with(
        folders: &[&str],
        address: &str,
        mounted: &str,
        fake: &Fake,
    ) -> Result<Setup, NotOffered> {
        plan_setup(
            &paths(folders),
            address,
            if address.is_empty() { "" } else { "desktop" },
            "Music",
            mounted,
            fake,
        )
    }

    #[test]
    fn the_pull_goes_into_a_local_folder_from_webdav() {
        let found = setup(&["/home/u/Music"], "https://nas:8447", "", &[], false).unwrap();
        assert_eq!(found.target, PathBuf::from("/home/u/Music"));
        assert!(matches!(found.source, Source::WebDav { ref folder, .. } if folder == "Music"));
    }

    #[test]
    fn nothing_is_offered_without_a_nas() {
        assert_eq!(
            setup(&["/home/u/Music"], "", "", &[], false),
            Err(NotOffered::NoNas)
        );
    }

    #[test]
    fn folders_on_a_share_or_in_the_mount_are_the_nas() {
        assert_eq!(
            setup(
                &["/mnt/nas/Music"],
                "https://nas:8447",
                "",
                &["/mnt/nas"],
                false
            ),
            Err(NotOffered::OnTheNas)
        );
        assert_eq!(
            setup(
                &["/mnt/nas/Music/Pop"],
                "https://nas:8447",
                "/mnt/nas/Music",
                &[],
                true
            ),
            Err(NotOffered::OnTheNas)
        );
        // The mount inside the folder: a pull there would copy the NAS beside itself.
        assert_eq!(
            setup(&["/home/u/Music"], "", "/home/u/Music/NAS", &[], true),
            Err(NotOffered::OnTheNas)
        );
        // The first local one is taken.
        let found = setup(
            &["/mnt/nas/Music", "/home/u/Music"],
            "https://nas",
            "",
            &["/mnt/nas"],
            false,
        )
        .unwrap();
        assert_eq!(found.target, PathBuf::from("/home/u/Music"));
    }

    #[test]
    fn the_mounted_share_is_the_source_while_mounted() {
        let found = setup(
            &["/home/u/Music"],
            "https://nas",
            "/mnt/nas/Music",
            &[],
            true,
        )
        .unwrap();
        assert_eq!(
            found.source,
            Source::Mounted(PathBuf::from("/mnt/nas/Music"))
        );
        let found = setup(
            &["/home/u/Music"],
            "https://nas",
            "/mnt/nas/Music",
            &[],
            false,
        )
        .unwrap();
        assert!(matches!(found.source, Source::WebDav { .. }));
        assert_eq!(
            setup(&["/home/u/Music"], "", "/mnt/nas/Music", &[], false),
            Err(NotOffered::NotMounted(PathBuf::from("/mnt/nas/Music")))
        );
    }

    /// The share mounted, the music in its folder named as on the NAS: only
    /// that folder is pulled, not the whole share.
    #[test]
    fn the_music_folder_inside_a_mounted_share_is_the_source() {
        let fake = Fake {
            mounted: true,
            folders: paths(&["/mnt/nas/share/Music"]),
            ..Fake::default()
        };
        let found = setup_with(&["/home/u/Music"], "", "/mnt/nas/share", &fake).unwrap();
        assert_eq!(
            found.source,
            Source::Mounted(PathBuf::from("/mnt/nas/share/Music"))
        );
        assert_eq!(found.missing, None);
        // The music folder itself chosen: it's the source.
        let fake = Fake {
            mounted: true,
            ..Fake::default()
        };
        let found = setup_with(&["/home/u/Music"], "", "/mnt/nas/share/Music", &fake).unwrap();
        assert_eq!(
            found.source,
            Source::Mounted(PathBuf::from("/mnt/nas/share/Music"))
        );
        assert_eq!(found.missing, None);
        // Neither: the share is taken for the music, and the folder named.
        let found = setup_with(&["/home/u/Music"], "", "/mnt/nas/share", &fake).unwrap();
        assert_eq!(
            found.source,
            Source::Mounted(PathBuf::from("/mnt/nas/share"))
        );
        assert_eq!(found.missing, Some(PathBuf::from("/mnt/nas/share/Music")));
    }

    /// In the Flatpak each folder from the chooser has its own portal path:
    /// a library folder on the mounted share is still the NAS's.
    #[test]
    fn portal_paths_are_compared_where_they_are_on_the_host() {
        let fake = Fake {
            mounted: true,
            hosts: vec![
                (
                    PathBuf::from("/run/flatpak/doc/aaa/share"),
                    PathBuf::from("/mnt/nas/share"),
                ),
                (
                    PathBuf::from("/run/flatpak/doc/bbb/Music"),
                    PathBuf::from("/mnt/nas/share/Music"),
                ),
            ],
            ..Fake::default()
        };
        assert_eq!(
            setup_with(
                &["/run/flatpak/doc/bbb/Music"],
                "",
                "/run/flatpak/doc/aaa/share",
                &fake
            ),
            Err(NotOffered::OnTheNas)
        );
        let found = setup_with(
            &["/run/flatpak/doc/bbb/Music", "/home/u/Music"],
            "",
            "/run/flatpak/doc/aaa/share",
            &fake,
        )
        .unwrap();
        assert_eq!(found.target, PathBuf::from("/home/u/Music"));
        // The source stays the path the app can read.
        assert_eq!(
            found.source,
            Source::Mounted(PathBuf::from("/run/flatpak/doc/aaa/share"))
        );
    }
}
