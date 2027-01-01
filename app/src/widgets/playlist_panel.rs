//! A playlist in the side panel (CONCEPT.md §4.1, §9.5).

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::sync::OnceLock;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::glib::subclass::Signal;
use gtk::{gio, glib};
use jewelcase_core::db::{PlaylistItem, Track};

use super::playlist_picker::ask_name;
use super::song_selection::{Act, SongSelection};
use super::{CoverBackdrop, CoverImage, ListCard};
use crate::application::JewelcaseApplication;
use crate::config::APP_ID;
use crate::format;

/// The default sorts in Preferences ("playlist-sort",
/// "spotify-playlist-sort"), in the order of their menus: a sort, with
/// "-reversed" for the reversed one.
pub const DEFAULT_SORTS: [&str; 7] = [
    "custom",
    "title",
    "artist",
    "album",
    "added",
    "added-reversed",
    "duration",
];

/// How playlists whose sort wasn't chosen are listed: Spotify's or
/// Jewelcase's playlists (Preferences › Library › Playlists).
fn default_sort(spotify: bool) -> (String, bool) {
    let key = if spotify {
        "spotify-playlist-sort"
    } else {
        "playlist-sort"
    };
    let value = gio::Settings::new(APP_ID).string(key);
    match value.strip_suffix("-reversed") {
        Some(by) => (by.to_owned(), true),
        None => (value.to_string(), false),
    }
}
use crate::objects::{PlaylistObject, TrackObject};

mod imp {
    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(resource = "/io/github/sobakah/Jewelcase/ui/playlist_panel.ui")]
    pub struct PlaylistPanel {
        #[template_child]
        pub menu_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub toolbar: TemplateChild<adw::ToolbarView>,
        #[template_child]
        pub cover: TemplateChild<CoverImage>,
        #[template_child]
        pub backdrop: TemplateChild<CoverBackdrop>,
        #[template_child]
        pub name: TemplateChild<gtk::Label>,
        #[template_child]
        pub name_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub name_entry: TemplateChild<gtk::Entry>,
        /// The name may be edited here (own playlists, not linked).
        pub renamable: std::cell::Cell<bool>,
        #[template_child]
        pub search_row: TemplateChild<gtk::Box>,
        #[template_child]
        pub search: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub spotify_toggle: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub add_toggle: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub search_status: TemplateChild<gtk::Label>,
        /// The playlist's songs shown: those with all these words
        /// (lowercase); empty: all.
        pub filter: RefCell<Vec<String>>,
        /// Spotify is asked a moment after typing stops; a newer search
        /// makes an older answer stale.
        pub spotify_generation: std::cell::Cell<u64>,
        pub spotify_timer: RefCell<Option<glib::SourceId>>,
        #[template_child]
        pub add_results: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub meta: TemplateChild<gtk::Label>,
        #[template_child]
        pub availability: TemplateChild<gtk::Label>,
        #[template_child]
        pub source: TemplateChild<gtk::Label>,
        #[template_child]
        pub hidden: TemplateChild<adw::StatusPage>,
        #[template_child]
        pub empty: TemplateChild<adw::StatusPage>,
        /// The songs, below `header` (their first row).
        #[template_child]
        pub items: TemplateChild<gtk::ListView>,
        #[template_child]
        pub header: TemplateChild<gtk::Box>,
        #[template_child]
        pub scroller: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub list_card: TemplateChild<ListCard>,
        /// The songs shown (`Song`s), in order; `filtered` to the search.
        pub songs: OnceCell<gio::ListStore>,
        pub filtered: OnceCell<gtk::FilterListModel>,
        /// The list items showing rows now (restyled when others come and
        /// go, see `restyle_rows`).
        pub bound: RefCell<Vec<glib::WeakRef<gtk::ListItem>>>,
        /// The list item showing `header`.
        pub header_item: glib::WeakRef<gtk::ListItem>,
        #[template_child]
        pub arrange_banner: TemplateChild<adw::Banner>,
        /// A Spotify playlist's songs can be dragged (see `arrange`).
        pub arranging: std::cell::Cell<bool>,
        /// The rows are to be built again (they can be dragged now, or
        /// no longer).
        pub rebuild: std::cell::Cell<bool>,
        /// What Spotify's songs could play on when the rows were built:
        /// streaming, a device (`playing_on`).
        pub playing_on: std::cell::Cell<(bool, bool)>,
        pub playlist: RefCell<Option<PlaylistObject>>,
        pub entries: RefCell<Vec<PlaylistItem>>,
        /// The playlist the rows are of (`playlist` is already the next
        /// one when another opens).
        pub shown: std::cell::Cell<Option<i64>>,
        /// Covers of Spotify-only songs, by image URL, filled in as they
        /// download.
        pub spotify_covers: RefCell<HashMap<String, Vec<glib::WeakRef<CoverImage>>>>,
        /// How the playlist is listed: (by, reversed); see `Sort`.
        pub sort: RefCell<(String, bool)>,
        /// The sort was chosen for this playlist (else Preferences' default).
        pub sort_chosen: std::cell::Cell<bool>,
        /// The "sort.by" and "sort.reversed" actions, to show the sort.
        pub sort_actions: std::cell::OnceCell<(gio::SimpleAction, gio::SimpleAction)>,
        #[template_child]
        pub sort_button: TemplateChild<gtk::MenuButton>,
        /// "sort.library-only": only the songs that play from the library.
        pub library_only_action: std::cell::OnceCell<gio::SimpleAction>,
        /// Only those are shown now (chosen, and some others there).
        pub library_only: std::cell::Cell<bool>,
        /// Songs chosen with Ctrl or Shift (by entry ID).
        pub selection: SongSelection,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PlaylistPanel {
        const NAME: &'static str = "JewelcasePlaylistPanel";
        type Type = super::PlaylistPanel;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            CoverImage::ensure_type();
            ListCard::ensure_type();
            CoverBackdrop::ensure_type();
            klass.bind_template();
            klass.install_action("playlist.close", None, |panel, _, _| {
                panel.finish_arranging();
                panel.emit_by_name::<()>("close", &[]);
            });
            klass.install_action_async("playlist.rename-spotify", None, |panel, _, _| async move {
                panel.rename(&gettext("Rename on Spotify")).await;
            });
            klass.install_action("playlist.arrange", None, |panel, _, _| {
                panel.arrange();
            });
            klass.install_action("playlist.play", None, |panel, _, _| panel.play(None, false));
            klass.install_action("playlist.play-next", None, |panel, _, _| {
                let tracks = panel.queueable();
                if !tracks.is_empty() {
                    JewelcaseApplication::get().player().play_next(tracks);
                }
            });
            klass.install_action("playlist.add-to-queue", None, |panel, _, _| {
                let tracks = panel.queueable();
                if !tracks.is_empty() {
                    JewelcaseApplication::get().player().add_to_queue(tracks);
                }
            });
            klass.install_action("playlist.add-to-playlist", None, |panel, _, _| {
                let ids: Vec<i64> = entry_track_ids(&panel.imp().entries.borrow())
                    .into_iter()
                    .flatten()
                    .collect();
                if !ids.is_empty() {
                    // At the ⋮ button it was chosen from.
                    super::super::playlist_picker::show(&panel.imp().menu_button.get(), ids);
                }
            });
            klass.install_action("playlist.shuffle", None, |panel, _, _| {
                panel.play(None, true)
            });
            klass.install_action_async("playlist.rename", None, |panel, _, _| async move {
                panel.rename(&gettext("Rename Playlist")).await;
            });
            klass.install_action("playlist.change-cover", None, |panel, _, _| {
                panel.change_cover();
            });
            klass.install_action("playlist.reset-cover", None, |panel, _, _| {
                if let Some(id) = panel.playlist_id() {
                    JewelcaseApplication::get()
                        .library()
                        .reset_playlist_cover(id);
                }
            });
            klass.install_action_async("playlist.export", None, |panel, _, _| async move {
                panel.export().await;
            });
            klass.install_action_async("playlist.delete", None, |panel, _, _| async move {
                panel.delete().await;
            });
            klass.install_action_async("playlist.publish", None, |panel, _, _| async move {
                let Some(id) = panel.playlist_id() else {
                    return;
                };
                JewelcaseApplication::get()
                    .spotify()
                    .publish(id, &panel)
                    .await;
            });
            klass.install_action("playlist.refresh", None, |panel, _, _| {
                if let Some(id) = panel.playlist_id() {
                    JewelcaseApplication::get().spotify().refresh_playlist(id);
                }
            });
            klass.install_action("playlist.open-spotify", None, |panel, _, _| {
                match panel.spotify_id() {
                    Some(id) if id == jewelcase_core::db::LIKED_SONGS => {
                        crate::spotify::open_on_spotify("collection", "tracks");
                    }
                    Some(id) => crate::spotify::open_on_spotify("playlist", &id),
                    None => {}
                }
            });
            klass.install_action("playlist.duplicate", None, |panel, _, _| {
                panel.duplicate();
            });
            klass.install_action_async("playlist.unlink", None, |panel, _, _| async move {
                panel.unlink().await;
            });
            klass.install_action_async("playlist.remove-spotify", None, |panel, _, _| async move {
                panel.remove_from_spotify().await;
            });
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for PlaylistPanel {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| vec![Signal::builder("close").build()])
        }

        fn constructed(&self) {
            self.parent_constructed();
            self.backdrop.follow(&self.cover);
            let obj = self.obj();
            self.toolbar.add_top_bar(self.selection.bar());
            obj.add_controller(self.selection.escape_controller());
            self.selection.connect_act(glib::clone!(
                #[weak]
                obj,
                move |act, ids| obj.act_on_chosen(act, &ids)
            ));
            obj.setup_list();
            // Renaming by clicking the name.
            let click = gtk::GestureClick::new();
            click.connect_released(glib::clone!(
                #[weak]
                obj,
                move |_, _, _, _| obj.start_renaming()
            ));
            self.name.add_controller(click);
            self.name_entry.connect_activate(glib::clone!(
                #[weak]
                obj,
                move |_| obj.finish_renaming(true)
            ));
            let focus = gtk::EventControllerFocus::new();
            focus.connect_leave(glib::clone!(
                #[weak]
                obj,
                move |_| obj.finish_renaming(true)
            ));
            self.name_entry.add_controller(focus);
            let keys = gtk::EventControllerKey::new();
            keys.connect_key_pressed(glib::clone!(
                #[weak]
                obj,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, key, _, _| {
                    if key == gtk::gdk::Key::Escape {
                        obj.finish_renaming(false);
                        glib::Propagation::Stop
                    } else {
                        glib::Propagation::Proceed
                    }
                }
            ));
            self.name_entry.add_controller(keys);
            // Search: the playlist's songs, or (Add Songs) songs to add.
            self.search.connect_search_changed(glib::clone!(
                #[weak]
                obj,
                move |_| obj.search_changed()
            ));
            self.search.connect_stop_search(|entry| entry.set_text(""));
            self.add_toggle.connect_toggled(glib::clone!(
                #[weak]
                obj,
                move |_| obj.search_mode_changed()
            ));
            self.spotify_toggle.connect_toggled(glib::clone!(
                #[weak]
                obj,
                move |_| obj.search_changed()
            ));
            // Spotify can be searched only while connected.
            let spotify = JewelcaseApplication::get().spotify();
            let status = spotify.connect_status_notify(glib::clone!(
                #[weak]
                obj,
                move |_| obj.update_spotify_toggle()
            ));
            crate::widgets::disconnect_with(&*obj, &spotify, status);
            let removed = spotify.connect_local(
                "pictures-removed",
                false,
                glib::clone!(
                    #[weak]
                    obj,
                    #[upgrade_or]
                    None,
                    move |_| {
                        obj.fetch_spotify_covers();
                        None
                    }
                ),
            );
            crate::widgets::disconnect_with(&*obj, &spotify, removed);
            self.arrange_banner.connect_button_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| obj.finish_arranging()
            ));
            // Hidden (another view, the window closing): the new order goes.
            obj.connect_unmap(|obj| obj.finish_arranging());
            // Songs that only Spotify has are dimmed while they can't play.
            self.playing_on.set(playing_on());
            let streaming = spotify.connect_stream_status_notify(glib::clone!(
                #[weak]
                obj,
                move |_| obj.playing_on_changed()
            ));
            crate::widgets::disconnect_with(&*obj, &spotify, streaming);
            let player = JewelcaseApplication::get().player();
            let device = player.connect_remote_device_notify(glib::clone!(
                #[weak]
                obj,
                move |_| obj.playing_on_changed()
            ));
            crate::widgets::disconnect_with(&*obj, &player, device);
            // Locked while its changes are being sent.
            JewelcaseApplication::get()
                .spotify()
                .connect_sending_notify(glib::clone!(
                    #[weak]
                    obj,
                    move |_| obj.refresh()
                ));
            obj.setup_sort();
            // A new default lists the playlists without their own sort anew.
            let settings = gio::Settings::new(APP_ID);
            for key in ["playlist-sort", "spotify-playlist-sort"] {
                let id = settings.connect_changed(
                    Some(key),
                    glib::clone!(
                        #[weak]
                        obj,
                        move |_, _| {
                            if !obj.imp().sort_chosen.get() {
                                obj.refresh();
                            }
                        }
                    ),
                );
                crate::widgets::disconnect_with(&*obj, &settings, id);
            }
            JewelcaseApplication::get().library().connect_local(
                "playlists-changed",
                false,
                glib::clone!(
                    #[weak]
                    obj,
                    #[upgrade_or]
                    None,
                    move |_| {
                        obj.refresh();
                        None
                    }
                ),
            );
        }
    }

    impl WidgetImpl for PlaylistPanel {}
    impl BinImpl for PlaylistPanel {}
}

glib::wrapper! {
    pub struct PlaylistPanel(ObjectSubclass<imp::PlaylistPanel>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl PlaylistPanel {
    pub fn playlist_id(&self) -> Option<i64> {
        self.imp()
            .playlist
            .borrow()
            .as_ref()
            .map(PlaylistObject::id)
    }

    /// The songs' list: the top of the panel as its first row, then the
    /// songs that match the search, each a row built when it's on screen.
    fn setup_list(&self) {
        let imp = self.imp();
        let songs = gio::ListStore::new::<glib::BoxedAnyObject>();
        let panel = self.downgrade();
        let filter = gtk::CustomFilter::new(move |item| {
            let Some(panel) = panel.upgrade() else {
                return true;
            };
            let words = panel.imp().filter.borrow();
            words.is_empty()
                || item
                    .downcast_ref::<glib::BoxedAnyObject>()
                    .is_none_or(|song| text_matches(&song.borrow::<Song>().text, &words))
        });
        let filtered = gtk::FilterListModel::new(Some(songs.clone()), Some(filter));
        let top = gio::ListStore::new::<gtk::StringObject>();
        top.append(&gtk::StringObject::new("header"));
        let parts = gio::ListStore::new::<gio::ListModel>();
        parts.append(&top);
        parts.append(&filtered);
        let model = gtk::NoSelection::new(Some(gtk::FlattenListModel::new(Some(parts))));
        let _ = imp.songs.set(songs);
        let _ = imp.filtered.set(filtered);

        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(glib::clone!(
            #[weak(rename_to = panel)]
            self,
            move |_, item| {
                let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                    return;
                };
                // A row that moved (others came or went before it) may be
                // the first or last now.
                item.connect_position_notify(glib::clone!(
                    #[weak]
                    panel,
                    move |item| panel.restyle_row(item)
                ));
            }
        ));
        factory.connect_bind(glib::clone!(
            #[weak(rename_to = panel)]
            self,
            move |_, item| {
                if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                    panel.bind_item(item);
                }
            }
        ));
        factory.connect_unbind(glib::clone!(
            #[weak(rename_to = panel)]
            self,
            move |_, item| {
                if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                    panel.unbind_item(item);
                }
            }
        ));
        imp.items.set_factory(Some(&factory));
        imp.items.set_model(Some(&model));
        // After the list view has taken the change in.
        model.connect_items_changed(glib::clone!(
            #[weak(rename_to = panel)]
            self,
            move |_, _, _, _| {
                panel.restyle_rows();
                panel.update_chosen_order();
            }
        ));
        // Like a list box's rows: a click plays.
        imp.items.set_single_click_activate(true);
        imp.items.connect_activate(glib::clone!(
            #[weak(rename_to = panel)]
            self,
            move |_, position| {
                if let Some(index) = panel.entry_index_at(position) {
                    panel.activate_entry(index);
                }
            }
        ));
        imp.list_card.follow(&*imp.items, &imp.scroller);
        imp.list_card.set_header(&*imp.header);
        // The list gives its rows their minimum height, and a status page's
        // own scrolled window asks for little: the page was cut off after
        // the top of its icon. Not scrolling, it asks for all its content.
        for page in [&*imp.hidden, &*imp.empty] {
            if let Some(scroller) = page.first_child().and_downcast::<gtk::ScrolledWindow>() {
                scroller.set_vscrollbar_policy(gtk::PolicyType::Never);
            } else {
                tracing::warn!("A status page without its scrolled window: it may be cut off");
            }
        }
        super::reorder::attach_list_keys(
            &imp.items,
            glib::clone!(
                #[weak(rename_to = panel)]
                self,
                #[upgrade_or]
                None,
                move || panel.focused_entry()
            ),
            glib::clone!(
                #[weak(rename_to = panel)]
                self,
                move |from, to| panel.move_entry(from, to)
            ),
            glib::clone!(
                #[weak(rename_to = panel)]
                self,
                move |index| panel.focus_entry(index as usize)
            ),
        );
    }

    /// Fills a list item: the top of the panel, or a song's row.
    fn bind_item(&self, item: &gtk::ListItem) {
        let imp = self.imp();
        let Some(object) = item.item() else { return };
        match object.downcast::<glib::BoxedAnyObject>() {
            Ok(song) => {
                let Some(playlist) = imp.playlist.borrow().clone() else {
                    return;
                };
                let (row, activatable) = self.row(&playlist, &song.borrow::<Song>().entry, item);
                item.set_child(Some(&row));
                item.set_activatable(activatable);
                item.set_focusable(true);
            }
            Err(_) => {
                // Only one list item at a time can hold it.
                if let Some(old) = imp.header_item.upgrade()
                    && old != *item
                {
                    old.set_child(None::<&gtk::Widget>);
                }
                item.set_child(Some(&*imp.header));
                item.set_activatable(false);
                item.set_focusable(false);
                imp.header_item.set(Some(item));
            }
        }
        item.set_selectable(false);
        let mut bound = imp.bound.borrow_mut();
        bound.retain(|b| b.upgrade().is_some_and(|b| b != *item));
        bound.push(item.downgrade());
        drop(bound);
        self.restyle_row(item);
    }

    fn unbind_item(&self, item: &gtk::ListItem) {
        let imp = self.imp();
        if let Some(row) = item.child() {
            imp.list_card.set_row(&row, false, false);
        }
        // The song's row goes; the top stays for its next list item.
        item.set_child(None::<&gtk::Widget>);
        if imp.header_item.upgrade().as_ref() == Some(item) {
            imp.header_item.set(None);
        }
        imp.bound
            .borrow_mut()
            .retain(|b| b.upgrade().is_some_and(|b| b != *item));
    }

    /// Every row's look (after the list changed: the last one may be
    /// another now), and whether the card shows.
    fn restyle_rows(&self) {
        let imp = self.imp();
        let count = imp.items.model().map_or(0, |m| m.n_items());
        imp.list_card.set_shown(count > 1);
        // Not borrowed while GTK runs: letting go of a row it has dropped
        // unbinds that row's item, here.
        let bound: Vec<gtk::ListItem> = imp
            .bound
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
            .collect();
        for item in bound {
            self.restyle_row(&item);
        }
    }

    /// The rows of the first and last songs have the boxed list's rounded
    /// corners (and the last no line below), and the card reaches from
    /// one to the other.
    fn restyle_row(&self, item: &gtk::ListItem) {
        let imp = self.imp();
        // The row's content, not the list view's own row widget: that one
        // may not be in the list yet while an item is bound, and holding
        // it then would end it.
        let Some(row) = item.child() else { return };
        let count = imp.items.model().map_or(0, |m| m.n_items());
        let song = imp.header_item.upgrade().as_ref() != Some(item);
        let position = item.position();
        let is_first = song && position == 1;
        let is_last = song && position + 1 == count;
        for (class, on) in [("first", is_first), ("last", is_last)] {
            if on {
                row.add_css_class(class);
            } else {
                row.remove_css_class(class);
            }
        }
        imp.list_card.set_row(&row, is_first, is_last);
    }

    /// The entry (index in `entries`) of the list's row at `position`.
    fn entry_index_at(&self, position: u32) -> Option<usize> {
        let imp = self.imp();
        let song = imp
            .items
            .model()?
            .item(position)
            .and_downcast::<glib::BoxedAnyObject>()?;
        let id = song.borrow::<Song>().entry.id;
        imp.entries.borrow().iter().position(|e| e.id == id)
    }

    /// The songs shown, in order, for choosing several (Shift's range).
    fn update_chosen_order(&self) {
        let imp = self.imp();
        let Some(model) = imp.items.model() else {
            return;
        };
        let order = (1..model.n_items())
            .filter_map(|position| {
                model
                    .item(position)
                    .and_downcast::<glib::BoxedAnyObject>()
                    .map(|song| song.borrow::<Song>().entry.id)
            })
            .collect();
        imp.selection.set_order(order);
    }

    /// The bar's buttons, with the chosen songs (entry IDs, in order).
    fn act_on_chosen(&self, act: Act, ids: &[i64]) {
        let Some(playlist_id) = self.playlist_id() else {
            return;
        };
        let chosen: Vec<PlaylistItem> = {
            let entries = self.imp().entries.borrow();
            ids.iter()
                .filter_map(|id| entries.iter().find(|e| e.id == *id).cloned())
                .collect()
        };
        let app = JewelcaseApplication::get();
        match act {
            Act::PlayNext => {
                let tracks = Self::queueable_of(&chosen, None);
                if !tracks.is_empty() {
                    app.player().play_next(tracks);
                }
            }
            Act::AddToQueue => {
                let tracks = Self::queueable_of(&chosen, None);
                if !tracks.is_empty() {
                    app.player().add_to_queue(tracks);
                }
            }
            Act::AddToPlaylist => {
                let tracks: Vec<i64> = entry_track_ids(&chosen).into_iter().flatten().collect();
                if !tracks.is_empty() {
                    // At the ⋮ button: the bar goes once it's used.
                    super::playlist_picker::show(&self.imp().menu_button.get(), tracks);
                }
            }
            Act::Remove => app.library().remove_playlist_items(playlist_id, ids),
        }
    }

    /// The songs can be dragged into another order now.
    fn reorderable(&self) -> bool {
        let imp = self.imp();
        let Some(playlist) = imp.playlist.borrow().clone() else {
            return false;
        };
        let info = playlist.playlist();
        // Spotify playlists only after choosing "Change Order on Spotify".
        // Sorted, the order can't be changed by dragging.
        // Not while only the library's songs show: a row's place isn't the
        // song's place in the playlist then.
        info.editable
            && (info.spotify_id.is_none() || imp.arranging.get())
            && self.in_own_order()
            && !imp.library_only.get()
    }

    /// The focused song (Alt+Up/Down), if it can move: its index and the
    /// number of songs.
    fn focused_entry(&self) -> Option<(u32, u32)> {
        let imp = self.imp();
        if !self.reorderable() {
            return None;
        }
        let focused = imp.items.focus_child()?;
        let bound: Vec<gtk::ListItem> = imp
            .bound
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
            .collect();
        let item = bound
            .into_iter()
            .find(|item| item.child().is_some() && item.child() == focused.first_child())?;
        let index = self.entry_index_at(item.position())?;
        Some((index as u32, imp.entries.borrow().len() as u32))
    }

    fn move_entry(&self, from: u32, to: u32) {
        if let Some(id) = self.playlist_id() {
            JewelcaseApplication::get()
                .library()
                .move_playlist_item(id, from, to);
        }
    }

    /// Focuses the row of the entry at `index` (after it moved).
    fn focus_entry(&self, index: usize) {
        let imp = self.imp();
        let Some(id) = imp.entries.borrow().get(index).map(|e| e.id) else {
            return;
        };
        let Some(model) = imp.items.model() else {
            return;
        };
        let position = (1..model.n_items()).find(|&position| {
            model
                .item(position)
                .and_downcast::<glib::BoxedAnyObject>()
                .is_some_and(|song| song.borrow::<Song>().entry.id == id)
        });
        if let Some(position) = position {
            imp.items
                .scroll_to(position, gtk::ListScrollFlags::FOCUS, None);
        }
    }

    pub fn set_playlist(&self, playlist: &PlaylistObject) {
        let imp = self.imp();
        let changed = self.playlist_id() != Some(playlist.id());
        if changed {
            self.finish_arranging();
            imp.selection.clear();
            // Another playlist: its rows from scratch (in batches).
            imp.rebuild.set(true);
        }
        imp.playlist.replace(Some(playlist.clone()));
        if changed {
            // Another playlist: searched anew, in its songs; adding finds
            // Spotify's songs too for Spotify playlists. A new, empty one
            // goes straight to adding.
            let info = playlist.playlist();
            imp.search.set_text("");
            imp.spotify_toggle.set_active(info.spotify_id.is_some());
            imp.add_toggle
                .set_active(info.item_count == 0 && info.takes_songs());
        }
        self.refresh();
        // Spotify's version may be newer.
        if changed && playlist.playlist().spotify_id.is_some() {
            JewelcaseApplication::get()
                .spotify()
                .refresh_playlist(playlist.id());
        }
        if changed && imp.add_toggle.is_active() {
            // Once the list has its top row again (it may have been
            // scrolled away, and isn't built then).
            super::focus_when_shown(&*imp.search);
        }
    }

    /// Streaming or a Spotify device came or went: the rows of the songs
    /// that only Spotify has look different then.
    fn playing_on_changed(&self) {
        let imp = self.imp();
        let now = playing_on();
        if imp.playing_on.replace(now) == now {
            return;
        }
        let affected = imp
            .entries
            .borrow()
            .iter()
            .any(|e| e.track.is_none() && e.spotify_uri.is_some());
        if affected {
            imp.rebuild.set(true);
            self.refresh();
        }
    }

    /// Covers of the Spotify-only songs, in the background; the rows show
    /// them once they're here.
    fn fetch_spotify_covers(&self) {
        let urls: Vec<String> = self
            .imp()
            .entries
            .borrow()
            .iter()
            .filter(|e| e.track.is_none())
            .filter_map(|e| e.image_url.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let panel = self.downgrade();
        crate::spotify::fetch_covers_in_batches(urls, move |done| {
            let Some(panel) = panel.upgrade() else { return };
            let covers = panel.imp().spotify_covers.borrow();
            for url in done {
                let key = crate::spotify::image_cover_key(&url);
                for cover in covers.get(&url).into_iter().flatten() {
                    if let Some(cover) = cover.upgrade() {
                        cover.set_cover(Some(&key));
                    }
                }
            }
        });
    }

    fn spotify_id(&self) -> Option<String> {
        self.imp()
            .playlist
            .borrow()
            .as_ref()
            .and_then(|p| p.playlist().spotify_id.clone())
    }

    /// Types `text` into the search, adding songs (screenshot hook).
    pub fn search_for_songs(&self, text: &str) {
        self.imp().add_toggle.set_active(true);
        self.imp().search.set_text(text);
    }

    /// Adding finds Spotify's songs too (screenshot hook).
    pub fn search_spotify_too(&self) {
        self.imp().spotify_toggle.set_active(true);
    }

    /// Types `text` into the search of the playlist's songs (screenshot
    /// hook).
    pub fn filter_songs(&self, text: &str) {
        self.imp().add_toggle.set_active(false);
        self.imp().search.set_text(text);
    }

    /// "Add Songs" turned on or off: the same text searches the other way.
    fn search_mode_changed(&self) {
        let imp = self.imp();
        let adding = imp.add_toggle.is_active();
        imp.search.set_placeholder_text(Some(&if adding {
            gettext("Add Songs…")
        } else {
            gettext("Search in Playlist")
        }));
        self.update_spotify_toggle();
        self.search_changed();
        if adding {
            imp.search.grab_focus();
        }
    }

    fn update_spotify_toggle(&self) {
        let imp = self.imp();
        let connected = JewelcaseApplication::get().spotify().is_connected();
        let shown = imp.add_toggle.is_active() && connected;
        if imp.spotify_toggle.is_visible() != shown {
            imp.spotify_toggle.set_visible(shown);
            self.search_changed();
        }
    }

    fn search_changed(&self) {
        let imp = self.imp();
        let text = imp.search.text().to_string();
        // A Spotify search on its way is for something else now.
        imp.spotify_generation.set(imp.spotify_generation.get() + 1);
        if let Some(timer) = imp.spotify_timer.take() {
            timer.remove();
        }
        if imp.add_toggle.is_active() {
            self.set_filter("");
            self.search_songs(&text);
        } else {
            imp.add_results.remove_all();
            imp.add_results.set_visible(false);
            self.set_filter(&text);
        }
    }

    /// Shows only the songs matching `text` (all of its words).
    fn set_filter(&self, text: &str) {
        let imp = self.imp();
        let words: Vec<String> = text
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        if *imp.filter.borrow() != words {
            imp.filter.replace(words);
            if let Some(filter) = imp.filtered.get().and_then(gtk::FilterListModel::filter) {
                filter.changed(gtk::FilterChange::Different);
            }
        }
        self.update_search_status();
    }

    /// The playlist's entries and their rows: all of them made anew
    /// (`all`), or only those of the entries that changed (the others, and
    /// the scroll position, stay).
    fn show_songs(&self, entries: Vec<PlaylistItem>, all: bool) {
        let imp = self.imp();
        let songs = imp.songs.get().expect("set in setup_list");
        let (start, removed, added) = if all {
            (0, songs.n_items() as usize, entries.len())
        } else {
            crate::diff::changed_range(&imp.entries.borrow(), &entries, same_but_place)
        };
        // The rows' covers, read ahead in parallel (the list builds up to
        // 200 rows at once).
        crate::covers::preload(
            entries[start..start + added]
                .iter()
                .filter_map(song_cover_key),
        );
        let made: Vec<glib::Object> = entries[start..start + added]
            .iter()
            .map(|entry| {
                let song = Song {
                    entry: entry.clone(),
                    text: search_text(entry),
                };
                glib::BoxedAnyObject::new(song).upcast()
            })
            .collect();
        imp.entries.replace(entries);
        songs.splice(start as u32, removed as u32, &made);
        tracing::debug!("Playlist rows: {added} made, {removed} gone");
    }

    /// While searching the playlist: how many songs match.
    fn update_search_status(&self) {
        let imp = self.imp();
        if imp.add_toggle.is_active() {
            return;
        }
        if imp.filter.borrow().is_empty() {
            imp.search_status.set_visible(false);
            return;
        }
        let found = imp.filtered.get().map_or(0, |songs| songs.n_items());
        let total = imp.songs.get().map_or(0, |songs| songs.n_items());
        imp.search_status.set_label(&if found == 0 {
            gettext("No songs in this playlist match")
        } else {
            ngettext("{found} of {total} song", "{found} of {total} songs", total)
                .replace("{found}", &found.to_string())
                .replace("{total}", &total.to_string())
        });
        imp.search_status.set_visible(true);
    }

    fn is_renaming(&self) -> bool {
        self.imp().name_stack.visible_child_name().as_deref() == Some("entry")
    }

    /// The name turns into a text field.
    fn start_renaming(&self) {
        let imp = self.imp();
        if !imp.renamable.get() || self.is_renaming() {
            return;
        }
        imp.name_entry.set_text(&imp.name.text());
        imp.name_stack.set_visible_child_name("entry");
        imp.name_entry.grab_focus();
    }

    /// Back to the name; `save`: rename to what was typed.
    fn finish_renaming(&self, save: bool) {
        let imp = self.imp();
        if !self.is_renaming() {
            return;
        }
        imp.name_stack.set_visible_child_name("label");
        let Some(playlist) = imp.playlist.borrow().clone() else {
            return;
        };
        let name = imp.name_entry.text().trim().to_owned();
        if !save || name.is_empty() || name == playlist.playlist().name {
            return;
        }
        imp.name.set_text(&name);
        JewelcaseApplication::get()
            .library()
            .rename_playlist(playlist.id(), &name);
    }

    /// Songs to add: the library's matching `query`, then (with Spotify's
    /// button on) Spotify's that aren't in the library, each with a button
    /// to add it.
    fn search_songs(&self, query: &str) {
        let imp = self.imp();
        imp.add_results.remove_all();
        imp.search_status.set_visible(false);
        let query = query.trim();
        let Some(playlist_id) = self.playlist_id().filter(|_| !query.is_empty()) else {
            imp.add_results.set_visible(false);
            return;
        };
        let library = JewelcaseApplication::get().library();
        let ids = library.search(query, 8).tracks;
        let tracks = library.tracks(&ids);
        for id in &ids {
            let Some(track) = tracks.get(id).cloned().map(TrackObject::new) else {
                continue;
            };
            let cover = Self::result_cover();
            cover.set_cover(track.cover_key());
            let subtitle = [track.artist(), track.track().album_title.clone()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" — ");
            imp.add_results.append(&Self::result_row(
                playlist_id,
                track.id(),
                &track.title(),
                &subtitle,
                &cover,
                false,
            ));
        }
        imp.add_results
            .set_visible(imp.add_results.first_child().is_some());
        if imp.spotify_toggle.is_visible() && imp.spotify_toggle.is_active() {
            self.search_spotify(playlist_id, query.to_owned(), ids);
        } else if ids.is_empty() {
            imp.search_status
                .set_label(&gettext("No songs in your library match"));
            imp.search_status.set_visible(true);
        }
    }

    /// A song's cover in the list and the search results (40 px).
    fn song_cover() -> CoverImage {
        glib::Object::builder()
            .property("min-size", 40)
            .property("natural-size", 40)
            .build()
    }

    fn result_cover() -> CoverImage {
        let cover = Self::song_cover();
        cover.set_valign(gtk::Align::Center);
        cover
    }

    /// A song to add (`spotify`: only on Spotify, marked as such).
    fn result_row(
        playlist_id: i64,
        track_id: i64,
        title: &str,
        subtitle: &str,
        cover: &CoverImage,
        spotify: bool,
    ) -> adw::ActionRow {
        let row = adw::ActionRow::builder().use_markup(false).build();
        row.set_title(title);
        row.set_subtitle(subtitle);
        row.add_prefix(cover);
        if spotify {
            row.add_suffix(&super::spotify_logo(&gettext(
                "On Spotify, not in your library",
            )));
        }
        let add = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        crate::widgets::set_accessible_label(&add, &gettext("Add to Playlist"));
        add.connect_clicked(move |button| {
            JewelcaseApplication::get()
                .library()
                .add_to_playlist(playlist_id, &[track_id], false);
            // Added: show it, and don't add it twice by accident.
            button.set_icon_name("object-select-symbolic");
            button.set_sensitive(false);
        });
        row.add_suffix(&add);
        row.set_activatable_widget(Some(&add));
        row
    }

    /// Asks Spotify a moment after typing stops, then adds its songs that
    /// aren't among `listed` (the library's results) below them.
    fn search_spotify(&self, playlist_id: i64, query: String, listed: Vec<i64>) {
        const DELAY: std::time::Duration = std::time::Duration::from_millis(450);
        let imp = self.imp();
        let generation = imp.spotify_generation.get();
        imp.search_status.set_label(&gettext("Searching Spotify…"));
        imp.search_status.set_visible(true);
        let timer = glib::timeout_add_local_once(
            DELAY,
            glib::clone!(
                #[weak(rename_to = panel)]
                self,
                move || {
                    panel.imp().spotify_timer.replace(None);
                    glib::spawn_future_local(async move {
                        let answer = JewelcaseApplication::get()
                            .spotify()
                            .call(move |client| {
                                client.search_tracks(&query, jewelcase_spotify::MAX_SEARCH_RESULTS)
                            })
                            .await;
                        if panel.imp().spotify_generation.get() == generation {
                            panel.show_spotify_songs(playlist_id, answer, &listed);
                        }
                    });
                }
            ),
        );
        imp.spotify_timer.replace(Some(timer));
    }

    fn show_spotify_songs(
        &self,
        playlist_id: i64,
        answer: Result<Vec<jewelcase_spotify::Track>, jewelcase_spotify::Error>,
        listed: &[i64],
    ) {
        let imp = self.imp();
        let found = match answer {
            Ok(found) => found,
            Err(err) => {
                tracing::warn!("Spotify search failed: {err}");
                imp.search_status.set_label(&format!(
                    "{} {}",
                    gettext("Spotify can’t be searched right now."),
                    crate::spotify::search_error(&err)
                ));
                return;
            }
        };
        let library = JewelcaseApplication::get().library();
        let index = library.match_index();
        let mut shown: std::collections::HashSet<i64> = listed.iter().copied().collect();
        let mut covers = Vec::new();
        for track in found.iter().filter(|t| !t.is_local) {
            let subtitle = [Some(track.artist_line()), track.album.clone()]
                .into_iter()
                .flatten()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" — ");
            let cover = Self::result_cover();
            // In the library? Then it's the library's song (§9.5).
            let local = index
                .find(&jewelcase_core::matching::RemoteTrack {
                    title: track.name.clone(),
                    artists: track.artists.clone(),
                    album: track.album.clone(),
                    duration_ms: track.duration_ms,
                    isrc: track.isrc.clone(),
                })
                .filter(|(_, c)| *c == jewelcase_core::matching::Confidence::Sure)
                .map(|(id, _)| id);
            let (id, spotify) = match local {
                Some(id) => {
                    let song = library.tracks(&[id]).remove(&id).map(TrackObject::new);
                    cover.set_cover(song.as_ref().and_then(TrackObject::cover_key));
                    (id, false)
                }
                None => {
                    // A Spotify song (negative ID, §9.4).
                    let Some(id) = library.db().and_then(|mut db| {
                        db.stream_track_id(&crate::spotify::stream_info(track)).ok()
                    }) else {
                        continue;
                    };
                    // In the cache: shown now; else once downloaded.
                    if let Some(url) = &track.image_url {
                        cover.set_cover(Some(&crate::spotify::image_cover_key(url)));
                        if cover.key().is_none() {
                            covers.push((cover.clone(), url.clone()));
                        }
                    }
                    (id, true)
                }
            };
            if !shown.insert(id) {
                continue;
            }
            imp.add_results.append(&Self::result_row(
                playlist_id,
                id,
                &track.name,
                &subtitle,
                &cover,
                spotify,
            ));
        }
        let any = imp.add_results.first_child().is_some();
        imp.add_results.set_visible(any);
        imp.search_status
            .set_label(&gettext("No songs in your library or on Spotify match"));
        imp.search_status.set_visible(!any);
        // Covers arrive after the rows.
        let urls: Vec<String> = covers.iter().map(|(_, url)| url.clone()).collect();
        crate::spotify::fetch_covers(urls, move || {
            for (cover, url) in &covers {
                cover.set_cover(Some(&crate::spotify::image_cover_key(url)));
            }
        });
    }

    /// Shows the current state of the playlist, or closes when it's gone.
    fn refresh(&self) {
        let imp = self.imp();
        let Some(id) = self.playlist_id() else { return };
        let library = JewelcaseApplication::get().library();
        let Some(playlist) = library.playlist(id) else {
            imp.playlist.replace(None);
            self.emit_by_name::<()>("close", &[]);
            return;
        };
        let info = playlist.playlist();
        imp.cover.set_cover(playlist.cover_key().as_deref());
        if !self.is_renaming() {
            imp.name.set_text(&info.name);
        }
        imp.meta.set_label(&format!(
            "{} · {}",
            format::song_count(info.item_count),
            format::length(info.duration_ms)
        ));
        // "38 of 50 songs play from your library" (§9.5).
        let partial = info.local_count < info.item_count;
        imp.availability.set_visible(partial);
        imp.availability.set_label(
            &ngettext(
                "{local} of {total} song plays from your library",
                "{local} of {total} songs play from your library",
                info.item_count,
            )
            .replace("{local}", &info.local_count.to_string())
            .replace("{total}", &info.item_count.to_string()),
        );
        // Spotify doesn't say what a followed playlist holds.
        imp.meta.set_visible(info.readable);
        let sending = JewelcaseApplication::get().spotify().is_sending(id);
        imp.source.set_label(&source_line(info, sending));
        imp.source.set_visible(info.spotify_id.is_some());
        let editable = info.editable;
        let takes_songs = info.takes_songs();
        imp.selection.set_removable(takes_songs);
        let connected = JewelcaseApplication::get().spotify().is_connected();
        let linked = info.spotify_id.is_some();
        let mirror = info.source == "spotify";
        // Spotify playlists are renamed and reordered from the menu only,
        // so they aren't changed by accident.
        let renamable = editable && !linked;
        imp.renamable.set(renamable);
        imp.name.set_cursor_from_name(renamable.then_some("text"));
        if !renamable {
            self.finish_renaming(false);
        }
        imp.name
            .set_tooltip_text(renamable.then(|| gettext("Rename")).as_deref());
        // Searching: the songs (if Spotify shows them), and adding to
        // playlists that can change.
        imp.search_row.set_visible(info.readable || takes_songs);
        imp.add_toggle.set_visible(takes_songs);
        if !takes_songs && imp.add_toggle.is_active() {
            imp.add_toggle.set_active(false);
        }
        imp.add_results.set_sensitive(!sending);
        imp.arrange_banner.set_button_label(Some(&if sending {
            gettext("Sending…")
        } else {
            gettext("_Done")
        }));
        self.action_set_enabled("playlist.rename", renamable);
        self.action_set_enabled("playlist.rename-spotify", editable && linked);
        self.action_set_enabled(
            "playlist.arrange",
            editable && linked && info.readable && !imp.arranging.get(),
        );
        // Mirrors: a new cover goes to Spotify too (owned ones); Spotify
        // has no "back to automatic", so there's no reset for them.
        self.action_set_enabled("playlist.change-cover", !mirror || editable);
        self.action_set_enabled("playlist.reset-cover", !mirror);
        self.action_set_enabled("playlist.publish", connected && !linked);
        self.action_set_enabled("playlist.refresh", connected && linked);
        self.action_set_enabled("playlist.open-spotify", linked);
        self.action_set_enabled("playlist.duplicate", mirror && info.readable);
        self.action_set_enabled("playlist.unlink", linked && !mirror);
        // Liked Songs: unliking each song is Spotify's business.
        self.action_set_enabled(
            "playlist.remove-spotify",
            linked && connected && !info.is_liked_songs(),
        );
        self.action_set_enabled("playlist.delete", !mirror);
        let same_playlist = imp.shown.get() == Some(id);
        // What every row shows (remove buttons, "only in Jewelcase").
        let kind = |p: &jewelcase_core::db::Playlist| (p.editable, p.spotify_id.is_some());
        let kind_changed = imp
            .playlist
            .borrow()
            .as_ref()
            .is_some_and(|old| kind(old.playlist()) != kind(info));
        imp.playlist.replace(Some(playlist.clone()));

        let chosen = library
            .db()
            .and_then(|db| db.playlist_sort(id).ok())
            .flatten();
        imp.sort_chosen.set(chosen.is_some());
        self.action_set_enabled("sort.default", chosen.is_some());
        let sort = chosen.unwrap_or_else(|| default_sort(info.spotify_id.is_some()));
        self.show_sort(&sort);
        let mut entries = library.playlist_items(id);
        sort_entries(&mut entries, &sort.0, sort.1);
        // Only the songs that play from the library: offered while some
        // don't; all of them show while arranging (dragging needs them).
        let chosen_only = library
            .db()
            .and_then(|db| db.playlist_library_only(id).ok())
            .unwrap_or(false);
        let offered = partial && info.readable;
        let library_only = chosen_only && offered && !imp.arranging.get();
        let all_empty = entries.is_empty();
        if library_only {
            entries.retain(|e| e.track.is_some());
        }
        self.show_library_only(offered, chosen_only, library_only);
        let sort_changed = list_as(&imp.sort, &imp.library_only, sort, library_only);
        let hidden = !info.readable;
        imp.hidden.set_visible(hidden);
        imp.empty.set_visible(entries.is_empty() && !hidden);
        if all_empty {
            imp.empty.set_title(&gettext("Empty Playlist"));
            imp.empty.set_description(Some(&gettext(
                "Add songs with the + button above, or use “Add to Playlist…” on an album or song.",
            )));
        } else {
            imp.empty.set_title(&gettext("None in Your Library"));
            imp.empty.set_description(Some(&gettext(
                "None of this playlist’s songs play from your library. “Only Songs in My Library” in the sort menu shows them all again.",
            )));
        }
        // Unchanged (another playlist changed, a sync): keep the rows.
        let rebuild = imp.rebuild.take() || kind_changed;
        if !sort_changed && !rebuild && same_playlist && *imp.entries.borrow() == entries {
            return;
        }
        if same_playlist && !sort_changed && !rebuild {
            // The same playlist changed (a song added, removed or moved):
            // only those rows are made, the others stay (and so does the
            // scroll position).
            self.show_songs(entries, false);
        } else {
            // Another playlist, order or kind of row: all rows anew. The
            // same playlist stays where it was scrolled to.
            let adjustment = imp.scroller.vadjustment();
            let keep_at = Some(adjustment.value()).filter(|v| same_playlist && *v > 0.0);
            imp.spotify_covers.borrow_mut().clear();
            self.show_songs(entries, true);
            imp.shown.set(Some(id));
            match keep_at {
                Some(value) => {
                    glib::idle_add_local_once(move || {
                        adjustment
                            .set_value(value.min(adjustment.upper() - adjustment.page_size()));
                    });
                }
                None => adjustment.set_value(0.0),
            }
        }
        self.update_search_status();
        // Also for entries a sync brought in after the playlist opened.
        self.fetch_spotify_covers();
    }

    /// A song's row (the content of its list item); also whether a click
    /// plays it.
    fn row(
        &self,
        playlist: &PlaylistObject,
        entry: &PlaylistItem,
        item: &gtk::ListItem,
    ) -> (gtk::Widget, bool) {
        let info = playlist.playlist();
        let playlist_id = info.id;
        let linked = info.spotify_id.is_some();
        let track = entry.track.clone().map(TrackObject::new);
        let cover = Self::song_cover();
        // Spotify-only songs: Spotify's cover, once downloaded.
        if track.is_none()
            && let Some(url) = &entry.image_url
        {
            let mut covers = self.imp().spotify_covers.borrow_mut();
            let covers = covers.entry(url.clone()).or_default();
            // Rows are made again as they scroll by.
            covers.retain(|cover| cover.upgrade().is_some());
            covers.push(cover.downgrade());
        }
        cover.set_cover(song_cover_key(entry).as_deref());
        let title = track
            .as_ref()
            .map(TrackObject::title)
            .or_else(|| entry.title.clone())
            .unwrap_or_else(|| {
                if entry.is_gone() {
                    gettext("No Longer on Spotify")
                } else {
                    gettext("Unknown Song")
                }
            });
        let subtitle = [
            track
                .as_ref()
                .and_then(TrackObject::artist)
                .or(entry.artist.clone()),
            entry.album.clone(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" — ");
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        text.append(
            &gtk::Label::builder()
                .label(&title)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build(),
        );
        if !subtitle.is_empty() {
            text.append(
                &gtk::Label::builder()
                    .label(&subtitle)
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["dim-label", "caption"])
                    .build(),
            );
        }
        let line = gtk::Box::builder()
            .spacing(12)
            .margin_start(6)
            .margin_end(6)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        let reorderable = self.reorderable();
        if reorderable {
            line.append(
                &gtk::Image::builder()
                    .icon_name("list-drag-handle-symbolic")
                    .css_classes(["dim-label", "drag-handle"])
                    .build(),
            );
        }
        line.append(&cover);
        line.append(&text);
        // Where it plays from (§9.5): nothing for the library, the normal
        // case.
        let (icon, tooltip) = match entry.match_state.as_str() {
            _ if track.is_none() && is_local_file(entry) => (
                Some("action-unavailable-symbolic"),
                Some(gettext(
                    "A file added in Spotify’s app that isn’t in your library",
                )),
            ),
            "spotify_only" | "user_pinned_spotify" if entry.spotify_uri.is_some() => (
                Some("jewelcase-spotify-symbolic"),
                Some(if entry.match_state == "user_pinned_spotify" {
                    gettext("Plays from Spotify")
                } else {
                    gettext("Only on Spotify")
                }),
            ),
            _ if linked && entry.spotify_uri.is_none() && track.is_some() => (
                Some("computer-symbolic"),
                Some(gettext("Only in Jewelcase; not on Spotify")),
            ),
            _ => (None, None),
        };
        match icon {
            Some("jewelcase-spotify-symbolic") => {
                line.append(&super::spotify_logo(&tooltip.unwrap_or_default()));
            }
            Some(icon) => line.append(
                &gtk::Image::builder()
                    .icon_name(icon)
                    .tooltip_text(tooltip.unwrap_or_default())
                    .css_classes(["dim-label"])
                    .build(),
            ),
            None => {}
        }
        let duration = track
            .as_ref()
            .map(TrackObject::duration_ms)
            .or(entry.duration_ms);
        if let Some(duration) = duration {
            line.append(
                &gtk::Label::builder()
                    .label(format::duration(duration))
                    .css_classes(["dim-label", "numeric"])
                    .build(),
            );
        }
        // Like an album's songs: to the queue, and more in the menu.
        let entry_ref = entry.clone();
        if has_song(entry) {
            let queue = gtk::Button::builder()
                .icon_name("list-add-symbolic")
                .tooltip_text(gettext("Add to Queue"))
                .valign(gtk::Align::Center)
                .css_classes(["flat", "circular", "row-action"])
                .build();
            queue.connect_clicked(move |_| {
                if let Some(track) = queueable_entry(&entry_ref) {
                    JewelcaseApplication::get()
                        .player()
                        .add_to_queue(vec![track]);
                }
            });
            line.append(&queue);
        }
        // Spotify removes a song by its address, and this one has none.
        if !entry.is_gone() {
            line.append(&entry_menu(entry, track.as_ref()));
        }
        let item_id = entry.id;
        if info.takes_songs() && !entry.is_gone() {
            let remove = gtk::Button::builder()
                .icon_name("list-remove-symbolic")
                .valign(gtk::Align::Center)
                .css_classes(["flat", "circular"])
                .build();
            super::set_accessible_label(&remove, &gettext("Remove from Playlist"));
            remove.connect_clicked(move |_| {
                JewelcaseApplication::get()
                    .library()
                    .remove_playlist_item(playlist_id, item_id);
            });
            line.append(&remove);
        }

        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["track-row", "reorder-item"])
            .build();
        row.append(&line);
        self.imp().selection.attach(&row, item_id);
        if let Some(question) = suggestion(info, entry) {
            row.append(&question);
        }
        let mut activatable = true;
        let remote = JewelcaseApplication::get().player().is_remote() && linked;
        let streamable = streamable(entry);
        let plays_there = (remote || streamable) && entry.spotify_uri.is_some() && !entry.is_gone();
        if track.is_none() && !plays_there {
            // Not in the library: shown, but can't play here. Spotify songs
            // say how to play them when clicked.
            line.add_css_class("unavailable");
            if never_streams(entry) {
                activatable = false;
                row.set_tooltip_text(Some(&if entry.is_gone() {
                    gettext("Spotify has removed this song and doesn’t say which it was")
                } else {
                    gettext("This song isn't in your library")
                }));
            }
        }

        // Drag and drop to reorder, animated.
        if reorderable {
            // By the entry's ID: the list may show another one in `item` by
            // the time the row is dropped.
            let panel = self.downgrade();
            let index = move || {
                let panel = panel.upgrade()?;
                let entries = panel.imp().entries.borrow();
                let index = entries.iter().position(|e| e.id == item_id)?;
                Some(index as u32)
            };
            let place = item.downgrade();
            let panel = self.downgrade();
            let is_last = move || {
                place
                    .upgrade()
                    .zip(panel.upgrade())
                    .is_some_and(|(item, panel)| {
                        let count = panel.imp().items.model().map_or(0, |m| m.n_items());
                        item.position() + 1 == count
                    })
            };
            super::reorder::attach_item(row.upcast_ref(), index, is_last, move |from, to| {
                JewelcaseApplication::get()
                    .library()
                    .move_playlist_item(playlist_id, from, to);
            });
        }
        (row.upcast(), activatable)
    }

    /// A row was clicked: plays from it, or says how a Spotify-only song
    /// can play.
    fn activate_entry(&self, index: usize) {
        let only_on_spotify = self
            .imp()
            .entries
            .borrow()
            .get(index)
            .is_some_and(|e| e.track.is_none() && e.spotify_uri.is_some());
        let app = JewelcaseApplication::get();
        if only_on_spotify && !app.player().spotify_plays() {
            app.library()
                .emit_by_name::<()>("message", &[&crate::spotify::only_on_spotify_hint()]);
            return;
        }
        self.play(Some(index), false);
    }

    /// Plays the entries that are in the library, from `start` (a row).
    /// With a Spotify device in control, the Spotify playlist plays there.
    fn play(&self, start: Option<usize>, shuffle: bool) {
        let imp = self.imp();
        let app = JewelcaseApplication::get();
        // A followed playlist: its songs aren't known here, but Soloist can
        // play it whole (§9.4).
        let hidden = imp
            .playlist
            .borrow()
            .as_ref()
            .is_some_and(|p| !p.playlist().readable);
        if hidden && !app.player().is_remote() {
            let started = self.spotify_id().is_some_and(|id| {
                app.spotify()
                    .soloist_play_context(&format!("spotify:playlist:{id}"))
            });
            if !started {
                app.library().emit_by_name::<()>(
                    "message",
                    &[&gettext(
                        "Spotify doesn’t show this playlist’s songs; it can play in Soloist (Preferences → Spotify → Streaming)",
                    )],
                );
            }
            return;
        }
        if app.player().is_remote()
            && let Some(spotify_id) = self.spotify_id()
        {
            let entries = imp.entries.borrow();
            // Sorted or filtered: these songs in this order, not Spotify's
            // playlist.
            let own_list = !self.in_own_order() || imp.library_only.get();
            let offset = start.map_or(0, |row| remote_offset(&entries, row, own_list));
            let order = own_list.then(|| {
                entries
                    .iter()
                    .filter(|e| !e.is_gone())
                    .filter_map(|e| e.spotify_uri.clone())
                    .collect::<Vec<_>>()
            });
            let spotify = app.spotify();
            glib::spawn_future_local(async move {
                if shuffle {
                    let _ = spotify.call(|c| c.set_shuffle(true)).await;
                }
                spotify
                    .play_playlist_remote(&spotify_id, offset, order)
                    .await;
            });
            return;
        }
        let entries = imp.entries.borrow();
        // Spotify-only songs stream when streaming is on (§9.4).
        let mut streamed = std::collections::HashMap::new();
        if app.spotify().can_stream()
            && let Some(mut db) = app.library().db()
        {
            let items: Vec<i64> = entries
                .iter()
                .filter(|e| e.track.is_none() && streamable(e))
                .map(|e| e.id)
                .collect();
            streamed = db.stream_tracks_for_items(&items).unwrap_or_default();
        }
        let stand_ins = app
            .library()
            .tracks(&streamed.values().copied().collect::<Vec<_>>());
        let skipped = Skipped::of(
            entries
                .iter()
                .filter(|e| e.track.is_none() && !streamed.contains_key(&e.id)),
            app.spotify().can_stream(),
        );
        let playable: Vec<(usize, TrackObject)> = entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let track = e.track.clone().or_else(|| {
                    let id = streamed.get(&e.id)?;
                    stand_ins.get(id).cloned()
                })?;
                Some((i, TrackObject::new(track)))
            })
            .collect();
        let start = match start_among(playable.iter().map(|(row, _)| *row), start) {
            Ok(start) => start,
            // Not another song instead of the one clicked.
            Err(row) => {
                let clicked = Skipped::of(entries.get(row).into_iter(), app.spotify().can_stream());
                tell_skipped(None, &clicked);
                return;
            }
        };
        tell_skipped(self.playlist_id(), &skipped);
        let name = imp
            .playlist
            .borrow()
            .as_ref()
            .map(|p| p.playlist().name.clone());
        let tracks = playable.into_iter().map(|(_, t)| t).collect();
        JewelcaseApplication::get()
            .player()
            .play_tracks(tracks, start, shuffle, name);
    }

    /// The sort menu's actions ("sort.by", "sort.reversed").
    fn setup_sort(&self) {
        let group = gio::SimpleActionGroup::new();
        let by = gio::SimpleAction::new_stateful(
            "by",
            Some(glib::VariantTy::STRING),
            &"custom".to_variant(),
        );
        by.connect_activate(glib::clone!(
            #[weak(rename_to = panel)]
            self,
            move |_, param| {
                if let Some(by) = param.and_then(|p| p.get::<String>()) {
                    let reversed = panel.imp().sort.borrow().1;
                    panel.set_sort(&by, reversed);
                }
            }
        ));
        let reversed = gio::SimpleAction::new_stateful("reversed", None, &false.to_variant());
        reversed.connect_activate(glib::clone!(
            #[weak(rename_to = panel)]
            self,
            move |_, _| {
                let (by, reversed) = panel.imp().sort.borrow().clone();
                panel.set_sort(&by, !reversed);
            }
        ));
        // Back to the default from Preferences.
        let default = gio::SimpleAction::new("default", None);
        default.connect_activate(glib::clone!(
            #[weak(rename_to = panel)]
            self,
            move |_, _| panel.store_sort(None)
        ));
        // Only the songs that play from the library (remembered per
        // playlist, like the sort).
        let library_only =
            gio::SimpleAction::new_stateful("library-only", None, &false.to_variant());
        library_only.connect_activate(glib::clone!(
            #[weak(rename_to = panel)]
            self,
            move |action, _| {
                let only = !action
                    .state()
                    .and_then(|s| s.get::<bool>())
                    .unwrap_or(false);
                let Some(id) = panel.playlist_id() else {
                    return;
                };
                let library = JewelcaseApplication::get().library();
                if let Some(mut db) = library.db()
                    && let Err(err) = db.set_playlist_library_only(id, only)
                {
                    tracing::warn!("Cannot keep the playlist's filter: {err}");
                }
                panel.refresh();
            }
        ));
        group.add_action(&by);
        group.add_action(&reversed);
        group.add_action(&default);
        group.add_action(&library_only);
        self.insert_action_group("sort", Some(&group));
        let _ = self.imp().sort_actions.set((by, reversed));
        let _ = self.imp().library_only_action.set(library_only);
    }

    /// Lists the playlist sorted (remembered per playlist).
    fn set_sort(&self, by: &str, reversed: bool) {
        self.store_sort(Some((by, reversed)));
    }

    /// Keeps the playlist's sort (`None`: the default from Preferences).
    fn store_sort(&self, sort: Option<(&str, bool)>) {
        let Some(id) = self.playlist_id() else { return };
        let library = JewelcaseApplication::get().library();
        if let Some(mut db) = library.db()
            && let Err(err) = db.set_playlist_sort(id, sort)
        {
            tracing::warn!("Cannot keep the playlist's sort: {err}");
        }
        self.refresh();
    }

    fn show_sort(&self, (by, reversed): &(String, bool)) {
        if let Some((by_action, reversed_action)) = self.imp().sort_actions.get() {
            by_action.set_state(&by.to_variant());
            reversed_action.set_state(&reversed.to_variant());
        }
    }

    /// The "Only Songs in My Library" item (`offered`: some songs don't
    /// play from the library), and the sort button saying when it hides
    /// songs, like the album grid's.
    fn show_library_only(&self, offered: bool, chosen: bool, active: bool) {
        let imp = self.imp();
        if let Some(action) = imp.library_only_action.get() {
            action.set_enabled(offered);
            action.set_state(&chosen.to_variant());
        }
        let button = &imp.sort_button;
        button.set_tooltip_text(Some(&if active {
            gettext("Sort and Filter (Filtered)")
        } else if offered {
            gettext("Sort and Filter")
        } else {
            gettext("Sort")
        }));
        if active {
            button.add_css_class("accent");
        } else {
            button.remove_css_class("accent");
        }
    }

    /// In the playlist's own order (not sorted, not reversed): songs can
    /// be dragged.
    fn in_own_order(&self) -> bool {
        let sort = self.imp().sort.borrow();
        sort.0 == "custom" && !sort.1
    }

    /// The entries that can go to the queue, in order: library songs, and
    /// Spotify songs when they can play (streaming, or a Spotify device).
    fn queueable(&self) -> Vec<TrackObject> {
        let entries = self.imp().entries.borrow().clone();
        Self::queueable_of(&entries, self.playlist_id())
    }

    /// These entries' songs for the queue; Spotify songs that can't play
    /// here are left out, with a message (once a session for `playlist`'s
    /// whole list; every time for songs chosen, `None`).
    fn queueable_of(entries: &[PlaylistItem], playlist: Option<i64>) -> Vec<TrackObject> {
        let app = JewelcaseApplication::get();
        let spotify_plays = app.player().queues_spotify();
        let wanted: Vec<PlaylistItem> = entries
            .iter()
            .filter(|e| e.track.is_some() || spotify_plays)
            .cloned()
            .collect();
        let tracks = entry_objects(&wanted);
        // Streamed or on a device, Spotify's songs play; its local files
        // without a copy here never do.
        let skipped = Skipped::of(
            entries
                .iter()
                .filter(|e| e.track.is_none() && (!spotify_plays || is_local_file(e))),
            spotify_plays,
        );
        tell_skipped(playlist, &skipped);
        tracks
    }

    /// "Change Order on Spotify": the songs can be dragged until Done;
    /// the new order goes to Spotify then, in one go.
    fn arrange(&self) {
        let imp = self.imp();
        let Some(id) = self.playlist_id() else { return };
        if imp.arranging.replace(true) {
            return;
        }
        JewelcaseApplication::get().spotify().hold_changes(id, true);
        imp.arrange_banner.set_revealed(true);
        // Every song shows while arranging.
        imp.add_toggle.set_active(false);
        imp.search.set_text("");
        imp.rebuild.set(true);
        // Dragging works in the playlist's own order.
        if !self.in_own_order() {
            self.set_sort("custom", false);
        } else {
            self.refresh();
        }
    }

    fn finish_arranging(&self) {
        let imp = self.imp();
        if !imp.arranging.replace(false) {
            return;
        }
        imp.arrange_banner.set_revealed(false);
        if let Some(id) = self.playlist_id() {
            JewelcaseApplication::get()
                .spotify()
                .hold_changes(id, false);
        }
        imp.rebuild.set(true);
        self.refresh();
    }

    /// Asks for a new name (a Spotify playlist's changes only here, not by
    /// clicking the name).
    async fn rename(&self, heading: &str) {
        let Some(playlist) = self.imp().playlist.borrow().clone() else {
            return;
        };
        if let Some(name) = ask_name(
            self,
            heading,
            &playlist.playlist().name,
            &gettext("_Rename"),
        )
        .await
        {
            JewelcaseApplication::get()
                .library()
                .rename_playlist(playlist.id(), &name);
        }
    }

    /// *Change Cover…*: the albums' covers, or an image file.
    fn change_cover(&self) {
        let Some(id) = self.playlist_id() else { return };
        let covers =
            super::playlist_cover_dialog::album_covers(&self.imp().entries.borrow(), |key| {
                crate::config::cover_cache().has(key)
            });
        let panel = self.downgrade();
        super::playlist_cover_dialog::show(&self.imp().menu_button.get(), id, covers, move || {
            if let Some(panel) = panel.upgrade() {
                glib::spawn_future_local(async move { panel.choose_cover_file(id).await });
            }
        });
    }

    async fn choose_cover_file(&self, id: i64) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&gettext("Images")));
        filter.add_mime_type("image/*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Choose Playlist Cover"))
            .modal(true)
            .filters(&filters)
            .build();
        let window = self.root().and_downcast::<gtk::Window>();
        let Ok(file) = dialog.open_future(window.as_ref()).await else {
            return;
        };
        let library = JewelcaseApplication::get().library();
        let result = match file.load_bytes_future().await {
            Ok((bytes, _)) => library.set_playlist_cover(id, bytes.to_vec()).await,
            Err(err) => Err(err.to_string()),
        };
        if let Err(err) = result {
            tracing::warn!("Cannot use the cover: {err}");
            library.emit_by_name::<()>("message", &[&gettext("This image can't be used")]);
        }
    }

    async fn export(&self) {
        let Some(playlist) = self.imp().playlist.borrow().clone() else {
            return;
        };
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        for (name, pattern) in [("M3U8", "*.m3u8"), ("XSPF", "*.xspf")] {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some(name));
            filter.add_pattern(pattern);
            filters.append(&filter);
        }
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Export Playlist"))
            .modal(true)
            .filters(&filters)
            .initial_name(format!(
                "{}.m3u8",
                playlist.playlist().name.replace('/', "-")
            ))
            .build();
        let window = self.root().and_downcast::<gtk::Window>();
        let Ok(file) = dialog.save_future(window.as_ref()).await else {
            return;
        };
        let Some(path) = file.path() else { return };
        let library = JewelcaseApplication::get().library();
        let message = match library.export_playlist(playlist.id(), path).await {
            Ok(()) => gettext("Playlist exported"),
            Err(err) => {
                tracing::warn!("Export failed: {err}");
                gettext("The playlist couldn't be exported")
            }
        };
        library.emit_by_name::<()>("message", &[&message]);
    }

    async fn delete(&self) {
        let Some(playlist) = self.imp().playlist.borrow().clone() else {
            return;
        };
        let dialog = adw::AlertDialog::builder()
            // Translators: {} is a playlist name.
            .heading(gettext("Delete “{}”?").replace("{}", &playlist.playlist().name))
            .body(if playlist.playlist().spotify_id.is_some() {
                gettext("The songs stay in your library, and the playlist stays on Spotify.")
            } else {
                gettext("The songs stay in your library.")
            })
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("delete", &gettext("_Delete")),
        ]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        if dialog.choose_future(Some(self)).await == "delete" {
            JewelcaseApplication::get()
                .library()
                .delete_playlist(playlist.id());
        }
    }
}

impl PlaylistPanel {
    /// "Duplicate as Local Playlist": a Spotify playlist's songs as a new
    /// local playlist (library songs only).
    fn duplicate(&self) {
        let imp = self.imp();
        let Some(playlist) = imp.playlist.borrow().clone() else {
            return;
        };
        let tracks: Vec<i64> = imp
            .entries
            .borrow()
            .iter()
            .filter_map(|e| e.track.as_ref().map(|t| t.record.id))
            .collect();
        let library = JewelcaseApplication::get().library();
        // Translators: {} is a playlist name.
        let name = gettext("{} (Copy)").replace("{}", &playlist.playlist().name);
        if let Some(id) = library.create_playlist(&name, &tracks) {
            if let Some(copy) = library.playlist(id) {
                self.set_playlist(&copy);
            }
            // Translators: {} is a playlist name.
            library.emit_by_name::<()>("message", &[&gettext("Created “{}”").replace("{}", &name)]);
        }
    }

    /// Deletes the playlist on Spotify (one's own) or unfollows it
    /// (someone else's), after asking; it can stay here as a local one.
    async fn remove_from_spotify(&self) {
        let Some(playlist) = self.imp().playlist.borrow().clone() else {
            return;
        };
        let info = playlist.playlist();
        let app = JewelcaseApplication::get();
        let published = info.source == "local";
        let own = published
            || (info.editable
                && info.spotify_owner.is_some()
                && info.spotify_owner == app.spotify().account_name());
        let (heading, body, button) = if own {
            (
                // Translators: {} is a playlist name.
                gettext("Delete “{}” on Spotify?").replace("{}", &info.name),
                gettext(
                    "Spotify keeps deleted playlists for 90 days; you can restore it at spotify.com/account/recover-playlists. People who follow it keep it.",
                ),
                gettext("_Delete on Spotify"),
            )
        } else {
            (
                // Translators: {} is a playlist name.
                gettext("Unfollow “{}”?").replace("{}", &info.name),
                gettext("It leaves your Spotify library; you can follow it again in Spotify."),
                gettext("_Unfollow"),
            )
        };
        let dialog = adw::AlertDialog::builder()
            .heading(heading)
            .body(if published {
                format!(
                    "{body} {}",
                    gettext("It stays in Jewelcase as a local playlist.")
                )
            } else {
                body
            })
            .close_response("cancel")
            .default_response("cancel")
            .build();
        // A mirror can stay as a local playlist (when its songs are known).
        let keep = (!published && info.readable).then(|| {
            gtk::CheckButton::builder()
                .label(gettext("_Keep It in Jewelcase as a Local Playlist"))
                .use_underline(true)
                .active(own)
                .build()
        });
        if let Some(keep) = &keep {
            dialog.set_extra_child(Some(keep));
        }
        dialog.add_responses(&[("cancel", &gettext("_Cancel")), ("remove", &button)]);
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        if dialog.choose_future(Some(self)).await != "remove" {
            return;
        }
        let id = playlist.id();
        if app.spotify().is_sending(id) {
            app.library().emit_by_name::<()>(
                "message",
                &[&gettext(
                    "Changes are being sent to Spotify; try again in a moment",
                )],
            );
            return;
        }
        let keep = published || keep.is_some_and(|k| k.is_active());
        app.spotify().remove_from_spotify(id, keep);
    }

    async fn unlink(&self) {
        let Some(id) = self.playlist_id() else { return };
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Stop Syncing with Spotify?"))
            .body(gettext(
                "The playlist stays here and on Spotify, but changes are no longer copied between them.",
            ))
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("unlink", &gettext("_Stop Syncing")),
        ]);
        if dialog.choose_future(Some(self)).await == "unlink" {
            let library = JewelcaseApplication::get().library();
            if let Some(mut db) = library.db() {
                let _ = db.unlink_playlist(id);
            }
            library.reload_playlists();
        }
    }
}

/// Keeps how the playlist is listed now; whether the sort or the filter is
/// another. Both are always taken over (they can change together, and the
/// rows can be dragged only in the playlist's own order, all shown).
fn list_as(
    shown_sort: &RefCell<(String, bool)>,
    shown_library_only: &std::cell::Cell<bool>,
    sort: (String, bool),
    library_only: bool,
) -> bool {
    let filter_changed = shown_library_only.replace(library_only) != library_only;
    let sort_changed = *shown_sort.borrow() != sort;
    shown_sort.replace(sort);
    sort_changed || filter_changed
}

/// Sorts entries for the view: by "title", "artist", "album", "added"
/// or "duration" ("custom": the playlist's order), ties in the playlist's
/// order; `reversed` turns the result around.
fn sort_entries(entries: &mut [PlaylistItem], by: &str, reversed: bool) {
    let text = |value: Option<String>| value.unwrap_or_default().to_lowercase();
    let title = |e: &PlaylistItem| {
        text(
            e.track
                .as_ref()
                .and_then(|t| t.record.tags.title.clone())
                .or(e.title.clone()),
        )
    };
    let artist = |e: &PlaylistItem| {
        text(
            e.track
                .as_ref()
                .and_then(|t| t.record.tags.artist.clone().or(t.album_artist.clone()))
                .or(e.artist.clone()),
        )
    };
    let album = |e: &PlaylistItem| {
        text(
            e.track
                .as_ref()
                .and_then(|t| t.album_title.clone())
                .or(e.album.clone()),
        )
    };
    // Songs of one album in album order.
    let place = |e: &PlaylistItem| {
        e.track.as_ref().map_or((0, 0), |t| {
            (
                t.album_disc.or(t.record.tags.disc).unwrap_or(1),
                t.record.tags.number.unwrap_or(0),
            )
        })
    };
    let duration = |e: &PlaylistItem| {
        e.track
            .as_ref()
            .map(|t| t.record.tags.duration_ms)
            .or(e.duration_ms)
            .unwrap_or(0)
    };
    match by {
        "title" => entries.sort_by_cached_key(|e| (title(e), e.position)),
        "artist" => {
            entries.sort_by_cached_key(|e| (artist(e), album(e), place(e), e.position));
        }
        "album" => entries.sort_by_cached_key(|e| (album(e), place(e), e.position)),
        // Unknown dates (entries from before Jewelcase kept them) first.
        "added" => entries.sort_by_key(|e| (e.added.unwrap_or(0), e.position)),
        "duration" => entries.sort_by_key(|e| (duration(e), e.position)),
        _ => entries.sort_by_key(|e| e.position),
    }
    if reversed {
        entries.reverse();
    }
}

/// A song's row in the list: its entry, and what the search looks in.
struct Song {
    entry: PlaylistItem,
    text: String,
}

/// What the search looks in: the entry's title, artists and album,
/// lowercase.
fn search_text(entry: &PlaylistItem) -> String {
    let mut text = String::new();
    let mut add = |part: Option<&str>| {
        if let Some(part) = part {
            text.push_str(&part.to_lowercase());
            text.push('\n');
        }
    };
    if let Some(track) = &entry.track {
        let tags = &track.record.tags;
        add(tags.title.as_deref());
        add(tags.artist.as_deref());
        add(track.album_artist.as_deref());
        add(track.album_title.as_deref());
        if tags.title.is_none() {
            add(track.record.path.file_stem().and_then(|s| s.to_str()));
        }
    }
    add(entry.title.as_deref());
    add(entry.artist.as_deref());
    add(entry.album.as_deref());
    text
}

/// A `search_text` contains all `words` (lowercase).
fn text_matches(text: &str, words: &[String]) -> bool {
    words.iter().all(|word| text.contains(word.as_str()))
}

/// The track ID an entry adds to a playlist: the library song, or the
/// Spotify song (as one to stream, a negative ID).
fn entry_track_id(entry: &PlaylistItem) -> Option<i64> {
    entry_track_ids(std::slice::from_ref(entry)).pop().flatten()
}

/// An entry as a song for the queue: the library song, else the Spotify
/// song to stream.
fn entry_object(entry: &PlaylistItem) -> Option<TrackObject> {
    entry_objects(std::slice::from_ref(entry)).pop()
}

/// `entry_track_id` for many entries at once (one database use), in
/// order; `None` for entries without a song.
fn entry_track_ids(entries: &[PlaylistItem]) -> Vec<Option<i64>> {
    let streamed: Vec<i64> = entries
        .iter()
        .filter(|entry| entry.track.is_none())
        .map(|entry| entry.id)
        .collect();
    let mut streams = std::collections::HashMap::new();
    if !streamed.is_empty()
        && let Some(mut db) = JewelcaseApplication::get().library().db()
    {
        streams = db.stream_tracks_for_items(&streamed).unwrap_or_default();
    }
    entries
        .iter()
        .map(|entry| match &entry.track {
            Some(track) => Some(track.record.id),
            None => streams.get(&entry.id).copied(),
        })
        .collect()
}

/// `entry_object` for many entries at once: Spotify songs are read in one
/// go, not one by one.
fn entry_objects(entries: &[PlaylistItem]) -> Vec<TrackObject> {
    let ids = entry_track_ids(entries);
    let streams: Vec<i64> = entries
        .iter()
        .zip(&ids)
        .filter(|(e, _)| e.track.is_none())
        .filter_map(|(_, id)| *id)
        .collect();
    let found = JewelcaseApplication::get().library().tracks(&streams);
    entry_songs(entries, &ids, &found)
        .into_iter()
        .map(TrackObject::new)
        .collect()
}

/// The entries' songs, in their order: the library's, or the one `found`
/// for the entry's ID in `ids` (the same for a song that's there twice).
fn entry_songs(
    entries: &[PlaylistItem],
    ids: &[Option<i64>],
    found: &HashMap<i64, Track>,
) -> Vec<Track> {
    entries
        .iter()
        .zip(ids)
        .filter_map(|(entry, id)| match &entry.track {
            Some(track) => Some(track.clone()),
            None => found.get(&(*id)?).cloned(),
        })
        .collect()
}

/// One entry for the queue, or a hint when it's a Spotify song that
/// can't play here.
fn queueable_entry(entry: &PlaylistItem) -> Option<TrackObject> {
    let app = JewelcaseApplication::get();
    if entry.track.is_none() && !app.player().queues_spotify() {
        app.library()
            .emit_by_name::<()>("message", &[&crate::spotify::only_on_spotify_hint()]);
        return None;
    }
    entry_object(entry)
}

/// A Spotify playlist's local file (`spotify:local:`, added in Spotify's
/// app from a computer): Spotify can't stream it; it plays only from a
/// copy in the library.
fn is_local_file(entry: &PlaylistItem) -> bool {
    entry
        .spotify_uri
        .as_deref()
        .is_some_and(|uri| uri.starts_with("spotify:local:"))
}

/// What Spotify's songs can play on now: streaming, a device.
fn playing_on() -> (bool, bool) {
    let app = JewelcaseApplication::get();
    (app.spotify().can_stream(), app.player().is_remote())
}

/// A song that isn't in the library and that Spotify never streams: one
/// it doesn't know or doesn't offer, or its own local file.
fn never_streams(entry: &PlaylistItem) -> bool {
    entry.spotify_uri.is_none() || is_local_file(entry) || entry.match_state == "unavailable"
}

/// Where a Spotify device starts for a click on `row`: its place in
/// Spotify's playlist, which counts removed songs, or in a list of songs
/// made here (`own_list`), which has none of them.
fn remote_offset(entries: &[PlaylistItem], row: usize, own_list: bool) -> u32 {
    entries[..row.min(entries.len())]
        .iter()
        .filter(|e| e.spotify_uri.is_some() && !(own_list && e.is_gone()))
        .count() as u32
}

/// The place of the row `start` among the `playable` rows, `None` without
/// one; `Err` with a row that can't play.
fn start_among(
    mut playable: impl Iterator<Item = usize>,
    start: Option<usize>,
) -> Result<Option<usize>, usize> {
    start
        .map(|row| playable.position(|r| r == row).ok_or(row))
        .transpose()
}

/// The songs left out when a playlist plays, by why.
#[derive(Debug, Default, PartialEq)]
struct Skipped {
    /// Spotify's local files with no copy in the library.
    local_files: usize,
    /// Spotify songs that can't play here: streaming off and no device
    /// (`streaming: false`), or Spotify doesn't stream them any more.
    spotify: usize,
    streaming: bool,
}

impl Skipped {
    /// `entries`: those that don't play. `streaming`: Spotify's songs play
    /// here (streamed or on a device).
    fn of<'a>(entries: impl Iterator<Item = &'a PlaylistItem>, streaming: bool) -> Self {
        let mut skipped = Skipped {
            streaming,
            ..Skipped::default()
        };
        for entry in entries.filter(|e| e.spotify_uri.is_some() && !e.is_gone()) {
            if is_local_file(entry) {
                skipped.local_files += 1;
            } else {
                skipped.spotify += 1;
            }
        }
        skipped
    }

    fn messages(&self) -> Vec<String> {
        let mut messages = Vec::new();
        if self.local_files > 0 {
            messages.push(
                ngettext(
                    "{} song is a file added in Spotify’s app that isn’t in your library; it’s skipped",
                    "{} songs are files added in Spotify’s app that aren’t in your library; they’re skipped",
                    self.local_files as u32,
                )
                .replace("{}", &self.local_files.to_string()),
            );
        }
        if self.spotify > 0 {
            messages.push(if self.streaming {
                ngettext(
                    "{} song can’t be streamed from Spotify and is skipped",
                    "{} songs can’t be streamed from Spotify and are skipped",
                    self.spotify as u32,
                )
                .replace("{}", &self.spotify.to_string())
            } else {
                crate::spotify::only_on_spotify_skipped(self.spotify)
            });
        }
        messages
    }
}

thread_local! {
    /// What was said about a playlist's skipped songs this session: said
    /// once, not at every song started from it (its rows show them).
    static TOLD_SKIPPED: std::cell::RefCell<std::collections::HashSet<(i64, String)>> =
        std::cell::RefCell::default();
}

/// Says why songs are skipped: once a session for a playlist's message,
/// every time without a playlist (songs chosen).
fn tell_skipped(playlist: Option<i64>, skipped: &Skipped) {
    for message in skipped.messages() {
        if first_time(playlist, &message) {
            JewelcaseApplication::get()
                .library()
                .emit_by_name::<()>("message", &[&message]);
        }
    }
}

/// Whether `message` wasn't said about `playlist` yet this session (and
/// now counts as said); always for songs chosen (`None`).
fn first_time(playlist: Option<i64>, message: &str) -> bool {
    playlist.is_none_or(|id| {
        TOLD_SKIPPED.with(|told| told.borrow_mut().insert((id, message.to_owned())))
    })
}

/// The same entry, maybe at another place.
fn same_but_place(old: &PlaylistItem, new: &PlaylistItem) -> bool {
    // Every field but the place (a new field won't compile until it's
    // compared here); without a copy, it runs for every song.
    let PlaylistItem {
        id,
        position: _,
        track,
        title,
        artist,
        album,
        duration_ms,
        match_state,
        spotify_uri,
        suggested_track,
        suggested_spotify,
        image_url,
        added,
    } = old;
    *id == new.id
        && *track == new.track
        && *title == new.title
        && *artist == new.artist
        && *album == new.album
        && *duration_ms == new.duration_ms
        && *match_state == new.match_state
        && *spotify_uri == new.spotify_uri
        && *suggested_track == new.suggested_track
        && *suggested_spotify == new.suggested_spotify
        && *image_url == new.image_url
        && *added == new.added
}

/// "Spotify playlist by Max · 2 changes waiting".
fn source_line(info: &jewelcase_core::db::Playlist, sending: bool) -> String {
    let mut parts = Vec::new();
    let owner = info.spotify_owner.clone().unwrap_or_default();
    parts.push(match (info.source.as_str(), info.editable) {
        _ if info.is_liked_songs() => gettext("Your Liked Songs on Spotify"),
        // Translators: {} is a Spotify user name.
        ("spotify", true) => gettext("Spotify playlist by {}").replace("{}", &owner),
        // Translators: {} is a Spotify user name.
        ("spotify", false) => gettext("Spotify playlist by {}, read-only").replace("{}", &owner),
        _ => gettext("Also on Spotify"),
    });
    if sending {
        parts.push(gettext("sending changes to Spotify…"));
    } else if info.pending_changes > 0 {
        parts.push(
            ngettext(
                "{} change waiting to be sent",
                "{} changes waiting to be sent",
                info.pending_changes,
            )
            .replace("{}", &info.pending_changes.to_string()),
        );
    }
    parts.join(" · ")
}

/// A Spotify song that can stream (§9.4), streaming being on.
fn streamable(entry: &PlaylistItem) -> bool {
    entry
        .spotify_uri
        .as_deref()
        .is_some_and(|uri| uri.starts_with("spotify:track:"))
        && entry.match_state != "unavailable"
        && JewelcaseApplication::get().spotify().can_stream()
}

/// What Yes or No does.
type Answer = Box<dyn Fn()>;

/// "Is this “Butterfly” from your library?" for likely matches (§9.5),
/// both ways.
fn suggestion(playlist: &jewelcase_core::db::Playlist, entry: &PlaylistItem) -> Option<gtk::Box> {
    let item = entry.id;
    let playlist_id = playlist.id;
    let liked = playlist.is_liked_songs();
    let (text, accept, reject): (String, Answer, Answer) =
        if let Some(local) = &entry.suggested_track {
            let local = TrackObject::new(local.clone());
            let track_id = local.id();
            let label = [
                Some(local.title()),
                local.artist(),
                local.track().album_title.clone(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" — ");
            (
                // Translators: {} is "Song — Artist — Album" from the library.
                gettext("Play “{}” from your library?").replace("{}", &label),
                Box::new(move || {
                    JewelcaseApplication::get()
                        .library()
                        .choose_local_match(item, Some(track_id));
                }),
                Box::new(move || {
                    JewelcaseApplication::get()
                        .library()
                        .dismiss_suggestion(item, None, false);
                }),
            )
        } else {
            let (uri, title, artist) = entry
                .suggested_spotify
                .as_deref()
                .and_then(crate::spotify::parse_suggestion)
                .filter(|_| playlist.takes_songs())?;
            let track_id = entry.track.as_ref().map(|t| t.record.id);
            (
                // Translators: {} is "Song — Artist" on Spotify.
                gettext("On Spotify as “{}”?").replace("{}", &format!("{title} — {artist}")),
                Box::new(move || {
                    JewelcaseApplication::get()
                        .library()
                        .accept_spotify_suggestion(playlist_id, item, &uri);
                }),
                Box::new(move || {
                    let library = JewelcaseApplication::get().library();
                    library.dismiss_suggestion(item, track_id, true);
                    // Not on Spotify, so it can't be liked.
                    if liked {
                        library.remove_playlist_items(playlist_id, &[item]);
                    }
                }),
            )
        };
    let line = gtk::Box::builder()
        .spacing(6)
        .margin_start(12)
        .margin_end(6)
        .margin_bottom(6)
        .build();
    line.append(
        &gtk::Label::builder()
            .label(&text)
            .xalign(0.0)
            .wrap(true)
            .hexpand(true)
            .css_classes(["caption"])
            .build(),
    );
    let yes = gtk::Button::builder()
        .label(gettext("Yes"))
        .valign(gtk::Align::Center)
        .css_classes(["flat", "small"])
        .build();
    yes.connect_clicked(move |_| accept());
    let no = gtk::Button::builder()
        .label(gettext("No"))
        .valign(gtk::Align::Center)
        .css_classes(["flat", "small"])
        .build();
    no.connect_clicked(move |_| reject());
    line.append(&yes);
    line.append(&no);
    Some(line)
}

/// A song to play or add: in the library, or a Spotify song.
fn has_song(entry: &PlaylistItem) -> bool {
    entry.track.is_some()
        || (entry.title.is_some()
            && entry
                .spotify_uri
                .as_deref()
                .is_some_and(|uri| uri.starts_with("spotify:track:")))
}

/// The cover a song's row shows: its album's, else Spotify's.
fn song_cover_key(entry: &PlaylistItem) -> Option<String> {
    entry
        .track
        .as_ref()
        .and_then(|t| {
            t.album_cover_key
                .as_deref()
                .or(t.record.cover_key.as_deref())
        })
        .map(str::to_owned)
        .or_else(|| {
            entry
                .image_url
                .as_deref()
                .map(crate::spotify::image_cover_key)
        })
}

/// The menu of an entry: the queue and playlists as for an album's songs,
/// which version plays (Spotify entries), and where to find it.
fn entry_menu(entry: &PlaylistItem, track: Option<&TrackObject>) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .valign(gtk::Align::Center)
        .css_classes(["flat", "circular"])
        .build();
    super::set_accessible_label(&button, &gettext("More"));
    // Made when it first opens: rows are made as they scroll by, and a
    // menu costs more than the rest of its row.
    let entry = entry.clone();
    let track = track.cloned();
    button.set_create_popup_func(move |button| {
        if button.menu_model().is_none() {
            fill_entry_menu(button, &entry, track.as_ref());
        }
    });
    button
}

fn fill_entry_menu(button: &gtk::MenuButton, entry: &PlaylistItem, track: Option<&TrackObject>) {
    let item = entry.id;
    let actions = gio::SimpleActionGroup::new();
    let menu = gio::Menu::new();

    if has_song(entry) {
        let queue = gio::Menu::new();
        let play_next = gio::SimpleAction::new("play-next", None);
        let for_next = entry.clone();
        play_next.connect_activate(move |_, _| {
            if let Some(track) = queueable_entry(&for_next) {
                JewelcaseApplication::get().player().play_next(vec![track]);
            }
        });
        actions.add_action(&play_next);
        queue.append(Some(&gettext("Play _Next")), Some("entry.play-next"));
        let add = gio::SimpleAction::new("add-to-playlist", None);
        let for_playlist = entry.clone();
        let anchor = button.downgrade();
        add.connect_activate(move |_, _| {
            if let (Some(id), Some(anchor)) = (entry_track_id(&for_playlist), anchor.upgrade()) {
                super::playlist_picker::show(&anchor, vec![id]);
            }
        });
        actions.add_action(&add);
        queue.append(
            Some(&gettext("Add to _Playlist…")),
            Some("entry.add-to-playlist"),
        );
        menu.append_section(None, &queue);
    }

    if entry.spotify_uri.is_some() {
        let versions = gio::Menu::new();
        let choose = gio::SimpleAction::new("use-local", None);
        let query = [entry.title.clone(), entry.artist.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        choose.connect_activate(move |_, _| {
            let query = query.clone();
            glib::spawn_future_local(async move {
                let window = JewelcaseApplication::get().active_window();
                if let Some(track) = choose_library_song(window.as_ref(), &query).await {
                    JewelcaseApplication::get()
                        .library()
                        .choose_local_match(item, Some(track));
                }
            });
        });
        actions.add_action(&choose);
        versions.append(
            Some(&gettext("_Use Song from Library…")),
            Some("entry.use-local"),
        );
        if entry.match_state == "user_pinned_spotify" || entry.match_state == "user_matched" {
            let auto = gio::SimpleAction::new("auto", None);
            auto.connect_activate(move |_, _| {
                JewelcaseApplication::get()
                    .library()
                    .choose_local_match(item, None);
            });
            actions.add_action(&auto);
            versions.append(Some(&gettext("_Match Automatically")), Some("entry.auto"));
        }
        // Also for a library song whose Spotify version the user chose
        // (an accepted suggestion keeps both).
        if entry.match_state != "user_pinned_spotify" && track.is_some() {
            let pin = gio::SimpleAction::new("pin", None);
            pin.connect_activate(move |_, _| {
                JewelcaseApplication::get().library().pin_spotify(item)
            });
            actions.add_action(&pin);
            versions.append(
                Some(&gettext("Always Play from _Spotify")),
                Some("entry.pin"),
            );
        }
        menu.append_section(None, &versions);
    }

    // Where it's from: the library's pages, else Spotify's.
    let pages = gio::Menu::new();
    let song_uri = entry
        .spotify_uri
        .clone()
        .filter(|uri| uri.starts_with("spotify:track:"));
    let album_id = track.and_then(|t| t.track().album_id);
    if let Some(album) = album_id {
        pages.append(
            Some(&gettext("Go to _Album")),
            Some(&gio::Action::print_detailed_name(
                "win.show-album",
                Some(&album.to_variant()),
            )),
        );
        let artist = JewelcaseApplication::get()
            .library()
            .album_artists(album)
            .first()
            .map(|(id, _)| *id);
        if let Some(artist) = artist {
            pages.append(
                Some(&gettext("Go to A_rtist")),
                Some(&gio::Action::print_detailed_name(
                    "win.show-artist",
                    Some(&artist.to_variant()),
                )),
            );
        }
    } else if let Some(uri) = &song_uri {
        for (name, label, artist) in [
            ("album", gettext("Go to _Album"), false),
            ("artist", gettext("Go to A_rtist"), true),
        ] {
            let action = gio::SimpleAction::new(name, None);
            let uri = uri.clone();
            action.connect_activate(move |_, _| super::open_song_page(uri.clone(), artist));
            actions.add_action(&action);
            pages.append(Some(&label), Some(&format!("entry.{name}")));
        }
    }
    if let Some(id) = song_uri
        .as_deref()
        .and_then(|u| u.strip_prefix("spotify:track:"))
    {
        let id = id.to_owned();
        let open = gio::SimpleAction::new("open", None);
        open.connect_activate(move |_, _| crate::spotify::open_on_spotify("track", &id));
        actions.add_action(&open);
        pages.append(Some(&gettext("_Open in Spotify")), Some("entry.open"));
    }
    menu.append_section(None, &pages);
    button.set_menu_model(Some(&menu));
    button.insert_action_group("entry", Some(&actions));
}

/// Lets the user pick a library song (for a Spotify entry).
async fn choose_library_song(parent: Option<&gtk::Window>, query: &str) -> Option<i64> {
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Use Song from Library"))
        .close_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", &gettext("_Cancel"))]);
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .width_request(320)
        .build();
    let search = gtk::SearchEntry::builder().text(query).build();
    let results = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    content.append(&search);
    content.append(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(320)
            .child(&results)
            .build(),
    );
    dialog.set_extra_child(Some(&content));
    let chosen = std::rc::Rc::new(std::cell::Cell::new(None));
    let fill = glib::clone!(
        #[weak]
        results,
        #[weak]
        dialog,
        #[strong]
        chosen,
        move |text: &str| {
            results.remove_all();
            let library = JewelcaseApplication::get().library();
            let ids = library.search(text, 10).tracks;
            let tracks = library.tracks(&ids);
            for id in ids {
                let Some(track) = tracks.get(&id).cloned().map(TrackObject::new) else {
                    continue;
                };
                let row = {
                    let row = adw::ActionRow::builder()
                        .use_markup(false)
                        .activatable(true)
                        .build();
                    row.set_title(&track.title());
                    row.set_subtitle(
                        &([track.artist(), track.track().album_title.clone()]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join(" — ")),
                    );
                    row
                };
                row.connect_activated(glib::clone!(
                    #[weak]
                    dialog,
                    #[strong]
                    chosen,
                    move |_| {
                        chosen.set(Some(id));
                        dialog.close();
                    }
                ));
                results.append(&row);
            }
        }
    );
    fill(query);
    search.connect_search_changed(move |entry| fill(&entry.text()));
    dialog.choose_future(parent).await;
    chosen.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(uri: Option<&str>) -> PlaylistItem {
        PlaylistItem {
            id: 1,
            position: 0,
            track: None,
            title: Some("A song".into()),
            artist: None,
            album: None,
            duration_ms: None,
            match_state: "spotify_only".into(),
            spotify_uri: uri.map(str::to_owned),
            suggested_track: None,
            suggested_spotify: None,
            image_url: None,
            added: None,
        }
    }

    /// The sort and the filter change together (another playlist, or
    /// "Change Order on Spotify"): the filter kept its old value, and a
    /// drag in the filtered list moved another song.
    #[test]
    fn the_filter_is_taken_over_when_the_sort_changes_too() {
        let sort = RefCell::new(("title".to_owned(), false));
        let library_only = std::cell::Cell::new(false);
        let own = ("custom".to_owned(), false);
        assert!(list_as(&sort, &library_only, own.clone(), true));
        assert!(library_only.get());
        assert_eq!(*sort.borrow(), own);
        assert!(!list_as(&sort, &library_only, own.clone(), true));
        assert!(list_as(&sort, &library_only, own, false));
        assert!(!library_only.get());
    }

    /// A Spotify song that is in a playlist twice was queued only once.
    #[test]
    fn a_song_thats_there_twice_is_queued_twice() {
        let song = |id| Track {
            record: jewelcase_core::library::TrackRecord {
                id,
                path: std::path::PathBuf::new(),
                tags: Default::default(),
                cover_key: None,
                added: 0,
            },
            album_id: None,
            album_title: None,
            album_artist: None,
            album_cover_key: None,
            album_disc: None,
        };
        let spotify = || entry(Some("spotify:track:a"));
        let mut own = spotify();
        own.track = Some(song(1));
        let entries = [spotify(), own, spotify(), spotify()];
        let ids = [Some(7), Some(1), Some(7), None];
        let songs = entry_songs(&entries, &ids, &HashMap::from([(7, song(7))]));
        assert_eq!(songs, [song(7), song(1), song(7)]);
    }

    /// A click on a song that can't play started the playlist's first one.
    #[test]
    fn a_song_that_cant_play_doesnt_start_another() {
        let playable = [0, 2, 5];
        let start = |row| start_among(playable.into_iter(), row);
        assert_eq!(start(None), Ok(None));
        assert_eq!(start(Some(5)), Ok(Some(2)));
        assert_eq!(start(Some(3)), Err(3));

        let mut song = entry(Some("spotify:track:a"));
        assert!(!never_streams(&song));
        song.match_state = "unavailable".into();
        assert!(never_streams(&song));
        assert!(never_streams(&entry(Some("spotify:local:a:b:c:1"))));
        assert!(never_streams(&entry(None)));
    }

    /// A device starts at the clicked song: in Spotify's playlist a removed
    /// song counts, in a list of songs made here there is none.
    #[test]
    fn a_removed_song_counts_only_in_spotifys_playlist() {
        let mut gone = entry(Some(jewelcase_core::db::GONE));
        gone.match_state = "unavailable".into();
        assert!(never_streams(&gone) && !has_song(&gone));
        let entries = [
            entry(Some("spotify:track:a")),
            gone,
            entry(None),
            entry(Some("spotify:track:b")),
        ];
        assert_eq!(remote_offset(&entries, 3, false), 2);
        assert_eq!(remote_offset(&entries, 3, true), 1);
        // Nothing to tell about it at every start.
        assert_eq!(Skipped::of(entries[1..2].iter(), true).spotify, 0);
    }

    /// Spotify's local files without a copy here were counted as "only on
    /// Spotify" at every song started from their playlist.
    #[test]
    fn skipped_songs_are_named_by_why() {
        let entries = [
            entry(Some("spotify:local:Tacica:LEO:LEO:254")),
            entry(Some("spotify:local:Tacica:Hatsunetsu:Hatsunetsu:183")),
            entry(Some("spotify:track:abc")),
            entry(None),
        ];
        let streaming = Skipped::of(entries.iter(), true);
        assert_eq!(
            streaming,
            Skipped {
                local_files: 2,
                spotify: 1,
                streaming: true
            }
        );
        let messages = streaming.messages();
        assert_eq!(messages.len(), 2);
        assert!(messages[0].starts_with("2 songs are files added in Spotify"));
        assert!(messages[1].contains("can’t be streamed"));
        assert!(!messages.iter().any(|m| m.contains("only on Spotify")));
        // Without streaming, Spotify's songs are only on Spotify.
        let off = Skipped::of(entries[2..].iter(), false);
        assert_eq!(off.messages(), ["1 song is only on Spotify and is skipped"]);
        assert!(Skipped::of(entries[3..].iter(), true).messages().is_empty());
    }

    #[test]
    fn a_playlists_skipped_songs_are_told_once_a_session() {
        assert!(first_time(Some(7), "2 songs are skipped"));
        assert!(!first_time(Some(7), "2 songs are skipped"));
        // Another playlist, another count, or songs chosen: said.
        assert!(first_time(Some(8), "2 songs are skipped"));
        assert!(first_time(Some(7), "3 songs are skipped"));
        assert!(first_time(None, "2 songs are skipped"));
        assert!(first_time(None, "2 songs are skipped"));
    }
}
