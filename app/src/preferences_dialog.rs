use std::cell::{OnceCell, RefCell};
use std::path::{Path, PathBuf};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::{gio, glib};
use jewelcase_core::library::folders::{FolderError, validate_new_folder};

use crate::config::APP_ID;
use crate::library_folders;

/// The `replaygain` setting values, in the order of the combo row.
const REPLAYGAIN_MODES: [&str; 4] = ["off", "auto", "track", "album"];
/// The `tag-editor` setting values, in the order of the combo row.
const TAG_EDITORS: [&str; 5] = ["cdport", "eartag", "kid3", "picard", "custom"];
/// "analysis-mode" values, in the order of the Analyze Songs row.
const ANALYSIS_MODES: [&str; 3] = ["off", "background", "full"];
/// The `lyrics-layout` setting values, in the order of the combo row.
const LYRICS_LAYOUTS: [&str; 3] = ["original-top", "romanization-top", "original-only"];
/// The "start-view" choices, in the row's order.
const START_VIEWS: [&str; 4] = ["last", "albums", "artists", "playlists"];
/// The "lyrics-pane" and "queue-pane" choices, in the rows' order.
const PANE_MODES: [&str; 3] = ["remember", "open", "closed"];

mod imp {
    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(resource = "/io/github/sobakah/Jewelcase/ui/preferences_dialog.ui")]
    pub struct PreferencesDialog {
        #[template_child]
        pub folders_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub sync_folder_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub sync_status_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub sync_phone_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub replaygain_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub crossfade_row: TemplateChild<adw::SpinRow>,
        #[template_child]
        pub crossfade_albums_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub crossfade_smart_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub restore_queue_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub stats_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub visualizer_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub volume_percent_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub delete_stats_row: TemplateChild<adw::ButtonRow>,
        #[template_child]
        pub storage_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub lyrics_layout_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub start_view_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub language_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub style_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub app_icon_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub app_icon_box: TemplateChild<gtk::FlowBox>,
        #[template_child]
        pub playlist_sort_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub popular_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub popular_click_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub spotify_playlist_sort_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub tile_size_scale: TemplateChild<gtk::Scale>,
        #[template_child]
        pub lyrics_pane_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub queue_pane_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub online_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub lyrembed_status: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub romanize_status: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub layout_hint: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub lyrembed_path_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        pub lyrembed_setup: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub lyrembed_steps: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub lyrembed_server_status: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub lyrembed_server_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        pub lyrembed_server_key_row: TemplateChild<adw::PasswordEntryRow>,
        #[template_child]
        pub lyrembed_server_folder_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        pub lyrembed_certificate_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub lyrembed_certificate_choose: TemplateChild<gtk::Button>,
        #[template_child]
        pub lyrembed_certificate_remove: TemplateChild<gtk::Button>,
        #[template_child]
        pub nas_pull_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub nas_pull_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub nas_left_out_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub nas_left_out_choose: TemplateChild<gtk::Button>,
        #[template_child]
        pub nas_check_again: TemplateChild<gtk::Button>,
        #[template_child]
        pub nas_gone_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub nas_gone_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub nas_address_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        pub nas_user_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        pub nas_password_row: TemplateChild<adw::PasswordEntryRow>,
        #[template_child]
        pub nas_music_folder_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        pub nas_folder_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub nas_folder_choose: TemplateChild<gtk::Button>,
        #[template_child]
        pub nas_folder_remove: TemplateChild<gtk::Button>,
        #[template_child]
        pub cdport_status: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub cdport_library: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub cdport_path_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        pub cdport_setup: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub cdport_steps: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub tag_editor_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub tag_editor_command_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        pub ear_tag_status: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub tag_editor_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub wikidata_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub spotify_photos_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub deezer_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub new_releases_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub lrclib_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub updates_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub spotify_app_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub analysis_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub analysis_progress_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub analysis_bar: TemplateChild<gtk::ProgressBar>,
        #[template_child]
        pub analysis_pause: TemplateChild<gtk::Button>,
        pub folder_rows: RefCell<Vec<adw::ActionRow>>,
        #[template_child]
        pub sync_group: TemplateChild<adw::PreferencesGroup>,
        pub sync_device_rows: RefCell<Vec<adw::PreferencesRow>>,
        pub settings: OnceCell<gio::Settings>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PreferencesDialog {
        const NAME: &'static str = "JewelcasePreferencesDialog";
        type Type = super::PreferencesDialog;
        type ParentType = adw::PreferencesDialog;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.install_action_async(
                "prefs.choose-sync-folder",
                None,
                |dialog, _, _| async move {
                    dialog.choose_sync_folder().await;
                },
            );
            klass.install_action("prefs.sync-now", None, |dialog, _, _| dialog.sync_now());
            klass.install_action_async("prefs.add-folder", None, |dialog, _, _| async move {
                dialog.add_folder().await;
            });
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for PreferencesDialog {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            // Once shown: the pages are in the dialog's tree only then.
            obj.connect_map(|dialog| widen_pages(dialog.upcast_ref()));

            let settings = gio::Settings::new(APP_ID);
            settings.connect_changed(
                Some("library-folders"),
                glib::clone!(
                    #[weak]
                    obj,
                    move |_, _| obj.refresh_folders()
                ),
            );
            settings
                .bind("restore-queue", &*self.restore_queue_row, "active")
                .build();
            settings
                .bind("sync-connected-phone", &*self.sync_phone_row, "active")
                .build();
            settings
                .bind("listening-stats", &*self.stats_row, "active")
                .build();
            settings
                .bind("visualizer", &*self.visualizer_row, "active")
                .build();
            settings
                .bind("show-volume-percent", &*self.volume_percent_row, "active")
                .build();
            crate::storage::fill(obj.upcast_ref(), &self.storage_group);
            self.delete_stats_row.connect_activated(glib::clone!(
                #[weak]
                obj,
                move |_| obj.ask_delete_stats()
            ));
            bind_choice(&settings, "start-view", &self.start_view_row, &START_VIEWS);
            bind_choice(&settings, "style", &self.style_row, &crate::style::STYLES);
            self.setup_language(&settings);
            self.setup_app_icon(&settings);
            let sorts = &crate::widgets::DEFAULT_PLAYLIST_SORTS;
            bind_choice(&settings, "playlist-sort", &self.playlist_sort_row, sorts);
            bind_choice(
                &settings,
                "spotify-playlist-sort",
                &self.spotify_playlist_sort_row,
                sorts,
            );
            bind_choice(
                &settings,
                "popular-songs",
                &self.popular_row,
                &crate::widgets::POPULAR_CHOICES,
            );
            bind_choice(
                &settings,
                "popular-click",
                &self.popular_click_row,
                &crate::widgets::POPULAR_CLICKS,
            );
            settings
                .bind("tile-size", &self.tile_size_scale.adjustment(), "value")
                .mapping(|value, _| Some(f64::from(value.get::<i32>()?).to_value()))
                .set_mapping(|value, _| {
                    Some((value.get::<f64>().ok()?.round() as i32).to_variant())
                })
                .build();
            bind_choice(&settings, "lyrics-pane", &self.lyrics_pane_row, &PANE_MODES);
            bind_choice(&settings, "queue-pane", &self.queue_pane_row, &PANE_MODES);
            bind_choice(
                &settings,
                "lyrics-layout",
                &self.lyrics_layout_row,
                &LYRICS_LAYOUTS,
            );
            settings
                .bind("online-metadata", &*self.online_row, "active")
                .build();
            settings
                .bind("metadata-wikidata", &*self.wikidata_row, "active")
                .build();
            settings
                .bind("metadata-spotify", &*self.spotify_photos_row, "active")
                .build();
            settings
                .bind("metadata-deezer", &*self.deezer_row, "active")
                .build();
            settings
                .bind("new-releases", &*self.new_releases_row, "active")
                .build();
            settings
                .bind("lyrics-lrclib", &*self.lrclib_row, "active")
                .build();
            settings
                .bind("check-updates", &*self.updates_row, "active")
                .build();
            settings
                .bind("spotify-links-in-app", &*self.spotify_app_row, "active")
                .build();
            self.setup_analysis(&settings);
            self.setup_integrations(&settings);
            // Answering here counts as answering the Artists view's question.
            self.online_row.connect_active_notify(glib::clone!(
                #[weak]
                settings,
                move |_| {
                    let _ = settings.set_boolean("online-metadata-asked", true);
                }
            ));
            bind_choice(
                &settings,
                "replaygain",
                &self.replaygain_row,
                &REPLAYGAIN_MODES,
            );
            settings
                .bind("crossfade", &*self.crossfade_row, "value")
                .build();
            settings
                .bind("crossfade-albums", &*self.crossfade_albums_row, "active")
                .build();
            settings
                .bind("crossfade-smart", &*self.crossfade_smart_row, "active")
                .build();
            for row in [&*self.crossfade_albums_row, &*self.crossfade_smart_row] {
                self.crossfade_row
                    .bind_property("value", row, "sensitive")
                    .transform_to(|_, value: f64| Some(value > 0.0))
                    .sync_create()
                    .build();
            }
            self.settings.set(settings).expect("settings are set once");
            obj.refresh_folders();
            // Reads the settings: only once they're set above.
            obj.show_sync_state();
            obj.add(&crate::spotify::preferences::page());
        }
    }

    impl PreferencesDialog {
        /// The system's language or one of the translations; a change offers
        /// the restart it needs.
        fn setup_language(&self, settings: &gio::Settings) {
            use crate::i18n::{LANGUAGES, SYSTEM};

            let system = gettext("System Language");
            let names: Vec<&str> = std::iter::once(system.as_str())
                .chain(LANGUAGES.iter().map(|l| l.name))
                .collect();
            self.language_row
                .set_model(Some(&gtk::StringList::new(&names)));
            static CODES: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
                std::iter::once(SYSTEM)
                    .chain(LANGUAGES.iter().map(|l| l.code))
                    .collect()
            });
            bind_choice(settings, "language", &self.language_row, &CODES);
            let shown: RefCell<Option<adw::Toast>> = RefCell::default();
            let obj = self.obj();
            settings.connect_changed(
                Some("language"),
                glib::clone!(
                    #[weak]
                    obj,
                    move |settings, _| {
                        if let Some(toast) = shown.take() {
                            toast.dismiss();
                        }
                        // Back to the language it runs in: nothing to do.
                        if !crate::i18n::needs_restart(settings) {
                            return;
                        }
                        let toast = adw::Toast::builder()
                            .title(gettext("Jewelcase needs to restart for this language"))
                            .button_label(gettext("_Restart Now"))
                            .timeout(0)
                            .build();
                        toast.connect_button_clicked(|_| crate::restart::restart());
                        obj.add_toast(toast.clone());
                        shown.replace(Some(toast));
                    }
                ),
            );
        }

        /// The app icon's disc: one preview per choice, the chosen one
        /// selected.
        fn setup_app_icon(&self, settings: &gio::Settings) {
            if !crate::app_icon::available() {
                self.app_icon_group.set_visible(false);
                return;
            }
            let picker = &*self.app_icon_box;
            // In the order of the dialog's opening, so a click doesn't
            // move the discs under the pointer.
            let order = crate::app_icon::picker_order(&settings.string("app-icon"));
            for icon in &order {
                let image = gtk::Image::builder()
                    .icon_name(crate::app_icon::preview_name(icon))
                    .pixel_size(48)
                    .margin_top(6)
                    .margin_bottom(6)
                    .margin_start(6)
                    .margin_end(6)
                    .build();
                image.add_css_class("icon-dropshadow");
                let title = crate::app_icon::title(icon);
                let child = gtk::FlowBoxChild::builder()
                    .child(&image)
                    .tooltip_text(&title)
                    .build();
                child.update_property(&[gtk::accessible::Property::Label(&title)]);
                picker.append(&child);
            }
            let order = std::rc::Rc::new(order);
            let select = glib::clone!(
                #[weak]
                picker,
                #[strong]
                order,
                move |settings: &gio::Settings| {
                    let chosen = settings.string("app-icon");
                    let index = order.iter().position(|icon| *icon == chosen).unwrap_or(0);
                    if let Some(child) = picker.child_at_index(index as i32) {
                        picker.select_child(&child);
                    }
                }
            );
            select(settings);
            settings.connect_changed(Some("app-icon"), move |settings, _| select(settings));
            picker.connect_child_activated(glib::clone!(
                #[weak]
                settings,
                move |_, child| {
                    let index = child.index().max(0) as usize;
                    if let Some(icon) = order.get(index) {
                        let _ = settings.set_string("app-icon", icon);
                    }
                }
            ));
        }

        /// Song analysis: on/off, progress, pause (§7).
        fn setup_analysis(&self, settings: &gio::Settings) {
            bind_choice(
                settings,
                "analysis-mode",
                &self.analysis_row,
                &ANALYSIS_MODES,
            );
            let analyzer = crate::application::JewelcaseApplication::get().analyzer();
            let row = self.analysis_progress_row.get();
            let bar = self.analysis_bar.get();
            let pause = self.analysis_pause.get();
            let update = glib::clone!(
                #[weak]
                row,
                #[weak]
                bar,
                #[weak]
                pause,
                #[strong]
                settings,
                move |analyzer: &crate::analyzer::Analyzer| {
                    let (done, total) = (analyzer.analyzed(), analyzer.total());
                    bar.set_fraction(if total > 0 {
                        f64::from(done) / f64::from(total)
                    } else {
                        0.0
                    });
                    // Translators: {done} and {total} are song counts.
                    row.set_title(
                        &gettext("{done} of {total} songs analyzed")
                            .replace("{done}", &done.to_string())
                            .replace("{total}", &total.to_string()),
                    );
                    let status = if total > 0 && done >= total {
                        gettext("Done")
                    } else if settings.string("analysis-mode") == "off" {
                        gettext("Off")
                    } else if analyzer.paused() {
                        gettext("Paused")
                    } else if analyzer.on_battery() {
                        gettext("Waiting while on battery")
                    } else if analyzer.busy() {
                        gettext("Analyzing…")
                    } else {
                        gettext("Waiting")
                    };
                    row.set_subtitle(&status);
                    let paused = analyzer.paused();
                    pause.set_icon_name(if paused {
                        "media-playback-start-symbolic"
                    } else {
                        "media-playback-pause-symbolic"
                    });
                    crate::widgets::set_accessible_label(
                        &pause,
                        &if paused {
                            gettext("Resume")
                        } else {
                            gettext("Pause")
                        },
                    );
                    pause.set_visible(done < total && settings.string("analysis-mode") != "off");
                }
            );
            update(&analyzer);
            // Disconnected when the dialog goes (the setting's handler holds
            // the settings themselves, which would stay forever).
            let obj = self.obj();
            for property in ["analyzed", "total", "busy", "paused", "on-battery"] {
                let update = update.clone();
                let id = analyzer
                    .connect_notify_local(Some(property), move |analyzer, _| update(analyzer));
                crate::widgets::disconnect_with(&*obj, &analyzer, id);
            }
            let on_setting = update.clone();
            let analyzer_for_setting = analyzer.clone();
            let id = settings.connect_changed(Some("analysis-mode"), move |_, _| {
                on_setting(&analyzer_for_setting)
            });
            crate::widgets::disconnect_with(&*obj, settings, id);
            pause.connect_clicked(move |_| {
                analyzer.set_paused(!analyzer.paused());
                update(&analyzer);
            });
        }

        /// lyrembed on a server: the key goes to the keyring (never shown
        /// again), the certificate's PEM text into the settings.
        fn setup_lyrembed_server(&self, settings: &gio::Settings) {
            let obj = self.obj();
            self.lyrembed_server_key_row.connect_apply(glib::clone!(
                #[weak]
                obj,
                move |row| {
                    let key = crate::widgets::take_applied(row).trim().to_owned();
                    glib::spawn_future_local(async move {
                        let (saved, done) = if key.is_empty() {
                            (
                                crate::spotify::keyring::delete_lyrembed_server_key().await,
                                gettext("Key removed"),
                            )
                        } else {
                            (
                                crate::spotify::keyring::save_lyrembed_server_key(key).await,
                                gettext("Key saved"),
                            )
                        };
                        match saved {
                            Ok(()) => obj.toast(&done),
                            Err(err) => {
                                tracing::warn!("Cannot store lyrembed's server key: {err}");
                                obj.toast(&gettext("The key couldn't be saved in the keyring"));
                            }
                        }
                        crate::application::JewelcaseApplication::get()
                            .tools()
                            .detect();
                    });
                }
            ));
            self.lyrembed_certificate_choose
                .connect_clicked(glib::clone!(
                    #[weak]
                    obj,
                    move |_| {
                        glib::spawn_future_local(async move { obj.choose_certificate().await });
                    }
                ));
            self.lyrembed_certificate_remove
                .connect_clicked(glib::clone!(
                    #[weak]
                    settings,
                    move |_| {
                        settings.reset("lyrembed-server-certificate");
                    }
                ));
            settings.connect_changed(
                Some("lyrembed-server-certificate"),
                glib::clone!(
                    #[weak]
                    obj,
                    move |_, _| obj.show_certificate()
                ),
            );
            obj.show_certificate();
        }

        /// The pull from the NAS: its row follows the pull's state; the
        /// password goes to the keyring (never shown again).
        fn setup_nas(&self, settings: &gio::Settings) {
            let obj = self.obj();
            self.nas_password_row.connect_apply(glib::clone!(
                #[weak]
                obj,
                move |row| {
                    let password = crate::widgets::take_applied(row);
                    glib::spawn_future_local(async move {
                        let (saved, done) = if password.is_empty() {
                            (
                                crate::spotify::keyring::delete_nas_password().await,
                                gettext("Password removed"),
                            )
                        } else {
                            (
                                crate::spotify::keyring::save_nas_password(password).await,
                                gettext("Password saved"),
                            )
                        };
                        match saved {
                            Ok(()) => obj.toast(&done),
                            Err(err) => {
                                tracing::warn!("Cannot store the NAS password: {err}");
                                obj.toast(&gettext(
                                    "The password couldn't be saved in the keyring",
                                ));
                            }
                        }
                    });
                }
            ));
            let nas = crate::application::JewelcaseApplication::get().nas();
            self.nas_pull_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                #[weak]
                nas,
                move |_| match nas.state() {
                    crate::nas::State::Pulling(_) => nas.stop(),
                    crate::nas::State::Ready(plan) if plan.has_work() => nas.pull(),
                    crate::nas::State::EmptyHere(files) => obj.ask_refill(files),
                    _ => nas.check(),
                }
            ));
            self.nas_check_again.connect_clicked(glib::clone!(
                #[weak]
                nas,
                move |_| nas.check()
            ));
            self.nas_gone_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| obj.ask_remove_gone()
            ));
            self.nas_left_out_choose.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| crate::widgets::nas_folders::present(&obj)
            ));
            self.nas_folder_choose.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    glib::spawn_future_local(async move { obj.choose_nas_folder().await });
                }
            ));
            self.nas_folder_remove.connect_clicked(glib::clone!(
                #[weak]
                settings,
                move |_| settings.reset("nas-folder")
            ));
            let changed = nas.connect_local(
                "changed",
                false,
                glib::clone!(
                    #[weak]
                    obj,
                    #[upgrade_or]
                    None,
                    move |_| {
                        obj.show_nas();
                        None
                    }
                ),
            );
            crate::widgets::disconnect_with(&*obj, &nas, changed);
            for key in [
                "nas-address",
                "nas-user",
                "nas-folder",
                "nas-music-folder",
                "nas-left-out",
                "library-folders",
            ] {
                settings.connect_changed(
                    Some(key),
                    glib::clone!(
                        #[weak]
                        obj,
                        move |_, _| obj.show_nas()
                    ),
                );
            }
            obj.show_nas();
        }

        fn setup_integrations(&self, settings: &gio::Settings) {
            // Paths apply when the entry is confirmed (Enter), not per key.
            for (row, key) in [
                (&*self.lyrembed_path_row, "lyrembed-path"),
                (&*self.cdport_path_row, "cdport-path"),
                (&*self.tag_editor_command_row, "tag-editor-command"),
                (&*self.lyrembed_server_row, "lyrembed-server"),
                (&*self.lyrembed_server_folder_row, "lyrembed-server-folder"),
                (&*self.nas_address_row, "nas-address"),
                (&*self.nas_user_row, "nas-user"),
                (&*self.nas_music_folder_row, "nas-music-folder"),
            ] {
                row.set_text(&settings.string(key));
                row.set_show_apply_button(true);
                row.connect_apply(glib::clone!(
                    #[weak]
                    settings,
                    move |row| {
                        let _ = settings.set_string(key, row.text().trim());
                    }
                ));
            }
            settings
                .bind("tag-editor", &*self.tag_editor_row, "selected")
                .mapping(|value, _| {
                    let editor = value.get::<String>()?;
                    // "auto" (cdport's choice of editor, before it had its
                    // own) is cdport's now.
                    let editor = if editor == "auto" {
                        "cdport".into()
                    } else {
                        editor
                    };
                    let index = TAG_EDITORS.iter().position(|e| *e == editor)?;
                    Some((index as u32).to_value())
                })
                .set_mapping(|value, _| {
                    let index = value.get::<u32>().ok()? as usize;
                    TAG_EDITORS.get(index).map(|e| e.to_variant())
                })
                .build();
            self.tag_editor_row
                .bind_property("selected", &*self.tag_editor_command_row, "sensitive")
                .transform_to(|_, selected: u32| Some(selected == 4))
                .sync_create()
                .build();

            let obj = self.obj();
            let tools = crate::application::JewelcaseApplication::get().tools();
            let detected = tools.connect_local(
                "detected",
                false,
                glib::clone!(
                    #[weak]
                    obj,
                    #[upgrade_or]
                    None,
                    move |_| {
                        obj.show_tools();
                        None
                    }
                ),
            );
            crate::widgets::disconnect_with(&*obj, &tools, detected);
            self.setup_lyrembed_server(settings);
            self.setup_nas(settings);
            obj.show_tools();
            // Looked for again: installed or set up since the last look.
            tools.detect();
            // A Flatpak doesn't see the programs: only D-Bus counts there.
            let flatpak = crate::config::is_flatpak();
            self.lyrembed_path_row.set_visible(!flatpak);
            self.cdport_path_row.set_visible(!flatpak);
            // There only cdport's tag editor works (over D-Bus).
            self.tag_editor_group.set_visible(!flatpak);
        }
    }

    impl WidgetImpl for PreferencesDialog {}
    impl AdwDialogImpl for PreferencesDialog {}
    impl PreferencesDialogImpl for PreferencesDialog {}
}

glib::wrapper! {
    pub struct PreferencesDialog(ObjectSubclass<imp::PreferencesDialog>)
        @extends gtk::Widget, adw::Dialog, adw::PreferencesDialog,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::ShortcutManager;
}

impl PreferencesDialog {
    pub fn new() -> Self {
        glib::Object::new()
    }

    fn settings(&self) -> &gio::Settings {
        self.imp()
            .settings
            .get()
            .expect("settings are set in constructed()")
    }

    /// Deletes the play log after asking (the history stays).
    fn ask_delete_stats(&self) {
        let dialog = adw::AlertDialog::new(
            Some(&gettext("Delete Listening Statistics?")),
            Some(&gettext(
                "This deletes everything you’ve played so far from the statistics. It can’t be undone. Recently Played stays.",
            )),
        );
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("delete", &gettext("_Delete")),
        ]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.connect_response(
            Some("delete"),
            glib::clone!(
                #[weak(rename_to = preferences)]
                self,
                move |_, _| {
                    let library = crate::application::JewelcaseApplication::get().library();
                    let deleted = library.db().map(|mut db| db.delete_play_log());
                    match deleted {
                        Some(Ok(())) => {
                            preferences.add_toast(adw::Toast::new(&gettext("Statistics deleted")));
                        }
                        Some(Err(err)) => {
                            tracing::warn!("Cannot delete the statistics: {err}");
                            preferences.add_toast(adw::Toast::new(&gettext(
                                "The statistics couldn't be deleted",
                            )));
                        }
                        None => {}
                    }
                }
            ),
        );
        dialog.present(Some(self));
    }

    fn refresh_folders(&self) {
        let imp = self.imp();
        for row in imp.folder_rows.take() {
            imp.folders_group.remove(&row);
        }

        let folders = library_folders::load(self.settings());
        let rows: Vec<adw::ActionRow> = if folders.is_empty() {
            vec![
                adw::ActionRow::builder()
                    .title(gettext("No music folders"))
                    .css_classes(["dim-label"])
                    .build(),
            ]
        } else {
            folders
                .iter()
                .map(|folder| self.folder_row(folder))
                .collect()
        };
        for row in &rows {
            imp.folders_group.add(row);
        }
        imp.folder_rows.replace(rows);
    }

    fn folder_row(&self, folder: &Path) -> adw::ActionRow {
        let name = folder.file_name().map_or_else(
            || folder.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        let row = {
            let row = adw::ActionRow::builder().use_markup(false).build();
            row.set_title(&name);
            row.set_subtitle(&folder.display().to_string());
            row
        };
        row.add_prefix(&gtk::Image::from_icon_name("folder-music-symbolic"));

        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        crate::widgets::set_accessible_label(&remove, &gettext("Remove"));
        let folder = folder.to_path_buf();
        remove.connect_clicked(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |_| dialog.remove_folder(&folder)
        ));
        row.add_suffix(&remove);
        row
    }

    /// The folder Jewelcase and Jewelcase Mobile exchange their sync files in (CONCEPT.md §6.4).
    async fn choose_sync_folder(&self) {
        let file_dialog = gtk::FileDialog::builder()
            .title(gettext("Choose Sync Folder"))
            .modal(true)
            .build();
        let parent = self.root().and_downcast::<gtk::Window>();
        let file = match file_dialog.select_folder_future(parent.as_ref()).await {
            Ok(file) => file,
            Err(err) => {
                if !err.matches(gtk::DialogError::Dismissed) {
                    tracing::warn!("Folder chooser failed: {err}");
                }
                return;
            }
        };
        let Some(folder) = file.path() else {
            self.toast(&gettext("Only local folders can be the sync folder"));
            return;
        };
        if let Err(err) = self
            .settings()
            .set_string("sync-folder", &folder.to_string_lossy())
        {
            tracing::warn!("Cannot keep the sync folder: {err}");
            return;
        }
        self.sync_now();
    }

    fn sync_now(&self) {
        self.action_set_enabled("prefs.sync-now", false);
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            async move {
                crate::sync::sync_now().await;
                dialog.action_set_enabled("prefs.sync-now", true);
                dialog.show_sync_state();
            }
        ));
    }

    /// The sync folder, and how the last sync went.
    fn show_sync_state(&self) {
        let imp = self.imp();
        let folder = self.settings().string("sync-folder");
        imp.sync_folder_row.set_subtitle(
            if folder.is_empty() {
                gettext("Not set")
            } else {
                folder.to_string()
            }
            .as_str(),
        );
        imp.sync_status_row.set_sensitive(!folder.is_empty());
        let status = match crate::sync::last() {
            None => gettext("Not synced yet this session"),
            Some(Err(err)) => gettext("The sync failed: {}").replace("{}", &err),
            Some(Ok(done)) if done.devices.is_empty() => {
                gettext("Synced. Your phone hasn’t used this folder yet")
            }
            Some(Ok(done)) if done.synced().is_empty() => {
                gettext("Synced. All other devices are turned off below")
            }
            Some(Ok(done)) => gettext("Synced with {}").replace("{}", &done.synced().join(", ")),
        };
        imp.sync_status_row.set_subtitle(&status);
        self.show_sync_devices();
    }

    /// The other devices in the sync folder, each a switch: turned off, its file isn't read.
    fn show_sync_devices(&self) {
        let imp = self.imp();
        for row in imp.sync_device_rows.take() {
            imp.sync_group.remove(&row);
        }
        let devices = crate::sync::devices();
        if devices.is_empty() {
            return;
        }
        let mut rows: Vec<adw::PreferencesRow> = vec![
            adw::ActionRow::builder()
                .title(gettext("Devices in the Folder"))
                .subtitle(gettext(
                    "Turn on the devices you want to sync with. If you turn one off, the data you already have from it stays. Its data can still arrive through another device that syncs with it.",
                ))
                .build()
                .upcast(),
        ];
        for device in &devices {
            let written = crate::format::days_ago(device.written / 1000);
            // Translators: {} is when, e.g. "today" or "3 days ago".
            let mut subtitle = gettext("Last change: {}").replace("{}", &written);
            if devices.iter().filter(|d| d.name == device.name).count() > 1 {
                subtitle = format!("{subtitle} · {}", &device.id[..device.id.len().min(8)]);
            }
            let row = adw::SwitchRow::builder()
                .use_markup(false)
                .title(device.name.as_str())
                .subtitle(subtitle)
                .active(device.synced)
                .build();
            let id = device.id.clone();
            row.connect_active_notify(glib::clone!(
                #[weak(rename_to = dialog)]
                self,
                move |row| {
                    let (id, on) = (id.clone(), row.is_active());
                    // Later also as the rows are made anew: not in the row's own signal.
                    glib::spawn_future_local(glib::clone!(
                        #[weak]
                        dialog,
                        async move {
                            crate::sync::set_synced(&id, on).await;
                            dialog.show_sync_state();
                        }
                    ));
                }
            ));
            rows.push(row.upcast());
        }
        for row in &rows {
            imp.sync_group.add(row);
        }
        imp.sync_device_rows.replace(rows);
    }

    async fn add_folder(&self) {
        let file_dialog = gtk::FileDialog::builder()
            .title(gettext("Add Music Folder"))
            .modal(true)
            .build();
        let parent = self.root().and_downcast::<gtk::Window>();
        let file = match file_dialog.select_folder_future(parent.as_ref()).await {
            Ok(file) => file,
            Err(err) => {
                if !err.matches(gtk::DialogError::Dismissed) {
                    tracing::warn!("Folder chooser failed: {err}");
                }
                return;
            }
        };
        let Some(candidate) = file.path() else {
            self.toast(&gettext("Only local folders can be library folders"));
            return;
        };

        let mut folders = library_folders::load(self.settings());
        let home = glib::home_dir();
        match validate_new_folder(&candidate, &folders, Some(home.as_path())) {
            Ok(folder) => {
                folders.push(folder);
                self.store(&folders);
            }
            Err(err) => {
                tracing::info!("Refused library folder {}: {err}", candidate.display());
                self.toast(&folder_error_message(&err));
            }
        }
    }

    fn remove_folder(&self, folder: &Path) {
        let folders: Vec<PathBuf> = library_folders::load(self.settings())
            .into_iter()
            .filter(|f| f != folder)
            .collect();
        self.store(&folders);
    }

    fn store(&self, folders: &[PathBuf]) {
        if let Err(err) = library_folders::store(self.settings(), folders) {
            tracing::warn!("Failed to save library folders: {err}");
        }
    }

    /// The NAS's share (or its music folder) mounted here. Chosen through
    /// the folder chooser: in the Flatpak its portal is what lets the app
    /// read a folder outside Music.
    async fn choose_nas_folder(&self) {
        let file_dialog = gtk::FileDialog::builder()
            .title(gettext("Choose Where the NAS Is Mounted"))
            .modal(true)
            .build();
        let parent = self.root().and_downcast::<gtk::Window>();
        let file = match file_dialog.select_folder_future(parent.as_ref()).await {
            Ok(file) => file,
            Err(err) => {
                if !err.matches(gtk::DialogError::Dismissed) {
                    tracing::warn!("Folder chooser failed: {err}");
                }
                return;
            }
        };
        let Some(path) = file.path() else {
            self.toast(&gettext("Only folders mounted here can be chosen"));
            return;
        };
        let _ = self
            .settings()
            .set_string("nas-folder", &path.to_string_lossy());
    }

    /// The pull from the NAS: what it would do or does, and its buttons.
    fn show_nas(&self) {
        use crate::nas::State;
        let imp = self.imp();
        // Not `self.settings()`: this runs before `constructed` sets them.
        let mounted = gio::Settings::new(APP_ID).string("nas-folder");
        let mounted = mounted.trim();
        imp.nas_folder_row.set_subtitle(&if mounted.is_empty() {
            gettext("Not found. If the NAS is mounted on this computer, choose its folder")
        } else {
            crate::tools::host_path(Path::new(mounted))
                .to_string_lossy()
                .into_owned()
        });
        imp.nas_folder_remove.set_visible(!mounted.is_empty());
        let nas = crate::application::JewelcaseApplication::get().nas();
        let state = nas.state();
        let setup = nas.setup();
        let left_out = nas.left_out();
        imp.nas_left_out_row.set_subtitle(&if left_out.is_empty() {
            gettext("All folders")
        } else {
            // Translators: {} are the folders left out, "Audiobooks, Pop/Old".
            gettext("Without {}").replace("{}", &left_out.join(", "))
        });
        imp.nas_left_out_choose
            .set_sensitive(setup.is_ok() && !nas.is_busy());
        imp.nas_pull_row
            .set_subtitle(&crate::nas::state_text(&state, &setup));
        let (label, offered) = match &state {
            State::Pulling(_) => (gettext("_Stop"), true),
            State::Ready(plan) if plan.has_work() => (gettext("_Pull"), setup.is_ok()),
            State::EmptyHere(_) => (gettext("_Copy Again…"), setup.is_ok()),
            _ => (gettext("_Check"), setup.is_ok()),
        };
        imp.nas_pull_button.set_label(&label);
        imp.nas_pull_button.set_sensitive(
            offered && !matches!(state, State::Checking) && (!nas.is_busy() || nas.is_pulling()),
        );
        let ready = matches!(&state, State::Ready(plan) if plan.has_work());
        imp.nas_pull_button
            .set_css_classes(if ready { &["suggested-action"] } else { &[] });
        imp.nas_check_again
            .set_visible((ready || matches!(state, State::EmptyHere(_))) && !nas.is_busy());
        let gone = nas.gone();
        imp.nas_gone_row.set_visible(!gone.is_empty());
        imp.nas_gone_row.set_subtitle(
            &ngettext(
                "{} file the pull copied isn’t on the NAS any more",
                "{} files the pull copied aren’t on the NAS any more",
                gone.len() as u32,
            )
            .replace("{}", &gone.len().to_string()),
        );
        imp.nas_gone_button.set_sensitive(!nas.is_busy());
    }

    /// The music folder is empty, though files were pulled into it: they come
    /// again only if the user says so.
    fn ask_refill(&self, files: usize) {
        let nas = crate::application::JewelcaseApplication::get().nas();
        let dialog = adw::AlertDialog::new(
            Some(&gettext("Copy Everything Again?")),
            Some(
                &ngettext(
                    "The music folder is empty, but {} file was copied into it before. If the folder is on a disk that isn’t connected, connect it first: else the music goes onto this computer’s own disk.",
                    "The music folder is empty, but {} files were copied into it before. If the folder is on a disk that isn’t connected, connect it first: else the music goes onto this computer’s own disk.",
                    files as u32,
                )
                .replace("{}", &files.to_string()),
            ),
        );
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("copy", &gettext("_Copy Again")),
        ]);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.connect_response(Some("copy"), move |_, _| nas.refill());
        dialog.present(Some(self));
    }

    /// The copies of files gone from the NAS go to the trash, if the user agrees.
    fn ask_remove_gone(&self) {
        let nas = crate::application::JewelcaseApplication::get().nas();
        let gone = nas.gone();
        if gone.is_empty() {
            return;
        }
        const SHOWN: usize = 12;
        let mut list: Vec<String> = gone.iter().take(SHOWN).cloned().collect();
        if gone.len() > SHOWN {
            // Translators: {} is a number of files.
            list.push(
                ngettext("and {} more", "and {} more", (gone.len() - SHOWN) as u32)
                    .replace("{}", &(gone.len() - SHOWN).to_string()),
            );
        }
        let dialog = adw::AlertDialog::new(
            Some(
                &ngettext(
                    "Move {} File to the Trash?",
                    "Move {} Files to the Trash?",
                    gone.len() as u32,
                )
                .replace("{}", &gone.len().to_string()),
            ),
            Some(&format!(
                "{}\n\n{}",
                gettext("These files are no longer on the NAS. Your own files stay."),
                list.join("\n")
            )),
        );
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("trash", &gettext("_Move to Trash")),
        ]);
        dialog.set_response_appearance("trash", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.connect_response(Some("trash"), move |_, _| nas.remove_gone());
        dialog.present(Some(self));
    }

    /// The certificates set for lyrembed's server and the NAS, besides the
    /// system's.
    fn show_certificate(&self) {
        let imp = self.imp();
        let pem = gio::Settings::new(APP_ID).string("lyrembed-server-certificate");
        let count = jewelcase_tools::lyrembed_server::parse_certificates(&pem).len();
        let text = if count == 0 {
            gettext("Only needed if your server uses its own certificate")
        } else {
            // Translators: {} is a number of certificates.
            ngettext(
                "{} certificate added",
                "{} certificates added",
                count as u32,
            )
            .replace("{}", &count.to_string())
        };
        imp.lyrembed_certificate_row.set_subtitle(&text);
        imp.lyrembed_certificate_remove.set_visible(count > 0);
    }

    /// The server's root certificate from a file (`root.crt`): only its
    /// certificates are kept.
    async fn choose_certificate(&self) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&gettext("Certificates")));
        for pattern in ["*.crt", "*.pem", "*.cer"] {
            filter.add_pattern(pattern);
        }
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let file_dialog = gtk::FileDialog::builder()
            .title(gettext("Choose the Server’s Certificate"))
            .modal(true)
            .filters(&filters)
            .build();
        let parent = self.root().and_downcast::<gtk::Window>();
        let file = match file_dialog.open_future(parent.as_ref()).await {
            Ok(file) => file,
            Err(err) => {
                if !err.matches(gtk::DialogError::Dismissed) {
                    tracing::warn!("File chooser failed: {err}");
                }
                return;
            }
        };
        let text = match file.load_contents_future().await {
            Ok((bytes, _)) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(err) => {
                tracing::warn!("Cannot read the certificate: {err}");
                self.toast(&gettext("The file couldn't be read"));
                return;
            }
        };
        let blocks = jewelcase_tools::lyrembed_server::certificate_blocks(&text);
        if jewelcase_tools::lyrembed_server::parse_certificates(&blocks).is_empty() {
            self.toast(&gettext(
                "This file contains no certificate (PEM format needed)",
            ));
            return;
        }
        let _ = gio::Settings::new(APP_ID).set_string("lyrembed-server-certificate", &blocks);
    }

    /// lyrembed on a server: whether it answers, and what with.
    fn show_server(&self, detected: &crate::tools::Detected) {
        let imp = self.imp();
        let text = match &detected.server {
            None => gettext("None set"),
            Some(found) => match &found.info {
                Ok(info) => {
                    let version = info
                        .version
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "?".to_owned());
                    // Translators: {version} is lyrembed's, {folder} the server's music folder.
                    gettext("lyrembed {version} · music folder {folder}")
                        .replace("{version}", &version)
                        .replace("{folder}", &info.music_folder.display().to_string())
                }
                // Translators: {} says why, e.g. "the server doesn't answer: …".
                Err(why) => gettext("Not usable: {}").replace("{}", why),
            },
        };
        imp.lyrembed_server_status.set_subtitle(&text);
    }

    /// Found / version / path of each tool, or the steps to install and
    /// set it up (§10.0).
    fn show_tools(&self) {
        let imp = self.imp();
        let detected = crate::application::JewelcaseApplication::get()
            .tools()
            .detected();
        let flatpak = crate::config::is_flatpak();
        let image_based = jewelcase_tools::image_based_host();

        // lyrembed
        self.show_server(&detected);
        let lyrembed = &detected.lyrembed;
        imp.lyrembed_status
            .set_subtitle(&companion_status(lyrembed, flatpak));
        let server = detected.server_info();
        imp.romanize_status
            .set_visible(lyrembed.usable() || server.is_some());
        let romanize = if detected.can_romanize_here() {
            gettext("Shows lyrics in Latin letters too; your files stay as they are")
        } else if detected.can_romanize() {
            gettext(
                "Shows lyrics in Latin letters too, made by lyrembed on the server; your files stay as they are",
            )
        } else if !lyrembed.usable() {
            gettext("Not available: lyrembed on the server is missing its romanization packages")
        } else {
            // §5.1: without "romanize --stdio", lyrics show as tagged.
            gettext(
                "Needs a newer lyrembed. Update it on its page, or with “pipx upgrade lyrembed”",
            )
        };
        imp.romanize_status.set_subtitle(&romanize);
        // What the files get from lyrembed: here, else on the server.
        let replaces = if lyrembed.usable() {
            !lyrembed.config.keeps_original()
        } else {
            server.is_some_and(|info| !info.keeps_original())
        };
        imp.layout_hint.set_visible(replaces);
        self.show_setup(
            &imp.lyrembed_setup,
            &imp.lyrembed_steps,
            lyrembed_setup(lyrembed, flatpak, image_based),
        );

        // cdport
        let cdport = &detected.cdport;
        imp.cdport_status
            .set_subtitle(&companion_status(cdport, flatpak));
        imp.cdport_library.set_visible(cdport.usable());
        imp.cdport_library.set_subtitle(
            &cdport
                .config
                .library_dir
                .as_ref()
                .map(|dir| dir.display().to_string())
                .unwrap_or_else(|| gettext("Asked on first use")),
        );
        self.show_setup(
            &imp.cdport_setup,
            &imp.cdport_steps,
            cdport_setup(cdport, flatpak, image_based),
        );

        imp.ear_tag_status.set_subtitle(&if detected.ear_tag {
            gettext("Installed")
        } else {
            gettext("Not installed. Get it from GNOME Software.")
        });
    }

    /// Fills a setup group (hidden without one).
    fn show_setup(&self, group: &adw::PreferencesGroup, list: &gtk::ListBox, setup: Option<Setup>) {
        list.remove_all();
        let Some(setup) = setup else {
            group.set_visible(false);
            return;
        };
        group.set_title(&setup.title);
        group.set_description(Some(&setup.description));
        list.set_visible(!setup.steps.is_empty());
        let numbered = setup.steps.len() > 1;
        for (index, step) in setup.steps.into_iter().enumerate() {
            let title = if numbered {
                format!("{}. {}", index + 1, step.text)
            } else {
                step.text
            };
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&title))
                .subtitle_selectable(true)
                .build();
            if let Some(command) = step.command {
                row.set_subtitle(&format!("<tt>{}</tt>", glib::markup_escape_text(&command)));
                let copy = gtk::Button::builder()
                    .icon_name("edit-copy-symbolic")
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .build();
                crate::widgets::set_accessible_label(&copy, &gettext("Copy"));
                copy.connect_clicked(glib::clone!(
                    #[weak(rename_to = dialog)]
                    self,
                    move |button| {
                        button.clipboard().set_text(&command);
                        dialog.toast(&gettext("Copied"));
                    }
                ));
                row.add_suffix(&copy);
            }
            if let Some((label, action)) = step.button {
                let button = gtk::Button::builder()
                    .label(label)
                    .use_underline(true)
                    .action_name(action)
                    .valign(gtk::Align::Center)
                    .css_classes(["suggested-action"])
                    .build();
                row.add_suffix(&button);
            }
            list.append(&row);
        }
        group.set_visible(true);
    }

    fn toast(&self, message: &str) {
        self.add_toast(crate::widgets::plain_toast(message));
    }
}

impl Default for PreferencesDialog {
    fn default() -> Self {
        Self::new()
    }
}

fn folder_error_message(err: &FolderError) -> String {
    let path = |p: &Path| p.display().to_string();
    match err {
        FolderError::NotFound => gettext("The folder doesn't exist"),
        FolderError::NotADirectory => gettext("That's not a folder"),
        FolderError::NotUtf8 => gettext("Folder names must be valid UTF-8"),
        FolderError::Symlink { .. } => gettext("Symlinked folders can't be library folders"),
        FolderError::AlreadyAdded => gettext("This folder is already in the library"),
        // Translators: {} is a folder path.
        FolderError::InsideExisting(p) => {
            gettext("This folder is already part of “{}”").replace("{}", &path(p))
        }
        // Translators: {} is a folder path.
        FolderError::ContainsExisting(p) => {
            gettext("This folder contains the library folder “{}”").replace("{}", &path(p))
        }
        FolderError::Io(_) => gettext("The folder can't be read"),
    }
}

/// Each page's content as wide as the dialog allows (content-width in
/// the template): libadwaita keeps a preferences page to about 600 px, and
/// rows with a choice at their end cut their text short there.
fn widen_pages(widget: &gtk::Widget) {
    let mut child = widget.first_child();
    while let Some(current) = child {
        if let Some(clamp) = current.downcast_ref::<adw::Clamp>() {
            clamp.set_maximum_size(760);
            clamp.set_tightening_threshold(600);
        } else if let Some(clamp) = current.downcast_ref::<adw::ClampScrollable>() {
            clamp.set_maximum_size(760);
            clamp.set_tightening_threshold(600);
        }
        widen_pages(&current);
        child = current.next_sibling();
    }
}

/// A string setting with choices shown as a combo row (`values` in the
/// row's order).
fn bind_choice(
    settings: &gio::Settings,
    key: &str,
    row: &adw::ComboRow,
    values: &'static [&'static str],
) {
    settings
        .bind(key, row, "selected")
        .mapping(move |value, _| {
            let value = value.get::<String>()?;
            let index = values.iter().position(|v| *v == value)?;
            Some((index as u32).to_value())
        })
        .set_mapping(move |value, _| {
            let index = value.get::<u32>().ok()? as usize;
            values.get(index).map(|v| v.to_variant())
        })
        .build();
}

/// A setup group: what to do so Jewelcase can use a tool.
struct Setup {
    title: String,
    description: String,
    steps: Vec<Step>,
}

/// One step: what it does, the command to run (copyable), and a button
/// that does it (an action).
#[derive(Clone)]
struct Step {
    text: String,
    command: Option<String>,
    button: Option<(String, &'static str)>,
}

impl Step {
    fn command(text: String, command: &str) -> Self {
        Self {
            text,
            command: Some(command.to_owned()),
            button: None,
        }
    }
}

/// "Version 1.0.0 · /home/…/cdport", or less when unknown.
fn found(version: Option<jewelcase_tools::Version>, path: Option<&Path>) -> String {
    match (version, path) {
        // Translators: {version} and {path} of a found program.
        (Some(version), Some(path)) => gettext("Version {version} · {path}")
            .replace("{version}", &version.to_string())
            .replace("{path}", &path.display().to_string()),
        // Translators: {} is a version number.
        (Some(version), None) => gettext("Version {}").replace("{}", &version.to_string()),
        (None, Some(path)) => path.display().to_string(),
        (None, None) => gettext("Found"),
    }
}

/// Installing pipx and putting its programs on PATH (the first steps).
/// An image-based system (Fedora Silverblue, Bluefin) has no pipx package
/// to install: pipx installs itself into the home folder there.
fn pipx_steps(image_based: bool) -> Vec<Step> {
    use jewelcase_tools::{
        PIPX_INSTALL_COMMAND, PIPX_PATH_COMMAND, PIPX_ZIPAPP_COMMAND, PIPX_ZIPAPP_PATH_COMMAND,
    };
    if image_based {
        return vec![
            Step::command(
                gettext("Install pipx into your home folder (the system image has none)"),
                PIPX_ZIPAPP_COMMAND,
            ),
            Step::command(
                gettext(
                    "Let the terminal find the programs pipx installs (once, then open a new terminal)",
                ),
                PIPX_ZIPAPP_PATH_COMMAND,
            ),
        ];
    }
    vec![
        Step::command(
            gettext("Install pipx (on Fedora; other distributions have a pipx package too)"),
            PIPX_INSTALL_COMMAND,
        ),
        Step::command(
            gettext(
                "Let the terminal find the programs pipx installs (once, then open a new terminal)",
            ),
            PIPX_PATH_COMMAND,
        ),
    ]
}

/// A companion tool's status line.
fn companion_status<C>(tool: &crate::tools::Companion<C>, flatpak: bool) -> String {
    let path = tool.program.as_ref().map(|p| p.path.as_path());
    if tool.dbus {
        // Translators: {} is "Version 1.0.0 · <path>" or "Version 1.0.0".
        return gettext("{} · through D-Bus").replace("{}", &found(tool.version, path));
    }
    if let Some(error) = &tool.dbus_error {
        // Translators: {} is the error message.
        return gettext("Its D-Bus service doesn't start: {}").replace("{}", error);
    }
    if tool.program.is_some() {
        return found(tool.version, path);
    }
    if flatpak {
        gettext("Not found: not installed, or its D-Bus service isn't set up")
    } else {
        gettext("Not installed")
    }
}

/// The steps to install lyrembed or set up its D-Bus service.
fn lyrembed_setup(
    lyrembed: &crate::tools::Lyrembed,
    flatpak: bool,
    image_based: bool,
) -> Option<Setup> {
    use jewelcase_tools::lyrembed::{INSTALL_COMMAND, SERVICE_COMMAND};
    const ACTION: &str = "app.set-up-lyrembed";
    let has_program = lyrembed.program.is_some();
    if lyrembed.dbus {
        return None;
    }
    if lyrembed.dbus_error.is_some() {
        let mut steps = Vec::new();
        if !has_program {
            steps.push(Step::command(
                gettext("If lyrembed was removed, install it again"),
                INSTALL_COMMAND,
            ));
        }
        steps.push(set_up_step(
            has_program,
            gettext("Set up its D-Bus service again"),
            SERVICE_COMMAND,
            ACTION,
        ));
        return Some(Setup {
            title: gettext("Repair lyrembed’s D-Bus Service"),
            description: gettext(
                "The service is set up, but lyrembed didn't start. It may have been moved or removed.",
            ),
            steps,
        });
    }
    if lyrembed.can_set_up_service() {
        return Some(Setup {
            title: gettext("Set Up lyrembed’s D-Bus Service"),
            description: gettext(
                "Recommended: lyrembed then keeps running when you close Jewelcase, and the Flatpak version of Jewelcase can use it too.",
            ),
            steps: vec![set_up_step(
                has_program,
                gettext("Set up the D-Bus service"),
                SERVICE_COMMAND,
                ACTION,
            )],
        });
    }
    let description = if flatpak {
        gettext(
            "Run these commands in a terminal on your computer. The last one lets Jewelcase find lyrembed.",
        )
    } else {
        gettext(
            "Run these commands in a terminal. If Jewelcase doesn’t find lyrembed afterwards, press Look Again above.",
        )
    };
    Some(Setup {
        title: gettext("Install lyrembed"),
        description,
        steps: [
            pipx_steps(image_based),
            vec![
                Step::command(
                    gettext("Install lyrembed, with romanization"),
                    INSTALL_COMMAND,
                ),
                Step::command(
                    gettext("Let Jewelcase reach lyrembed through D-Bus"),
                    SERVICE_COMMAND,
                ),
            ],
        ]
        .concat(),
    })
}

fn cdport_setup(cdport: &crate::tools::Cdport, flatpak: bool, image_based: bool) -> Option<Setup> {
    use jewelcase_tools::cdport::{INSTALL_COMMAND, SERVICE_COMMAND};
    let service_step = || {
        Step::command(
            gettext("Let Jewelcase reach cdport through D-Bus"),
            SERVICE_COMMAND,
        )
    };
    if cdport.dbus {
        return None;
    }
    if cdport.dbus_error.is_some() {
        let mut steps = Vec::new();
        if cdport.program.is_none() {
            steps.push(Step::command(
                gettext("If cdport was removed, install it again"),
                INSTALL_COMMAND,
            ));
        }
        steps.push(set_up_step(
            cdport.program.is_some(),
            gettext("Set up its D-Bus service again"),
            SERVICE_COMMAND,
            "app.set-up-cdport",
        ));
        return Some(Setup {
            title: gettext("Repair cdport’s D-Bus Service"),
            description: gettext(
                "The service is set up, but cdport didn't start. It may have been moved or removed.",
            ),
            steps,
        });
    }
    if cdport.can_set_up_service() {
        return Some(Setup {
            title: gettext("Set Up cdport’s D-Bus Service"),
            description: gettext(
                "Recommended: imports then keep running when you close Jewelcase, and the Flatpak version of Jewelcase can use cdport too.",
            ),
            steps: vec![set_up_step(
                cdport.program.is_some(),
                gettext("Set up the D-Bus service"),
                SERVICE_COMMAND,
                "app.set-up-cdport",
            )],
        });
    }
    if image_based {
        use jewelcase_tools::cdport::{TOOLBOX_COMMAND, TOOLBOX_PACKAGES_COMMAND};
        return Some(Setup {
            title: gettext("Install cdport"),
            description: gettext(
                "Run these commands in a terminal. They install cdport in a toolbox, because your system can’t build cyanrip, which cdport copies CDs with.",
            ),
            steps: vec![
                Step::command(
                    gettext("Make a toolbox for cdport and enter it"),
                    TOOLBOX_COMMAND,
                ),
                Step::command(gettext("Install pipx in it"), TOOLBOX_PACKAGES_COMMAND),
                Step::command(gettext("Install cdport"), INSTALL_COMMAND),
                service_step(),
            ],
        });
    }
    let description = if flatpak {
        gettext(
            "Run these commands in a terminal on your computer. The last one lets Jewelcase find cdport. cdport later offers to install cyanrip, which it copies CDs with.",
        )
    } else {
        gettext(
            "Run these commands in a terminal. If Jewelcase doesn’t find cdport afterwards, press Look Again above. cdport later offers to install cyanrip, which it copies CDs with.",
        )
    };
    Some(Setup {
        title: gettext("Install cdport"),
        description,
        steps: [
            pipx_steps(image_based),
            vec![
                Step::command(gettext("Install cdport"), INSTALL_COMMAND),
                service_step(),
            ],
        ]
        .concat(),
    })
}

/// `<tool> --install-dbus-service`, with a button (`action`) where
/// Jewelcase can run it (the program is visible: not from a Flatpak).
fn set_up_step(has_program: bool, text: String, command: &str, action: &'static str) -> Step {
    Step {
        text,
        command: Some(command.to_owned()),
        button: has_program.then(|| (gettext("_Set Up"), action)),
    }
}
