use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};

use std::cell::{OnceCell, RefCell};

use crate::config::{APP_ID, RESOURCE_BASE_PATH, VERSION};
use crate::library::Library;
use crate::player::Player;
use crate::preferences_dialog::PreferencesDialog;
use crate::tools::Tools;
use crate::window::JewelcaseWindow;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct JewelcaseApplication {
        pub library: OnceCell<Library>,
        /// Why the library couldn't be opened, until the window says so.
        pub library_error: RefCell<Option<String>>,
        pub player: OnceCell<Player>,
        pub tools: OnceCell<Tools>,
        pub nas: OnceCell<crate::nas::NasPull>,
        pub analyzer: OnceCell<crate::analyzer::Analyzer>,
        pub spotify: OnceCell<crate::spotify::Spotify>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for JewelcaseApplication {
        const NAME: &'static str = "JewelcaseApplication";
        type Type = super::JewelcaseApplication;
        type ParentType = adw::Application;
    }

    impl ObjectImpl for JewelcaseApplication {}

    impl ApplicationImpl for JewelcaseApplication {
        fn startup(&self) {
            self.parent_startup();
            let app = self.obj();
            app.setup_actions();
            app.setup_accels();
            crate::style::start();
            crate::app_icon::start();

            let tools = Tools::new();
            tools.start();
            self.tools.set(tools).expect("set once");

            let library = Library::new();
            if let Err(err) = library.start() {
                tracing::error!("Cannot open the library database: {err}");
                let text = if err.is_too_new() {
                    gettext(
                        "A newer version of Jewelcase has used it, and this one can’t read it. Update Jewelcase to see your music again.",
                    )
                } else {
                    // Translators: {} is the technical reason, in English.
                    gettext("Your music can’t be shown: {}").replace("{}", &err.to_string())
                };
                self.library_error.replace(Some(text));
            }
            let player = Player::new(&library);
            self.library.set(library).expect("set once");
            let analyzer = crate::analyzer::Analyzer::new();
            analyzer.start();
            // New or changed songs after a scan: analyze them too, also those
            // of a drive that is back (nothing to reload then).
            let to_wake = analyzer.clone();
            self.library
                .get()
                .expect("just set")
                .connect_scanning_notify(move |library| {
                    if !library.scanning() {
                        to_wake.wake();
                    }
                });
            // Smart shuffle picks from fresh data.
            let to_reload = player.clone();
            analyzer.connect_local("results-changed", false, move |_| {
                to_reload.reload_similarity();
                None
            });
            let to_reload = player.clone();
            self.library
                .get()
                .expect("just set")
                .connect_local("reloaded", false, move |_| {
                    to_reload.reload_similarity();
                    to_reload.library_reloaded();
                    None
                });
            self.analyzer.set(analyzer).expect("set once");
            self.player.set(player.clone()).expect("set once");
            // Before the queue: a restored Spotify song asks for it.
            let spotify = crate::spotify::Spotify::new();
            self.spotify.set(spotify.clone()).expect("set once");
            player.restore();
            crate::mpris::start(&app, &player);
            spotify.start();
            // Spotify's data is kept only as long as the user chose.
            crate::storage::start_expiry();
            crate::romanizer::watch_idle();
            // The sync with Jewelcase Mobile, once the library is open.
            glib::idle_add_local_once(|| {
                glib::spawn_future_local(crate::sync::sync_now());
            });
        }

        fn shutdown(&self) {
            if let Some(player) = self.player.get() {
                player.save();
            }
            if let Some(spotify) = self.spotify.get() {
                spotify.shutdown_streaming();
                // What this session asked, also when it was short (the
                // count is logged hourly otherwise).
                if let Some(client) = spotify.client() {
                    client.log_requests();
                }
            }
            crate::romanizer::stop();
            // A pull stops; its part file is taken up by the next one.
            if let Some(nas) = self.nas.get() {
                nas.shutdown();
            }
            // What changed this session goes to the phone's side.
            crate::sync::sync_at_quit();
            self.parent_shutdown();
        }

        fn activate(&self) {
            self.parent_activate();
            let app = self.obj();
            match app.active_window() {
                Some(window) => window.present(),
                None => {
                    let window = JewelcaseWindow::new(&app);
                    // Back to the window: the phone may have synced meanwhile.
                    window.connect_is_active_notify(|window| {
                        if window.is_active() {
                            crate::sync::sync_if_due();
                        }
                    });
                    window.present();
                    // A phone connected over USB with Jewelcase Mobile's sync file.
                    crate::sync::watch_phones();
                    if let Some(text) = self.library_error.take() {
                        let dialog = adw::AlertDialog::new(
                            Some(&gettext("The Library Can’t Be Opened")),
                            Some(&text),
                        );
                        dialog.add_response("close", &gettext("_Close"));
                        dialog.present(Some(&window));
                    }
                }
            }
        }
    }

    impl GtkApplicationImpl for JewelcaseApplication {}
    impl AdwApplicationImpl for JewelcaseApplication {}
}

glib::wrapper! {
    pub struct JewelcaseApplication(ObjectSubclass<imp::JewelcaseApplication>)
        @extends gio::Application, gtk::Application, adw::Application,
        @implements gio::ActionGroup, gio::ActionMap;
}

impl JewelcaseApplication {
    pub fn new() -> Self {
        glib::Object::builder()
            .property("application-id", APP_ID)
            .property("resource-base-path", RESOURCE_BASE_PATH)
            .build()
    }

    /// The running application.
    pub fn get() -> Self {
        gio::Application::default()
            .and_downcast()
            .expect("the application is a JewelcaseApplication")
    }

    pub fn library(&self) -> Library {
        self.imp().library.get().expect("set in startup()").clone()
    }

    pub fn tools(&self) -> Tools {
        self.imp().tools.get().expect("set in startup()").clone()
    }

    pub fn nas(&self) -> crate::nas::NasPull {
        self.imp()
            .nas
            .get_or_init(crate::nas::NasPull::default)
            .clone()
    }

    pub fn player(&self) -> Player {
        self.imp().player.get().expect("set in startup()").clone()
    }

    pub fn spotify(&self) -> crate::spotify::Spotify {
        self.imp().spotify.get().expect("set in startup()").clone()
    }

    pub fn analyzer(&self) -> crate::analyzer::Analyzer {
        self.imp().analyzer.get().expect("set in startup()").clone()
    }

    fn setup_actions(&self) {
        let quit = gio::ActionEntry::builder("quit")
            .activate(|app: &Self, _, _| {
                // Closing (instead of quit()) runs close_request, which saves
                // the window state; the app exits with its last window.
                for window in app.windows() {
                    // Any open dialog would stop the close request.
                    for dialog in open_dialogs(&window).iter().rev() {
                        dialog.force_close();
                    }
                    window.close();
                }
            })
            .build();
        let preferences = gio::ActionEntry::builder("preferences")
            .activate(|app: &Self, _, _| {
                app.show_preferences(None);
            })
            .build();
        let shortcuts = gio::ActionEntry::builder("shortcuts")
            .activate(|app: &Self, _, _| app.show_shortcuts())
            .build();
        let about = gio::ActionEntry::builder("about")
            .activate(|app: &Self, _, _| app.show_about())
            .build();
        let statistics = gio::ActionEntry::builder("statistics")
            .activate(|app: &Self, _, _| {
                crate::widgets::statistics::show(app.active_window().as_ref());
            })
            .build();
        let show_update = gio::ActionEntry::builder("show-update")
            .activate(|app: &Self, _, _| {
                if let Some(window) = app
                    .active_window()
                    .and_downcast::<crate::window::JewelcaseWindow>()
                {
                    crate::updates::show_dialog(&window);
                }
            })
            .build();
        let rescan = gio::ActionEntry::builder("rescan")
            .activate(|app: &Self, _, _| app.library().rescan_all())
            .build();
        let import_cd = gio::ActionEntry::builder("import-cd")
            .activate(|app: &Self, _, _| app.tools().import_cd())
            .build();
        let continue_import = gio::ActionEntry::builder("continue-import")
            .activate(|app: &Self, _, _| app.tools().continue_import())
            .build();
        let show_page = gio::ActionEntry::builder("tool-show-page")
            .activate(|app: &Self, _, _| app.tools().show_page())
            .build();
        let stop = gio::ActionEntry::builder("tool-stop")
            .activate(|app: &Self, _, _| app.tools().stop_page())
            .build();
        // The pull from the NAS (nas.rs): the window's banner stops it.
        let nas_pull_stop = gio::ActionEntry::builder("nas-pull-stop")
            .activate(|app: &Self, _, _| app.nas().stop())
            .build();
        // As Preferences' buttons (and for the screenshot hook's actions).
        let restart = gio::ActionEntry::builder("restart")
            .activate(|_: &Self, _, _| crate::restart::restart())
            .build();
        let nas_check = gio::ActionEntry::builder("nas-check")
            .activate(|app: &Self, _, _| app.nas().check())
            .build();
        let nas_pull = gio::ActionEntry::builder("nas-pull")
            .activate(|app: &Self, _, _| app.nas().pull())
            .build();
        let add_cdport_folder = gio::ActionEntry::builder("add-cdport-folder")
            .activate(|app: &Self, _, _| app.add_cdport_folder())
            .build();
        let detect_tools = gio::ActionEntry::builder("detect-tools")
            .activate(|app: &Self, _, _| app.tools().detect())
            .build();
        let set_up_cdport = gio::ActionEntry::builder("set-up-cdport")
            .activate(|app: &Self, _, _| {
                app.tools().set_up_service(crate::tools::PageTool::Cdport);
            })
            .build();
        let set_up_lyrembed = gio::ActionEntry::builder("set-up-lyrembed")
            .activate(|app: &Self, _, _| {
                app.tools().set_up_service(crate::tools::PageTool::Lyrembed);
            })
            .build();
        // Preferences › Integrations: how to install and set up the tools.
        let show_integrations = gio::ActionEntry::builder("show-integrations")
            .activate(|app: &Self, _, _| app.show_preferences(Some("integrations")))
            .build();
        self.add_action_entries([
            quit,
            preferences,
            shortcuts,
            about,
            statistics,
            show_update,
            rescan,
            import_cd,
            continue_import,
            show_page,
            stop,
            nas_pull_stop,
            restart,
            nas_check,
            nas_pull,
            add_cdport_folder,
            show_integrations,
            detect_tools,
            set_up_cdport,
            set_up_lyrembed,
        ]);
    }

    fn setup_accels(&self) {
        // Keep in sync with data/resources/ui/shortcuts_dialog.blp.
        let accels: &[(&str, &[&str])] = &[
            ("app.quit", &["<Control>q"]),
            ("app.preferences", &["<Control>comma"]),
            ("app.shortcuts", &["<Control>question"]),
            ("window.close", &["<Control>w"]),
            ("win.toggle-search", &["<Control>f"]),
            ("win.toggle-lyrics", &["<Control>l"]),
            ("win.toggle-queue", &["<Control>u"]),
            ("win.view::albums", &["<Control>1"]),
            ("win.view::artists", &["<Control>2"]),
            ("win.view::playlists", &["<Control>3"]),
        ];
        for (action, keys) in accels {
            self.set_accels_for_action(action, keys);
        }
    }

    /// Library folder agreement (§10.2): cdport's library folder becomes a
    /// music folder, if the user accepts the offer.
    fn add_cdport_folder(&self) {
        let Some(dir) = self.tools().detected().cdport.config.library_dir else {
            return;
        };
        let settings = gio::Settings::new(APP_ID);
        let mut folders = crate::library_folders::load(&settings);
        let home = glib::home_dir();
        match jewelcase_core::library::folders::validate_new_folder(&dir, &folders, Some(&home)) {
            Ok(folder) => {
                folders.push(folder);
                if let Err(err) = crate::library_folders::store(&settings, &folders) {
                    tracing::warn!("Cannot save music folders: {err}");
                }
            }
            Err(err) => tracing::info!("cdport's folder can't be added: {err}"),
        }
    }

    /// Opens Preferences, or raises the open one.
    fn show_preferences(&self, page: Option<&str>) {
        let window = self.active_window();
        let dialog: PreferencesDialog = window.as_ref().and_then(open_dialog).unwrap_or_default();
        if let Some(page) = page {
            dialog.set_visible_page_name(page);
        }
        dialog.present(window.as_ref());
    }

    fn show_shortcuts(&self) {
        let window = self.active_window();
        if let Some(dialog) = window
            .as_ref()
            .and_then(open_dialog::<adw::ShortcutsDialog>)
        {
            dialog.present(window.as_ref());
            return;
        }
        let builder =
            gtk::Builder::from_resource(&format!("{RESOURCE_BASE_PATH}ui/shortcuts_dialog.ui"));
        let dialog: adw::Dialog = builder
            .object("shortcuts_dialog")
            .expect("shortcuts_dialog.ui defines shortcuts_dialog");
        dialog.present(window.as_ref());
    }

    fn show_about(&self) {
        let about = adw::AboutDialog::builder()
            .application_name(gettext("Jewelcase"))
            .application_icon(APP_ID)
            .developer_name("sobakah")
            .version(VERSION)
            .website("https://github.com/sobakah/jewelcase")
            .issue_url("https://github.com/sobakah/jewelcase/issues")
            // bliss-audio is GPL-3.0-only (the code itself is "or later").
            .license_type(gtk::License::Gpl30Only)
            .build();
        about.present(self.active_window().as_ref());
    }
}

/// The window's dialogs, the uppermost last.
fn open_dialogs(window: &gtk::Window) -> Vec<adw::Dialog> {
    window
        .downcast_ref::<adw::ApplicationWindow>()
        .map(|window| window.dialogs().iter().flatten().collect())
        .unwrap_or_default()
}

/// The window's open dialog of a type: the shortcuts also work while a
/// dialog is open, and a second copy would lie on the first.
fn open_dialog<T: IsA<adw::Dialog>>(window: &gtk::Window) -> Option<T> {
    open_dialogs(window)
        .into_iter()
        .find_map(|dialog| dialog.downcast().ok())
}

impl Default for JewelcaseApplication {
    fn default() -> Self {
        Self::new()
    }
}
