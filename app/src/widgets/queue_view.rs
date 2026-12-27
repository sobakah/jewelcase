//! The queue pane of the player (CONCEPT.md §6.2): sections *Now Playing*,
//! *Next Up* (added by the user) and *Next From: <album>*, reordering by
//! drag and drop, removing by button or right-click, "Clear". Above it,
//! *Recently Played* (library and Spotify songs), each with a menu to queue
//! it again or add it to a playlist.

use std::collections::HashSet;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::glib;
use jewelcase_core::queue::Origin;

use super::CoverImage;
use crate::application::JewelcaseApplication;
use crate::format;
use crate::objects::{QueueEntry, TrackObject};
use crate::player::Player;

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct QueueView {
        pub list: gtk::ListBox,
        /// What a Spotify device plays next (remote mode, §9.3).
        pub remote_list: gtk::ListBox,
        pub history: gtk::ListBox,
        /// "And 1,800 more songs" below the shown part of a long queue.
        pub more: gtk::Label,
        pub history_box: gtk::Box,
        pub scroller: gtk::ScrolledWindow,
        /// The songs the history rows show, in row order.
        pub history_tracks: std::cell::RefCell<Vec<TrackObject>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for QueueView {
        const NAME: &'static str = "JewelcaseQueueView";
        type Type = super::QueueView;
        type ParentType = adw::Bin;
    }

    impl ObjectImpl for QueueView {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().setup();
        }
    }

    impl WidgetImpl for QueueView {}
    impl BinImpl for QueueView {}
}

glib::wrapper! {
    pub struct QueueView(ObjectSubclass<imp::QueueView>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// The recently played songs to save before `rest` (the current song and
/// what follows): each once, without those that come again there.
fn played_before(history: &[i64], rest: &[i64]) -> Vec<i64> {
    let mut seen: HashSet<i64> = rest.iter().copied().collect();
    history
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .collect()
}

impl QueueView {
    fn setup(&self) {
        let imp = self.imp();
        let player = JewelcaseApplication::get().player();
        self.add_css_class("queue-view");

        let header = gtk::Box::builder()
            .spacing(6)
            .css_classes(["queue-header"])
            .build();
        let title = gtk::Label::builder()
            .label(gettext("Queue"))
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["heading"])
            .build();
        header.append(&title);
        let save = gtk::Button::builder()
            .label(gettext("_Save"))
            .use_underline(true)
            .tooltip_text(gettext("Save as Playlist"))
            .css_classes(["flat"])
            .build();
        save.connect_clicked(glib::clone!(
            #[weak]
            player,
            move |button| {
                let button = button.clone();
                glib::spawn_future_local(async move {
                    // Both as they are now: a song may end while the name
                    // is typed.
                    let rest = player.current_and_upcoming_ids();
                    let history: Vec<i64> = player
                        .history(HISTORY_SHOWN)
                        .iter()
                        .map(TrackObject::id)
                        .collect();
                    let history = played_before(&history, &rest);
                    // Translators: {} is a number of songs.
                    let option = ngettext(
                        "Include the recently played song ({})",
                        "Include the recently played songs ({})",
                        history.len() as u32,
                    )
                    .replace("{}", &history.len().to_string());
                    let answer = super::playlist_picker::ask_name_with_option(
                        &button,
                        &gettext("Save Queue as Playlist"),
                        "",
                        &gettext("_Save"),
                        (!history.is_empty()).then_some((option.as_str(), false)),
                    )
                    .await;
                    if let Some((name, with_history)) = answer {
                        let mut ids = if with_history { history } else { Vec::new() };
                        ids.extend(rest);
                        super::playlist_picker::create_or_add(&button, &name, &ids).await;
                    }
                });
            }
        ));
        header.append(&save);
        let clear = gtk::Button::builder()
            .label(gettext("_Clear"))
            .use_underline(true)
            .tooltip_text(gettext("Clear Upcoming Songs"))
            .action_name("player.clear-queue")
            .css_classes(["flat"])
            .build();
        header.append(&clear);

        imp.list.set_selection_mode(gtk::SelectionMode::None);
        imp.list.set_valign(gtk::Align::Start);
        imp.list.add_css_class("boxed-list");
        imp.list.add_css_class("reorderable");
        super::reorder::guard_sheet(&imp.list);
        imp.list.bind_model(
            Some(player.queue_model()),
            glib::clone!(
                #[weak]
                player,
                #[upgrade_or_panic]
                move |item| {
                    let entry = item.downcast_ref::<QueueEntry>().expect("queue entries");
                    queue_row(&player, entry)
                }
            ),
        );
        imp.list.set_header_func(glib::clone!(
            #[weak]
            player,
            move |row, before| section_header(&player, row, before)
        ));
        imp.list.connect_row_activated(glib::clone!(
            #[weak]
            player,
            move |_, row| {
                if row.index() > 0 {
                    player.jump_to_upcoming(row.index() as usize);
                }
            }
        ));

        // Recently played, above "Now Playing": scroll up to see it.
        imp.history.set_selection_mode(gtk::SelectionMode::None);
        imp.history.add_css_class("boxed-list");
        imp.history.connect_row_activated(glib::clone!(
            #[weak]
            player,
            #[weak(rename_to = view)]
            self,
            move |_, row| {
                let track = view
                    .imp()
                    .history_tracks
                    .borrow()
                    .get(row.index() as usize)
                    .cloned();
                if let Some(track) = track {
                    player.play_now(track);
                }
            }
        ));
        imp.history_box.set_orientation(gtk::Orientation::Vertical);
        imp.history_box.set_spacing(6);
        let history_header = gtk::Box::builder().spacing(6).margin_top(6).build();
        history_header.append(
            &gtk::Label::builder()
                .label(gettext("Recently Played"))
                .xalign(0.0)
                .hexpand(true)
                .margin_start(12)
                .valign(gtk::Align::Center)
                .css_classes(["dim-label", "caption-heading"])
                .build(),
        );
        let clear_history = gtk::Button::builder()
            .label(gettext("C_lear"))
            .use_underline(true)
            .tooltip_text(gettext("Clear Recently Played"))
            .valign(gtk::Align::Center)
            .css_classes(["flat", "small"])
            .build();
        clear_history.connect_clicked(glib::clone!(
            #[weak]
            player,
            move |_| player.clear_history()
        ));
        history_header.append(&clear_history);
        imp.history_box.append(&history_header);
        imp.history_box.append(&imp.history);
        let lists = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(LISTS_GAP)
            .valign(gtk::Align::Start)
            .build();
        lists.append(&imp.history_box);
        lists.append(&imp.list);
        imp.more.add_css_class("dim-label");
        imp.more.set_visible(false);
        lists.append(&imp.more);
        let more = imp.more.clone();
        // Also when only songs beyond the shown ones changed, and the
        // headers ("Next From: <album>") when the rows stayed.
        let list = imp.list.clone();
        player.connect_local("queue-changed", false, move |values| {
            let player = values[0].get::<Player>().ok()?;
            list.invalidate_headers();
            let count = player.queue_more();
            more.set_visible(count > 0 && !player.is_remote());
            // Translators: {} is a number of songs after those shown.
            more.set_label(
                &ngettext("And {} more song", "And {} more songs", count as u32)
                    .replace("{}", &count.to_string()),
            );
            None
        });
        player.connect_local(
            "covers-arrived",
            false,
            glib::clone!(
                #[weak(rename_to = view)]
                self,
                #[upgrade_or]
                None,
                move |_| {
                    view.show_arrived_covers();
                    None
                }
            ),
        );
        // Remote mode: Spotify's queue, read-only (the API can only add).
        imp.remote_list.set_selection_mode(gtk::SelectionMode::None);
        imp.remote_list.set_valign(gtk::Align::Start);
        imp.remote_list.add_css_class("boxed-list");
        imp.remote_list
            .bind_model(Some(player.remote_queue()), |item| {
                let entry = item.downcast_ref::<QueueEntry>().expect("queue entries");
                remote_row(entry)
            });
        imp.remote_list.set_header_func(|row, before| {
            let label = match (row.index(), before) {
                (0, _) => gettext("Now Playing"),
                (_, Some(before)) if before.index() > 0 => {
                    row.set_header(None::<&gtk::Widget>);
                    return;
                }
                _ => gettext("Next on Spotify"),
            };
            row.set_header(Some(&section_label(&label)));
        });
        lists.append(&imp.remote_list);
        let remote_note = gtk::Label::builder()
            .label(gettext(
                "Songs added with “Play Next” or “Add to Queue” go to the end of Spotify's queue; Spotify doesn't let apps remove or reorder them.",
            ))
            .wrap(true)
            .xalign(0.0)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["dim-label", "caption"])
            .build();
        lists.append(&remote_note);
        let switch = glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[weak]
            title,
            #[weak]
            save,
            #[weak]
            clear,
            #[weak]
            remote_note,
            move |player: &Player| {
                let imp = view.imp();
                let remote = player.remote_device();
                title.set_label(&match &remote {
                    Some(_) if player.remote_receiver() => gettext("Spotify Queue (Soloist)"),
                    // Translators: {} is a Spotify device, e.g. "Kitchen".
                    Some(device) => gettext("Queue on {}").replace("{}", device),
                    None => gettext("Queue"),
                });
                let local = remote.is_none();
                for widget in [
                    save.upcast_ref::<gtk::Widget>(),
                    clear.upcast_ref(),
                    imp.list.upcast_ref(),
                ] {
                    widget.set_visible(local);
                }
                imp.history_box
                    .set_visible(local && !imp.history_tracks.borrow().is_empty());
                imp.more.set_visible(local && player.queue_more() > 0);
                imp.remote_list.set_visible(!local);
                remote_note.set_visible(!local);
            }
        );
        switch(&player);
        let on_receiver = switch.clone();
        player.connect_remote_receiver_notify(move |player| on_receiver(player));
        player.connect_remote_device_notify(move |player| switch(player));
        imp.scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        imp.scroller.set_vexpand(true);
        imp.scroller.set_child(Some(&lists));
        let scroller = imp.scroller.clone();
        player.connect_local(
            "history-changed",
            false,
            glib::clone!(
                #[weak(rename_to = view)]
                self,
                #[upgrade_or]
                None,
                move |_| {
                    // Out of sight it's filled when it's shown.
                    if view.is_mapped() {
                        view.update_history();
                    }
                    None
                }
            ),
        );
        // Opening the queue shows "Now Playing" at the top.
        self.connect_map(|view| {
            view.fill_history();
            view.scroll_to_now_playing();
        });
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        content.append(&header);
        content.append(&scroller);
        self.set_child(Some(&content));
    }

    /// For screenshots: opens the menu of the `index`th Recently Played
    /// song, or runs one of its actions (`song.add-to-queue`).
    pub fn open_history_menu(&self, index: i32, action: Option<&str>) {
        let row = self.imp().history.row_at_index(index);
        let button = row
            .as_ref()
            .and_then(|row| row.child())
            .and_then(|line| line.last_child())
            .and_downcast::<gtk::MenuButton>();
        let Some(button) = button else { return };
        // The menu and its actions are made when it first opens.
        button.popup();
        if let (Some(row), Some(action)) = (&row, action) {
            button.popdown();
            if let Err(err) = row.activate_action(action, None) {
                tracing::warn!("Screenshot action {action}: {err}");
            }
        }
    }

    /// Builds the history's rows.
    fn fill_history(&self) {
        let imp = self.imp();
        let tracks = JewelcaseApplication::get().player().history(HISTORY_SHOWN);
        imp.history.remove_all();
        self.append_history(&tracks);
        self.show_history(tracks);
    }

    /// The history changed while it's in sight: only the rows that differ
    /// go and come, and what the user looks at stays where it is. (Built
    /// anew, the list jumped to its top when a song in it was clicked.)
    fn update_history(&self) {
        let imp = self.imp();
        let adjustment = imp.scroller.vadjustment();
        let (value, page) = (adjustment.value(), adjustment.page_size());
        let before = self.history_height();
        let tracks = JewelcaseApplication::get().player().history(HISTORY_SHOWN);
        let ids = |tracks: &[TrackObject]| tracks.iter().map(TrackObject::id).collect::<Vec<_>>();
        let shown = ids(&imp.history_tracks.borrow());
        let gone = rows_gone(&shown, &ids(&tracks));
        // Up to the first row that stays: a row's own height leaves out its
        // border.
        let removed = imp
            .history
            .row_at_index(gone as i32)
            .and_then(|row| row.compute_bounds(&imp.history))
            .map_or(before, |bounds| f64::from(bounds.y()));
        for _ in 0..gone {
            if let Some(row) = imp.history.row_at_index(0) {
                imp.history.remove(&row);
            }
        }
        let stay = shown.len() - gone;
        self.refresh_history(gone, &tracks[..stay]);
        self.append_history(&tracks[stay..]);
        self.show_history(tracks);
        let place = kept_place(value, page, before, self.history_height(), removed);
        // Right away where the range allows it, so no frame shows it moved.
        if place <= adjustment.upper() - page {
            adjustment.set_value(place);
        }
        self.scroll_to(move |_, _| place);
    }

    /// The history's rows that stay, now with `tracks`: those of songs with
    /// other tags or another cover since are built anew. `gone`: how many
    /// went before them.
    fn refresh_history(&self, gone: usize, tracks: &[TrackObject]) {
        let imp = self.imp();
        let changed = changed_songs(&imp.history_tracks.borrow()[gone..], tracks);
        for index in changed {
            if let Some(row) = imp.history.row_at_index(index as i32) {
                imp.history.remove(&row);
                imp.history
                    .insert(&history_row(&tracks[index]), index as i32);
            }
        }
        self.load_history_covers(0, tracks);
    }

    fn append_history(&self, tracks: &[TrackObject]) {
        let history = &self.imp().history;
        let first = (0..).find(|&index| history.row_at_index(index).is_none());
        for track in tracks {
            history.append(&history_row(track));
        }
        self.load_history_covers(first.unwrap_or(0), tracks);
    }

    /// Downloads the covers of streamed songs that aren't there (any more),
    /// for the rows from `first` on, which show `tracks`.
    fn load_history_covers(&self, first: i32, tracks: &[TrackObject]) {
        let missing = (first..)
            .zip(tracks)
            .filter(|(_, track)| track.is_stand_in())
            .filter_map(|(index, track)| {
                let row = self.imp().history.row_at_index(index)?;
                Some((track.id(), empty_cover(&row)?.downgrade()))
            })
            .collect();
        super::load_song_covers(missing);
    }

    fn show_history(&self, tracks: Vec<TrackObject>) {
        let imp = self.imp();
        let remote = JewelcaseApplication::get().player().is_remote();
        imp.history_box.set_visible(!tracks.is_empty() && !remote);
        imp.history_tracks.replace(tracks);
    }

    /// How far below the top "Now Playing" is: the history's height, as it
    /// will be laid out, and the gap after it.
    fn history_height(&self) -> f64 {
        let history = &self.imp().history_box;
        if !history.is_visible() {
            return 0.0;
        }
        let height = history
            .measure(gtk::Orientation::Vertical, history.width())
            .1;
        f64::from(height + LISTS_GAP)
    }

    /// Fills the covers of the queue's rows that had none when they were
    /// built. The rows stay (`queue_splices`), also with a menu open or
    /// while one is dragged.
    fn show_arrived_covers(&self) {
        let list = &self.imp().list;
        let player = JewelcaseApplication::get().player();
        let rows = (0..).map_while(|index| list.row_at_index(index));
        for row in rows {
            if let Some(cover) = empty_cover(&row)
                && let Some(entry) = entry_of(&player, &row)
            {
                cover.set_cover(entry.entry().track.cover_key());
            }
        }
    }

    /// "Now Playing" sits right below the latest history (at the top with
    /// no history), but never lower than the middle of the view.
    fn scroll_to_now_playing(&self) {
        self.scroll_to(resting_place);
    }

    /// Scrolls to where `place` says for the history's height and the
    /// view's. Waits for the frame in which a changed history is laid out:
    /// before that, the scroll range is too small and the position would be
    /// cut off at the start, showing the history and pushing "Now Playing"
    /// down.
    fn scroll_to(&self, place: impl Fn(f64, f64) -> f64 + 'static) {
        let ticks = std::cell::Cell::new(0);
        self.imp().scroller.add_tick_callback(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move |_, _| {
                ticks.set(ticks.get() + 1);
                let imp = view.imp();
                let adjustment = imp.scroller.vadjustment();
                if imp.history_box.is_visible() {
                    let width = imp.history_box.width();
                    let laid_out = width > 0
                        && imp.history_box.height()
                            == imp.history_box.measure(gtk::Orientation::Vertical, width).1;
                    if !laid_out && ticks.get() < 60 {
                        return glib::ControlFlow::Continue;
                    }
                }
                let page = adjustment.page_size();
                let target = place(view.history_height(), page);
                // The range has to reach the target first.
                if (page <= 0.0 || adjustment.upper() - page < target) && ticks.get() < 60 {
                    return glib::ControlFlow::Continue;
                }
                adjustment.set_value(target);
                glib::ControlFlow::Break
            }
        ));
    }
}

/// Between the history and "Now Playing".
const LISTS_GAP: i32 = 12;

/// Where the view rests: "Now Playing" below the `history` (its height),
/// not lower than the middle of the `page`.
fn resting_place(history: f64, page: f64) -> f64 {
    (history - page / 2.0).max(0.0)
}

/// Where the view goes when the history above "Now Playing" gets another
/// height (`before`, `after`; its first `removed` pixels went): with "Now
/// Playing" in sight that one stays in its place, else the songs of the
/// history that are.
fn kept_place(value: f64, page: f64, before: f64, after: f64, removed: f64) -> f64 {
    if (value - resting_place(before, page)).abs() < 1.0 {
        resting_place(after, page)
    } else if before < value + page {
        (value + after - before).max(0.0)
    } else {
        (value - removed).max(0.0)
    }
}

/// How many of the `shown` songs go from the start of the history for
/// `now`, which goes on after them.
fn rows_gone(shown: &[i64], now: &[i64]) -> usize {
    (0..shown.len())
        .find(|&gone| now.starts_with(&shown[gone..]))
        .unwrap_or(shown.len())
}

/// Which of the `shown` songs are others now or have other tags or another
/// cover (`now`, in the same order).
fn changed_songs(shown: &[TrackObject], now: &[TrackObject]) -> Vec<usize> {
    let pairs = shown.iter().zip(now).enumerate();
    pairs
        .filter(|(_, (shown, now))| shown.track() != now.track())
        .map(|(index, _)| index)
        .collect()
}

/// History entries shown above "Now Playing".
const HISTORY_SHOWN: usize = 30;

/// What each of the lists' rows shows: cover, title and a line under it,
/// and the length; the row's buttons go after it.
fn song_line(track: &TrackObject, streamed: bool, subtitle: Option<&str>) -> gtk::Box {
    let cover: CoverImage = glib::Object::builder()
        .property("min-size", 40)
        .property("natural-size", 40)
        .build();
    cover.set_cover(track.cover_key());
    let line = gtk::Box::builder()
        .spacing(12)
        .margin_start(6)
        .margin_end(6)
        .margin_top(9)
        .margin_bottom(9)
        .build();
    line.append(&cover);
    line.append(&super::song_lines(&track.title(), streamed, subtitle));
    line.append(
        &gtk::Label::builder()
            .label(format::duration(track.duration_ms()))
            .css_classes(["dim-label", "numeric"])
            .build(),
    );
    line
}

/// The cover of a row made of a [`song_line`] while it shows none.
fn empty_cover(row: &gtk::ListBoxRow) -> Option<CoverImage> {
    let mut child = row.child()?.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Ok(cover) = widget.downcast::<CoverImage>() {
            return cover.key().is_none().then_some(cover);
        }
    }
    None
}

fn history_row(track: &TrackObject) -> gtk::ListBoxRow {
    let line = song_line(track, track.is_stand_in(), track.artist().as_deref());
    let row = gtk::ListBoxRow::builder().child(&line).build();
    line.append(&song_menu(&row, track, SongRow::Played));
    row
}

/// Which song a row shows, for its menu.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum SongRow {
    /// Recently Played.
    Played,
    /// Now Playing.
    Playing,
    /// Upcoming (where: the row's place in the list).
    Queued,
}

/// The song's ⋮ button, the same on every row: Play Next and Add to Queue
/// for a played song, Add to Playlist… for all, Remove from Queue for a
/// queued one, and its album's and artist's pages (the library's, else
/// Spotify's). No right-click menu besides: it said the same again.
pub(super) fn song_menu(
    row: &gtk::ListBoxRow,
    track: &TrackObject,
    kind: SongRow,
) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .valign(gtk::Align::Center)
        .css_classes(["flat", "circular"])
        .build();
    super::set_accessible_label(&button, &gettext("More"));
    // Made when it first opens, as a playlist's song menus: building them
    // was most of a queue row's cost (21 ms of the window's start with
    // 116 songs queued).
    let row = row.downgrade();
    let track = track.clone();
    button.set_create_popup_func(move |button| {
        if button.menu_model().is_none()
            && let Some(row) = row.upgrade()
        {
            button.set_menu_model(Some(&fill_song_menu(&row, &track, kind)));
        }
    });
    button
}

/// The menu of [`song_menu`], with its actions on the row.
fn fill_song_menu(row: &gtk::ListBoxRow, track: &TrackObject, kind: SongRow) -> gtk::gio::Menu {
    let menu = gtk::gio::Menu::new();
    let actions = gtk::gio::SimpleActionGroup::new();
    let add = |name: &str, activate: Box<dyn Fn()>| {
        let action = gtk::gio::SimpleAction::new(name, None);
        action.connect_activate(move |_, _| activate());
        actions.add_action(&action);
    };
    let player = JewelcaseApplication::get().player();
    let queue = gtk::gio::Menu::new();
    if kind == SongRow::Played {
        let next = track.clone();
        add(
            "play-next",
            Box::new(glib::clone!(
                #[weak]
                player,
                move || player.play_next(vec![next.clone()])
            )),
        );
        let later = track.clone();
        add(
            "add-to-queue",
            Box::new(glib::clone!(
                #[weak]
                player,
                move || player.add_to_queue(vec![later.clone()])
            )),
        );
        queue.append(Some(&gettext("Play _Next")), Some("song.play-next"));
        queue.append(Some(&gettext("Add to _Queue")), Some("song.add-to-queue"));
    }
    let id = track.id();
    add(
        "add-to-playlist",
        Box::new(glib::clone!(
            #[weak]
            row,
            move || super::playlist_picker::show(&row, vec![id])
        )),
    );
    queue.append(
        Some(&gettext("Add to _Playlist…")),
        Some("song.add-to-playlist"),
    );
    if kind == SongRow::Queued {
        add(
            "remove",
            Box::new(glib::clone!(
                #[weak]
                player,
                #[weak]
                row,
                move || player.remove_upcoming(row.index() as usize)
            )),
        );
        queue.append(Some(&gettext("_Remove from Queue")), Some("song.remove"));
    }
    menu.append_section(None, &queue);

    // Where it's from: the library's pages, else Spotify's (as in a
    // playlist's song menu).
    let pages = gtk::gio::Menu::new();
    if let Some(album) = track.track().album_id {
        pages.append(
            Some(&gettext("Go to _Album")),
            Some(&gtk::gio::Action::print_detailed_name(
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
                Some(&gtk::gio::Action::print_detailed_name(
                    "win.show-artist",
                    Some(&artist.to_variant()),
                )),
            );
        }
    } else if let Some(uri) = JewelcaseApplication::get()
        .spotify()
        .stand_in_uri(id)
        .filter(|uri| uri.starts_with("spotify:track:"))
    {
        for (name, label, artist) in [
            ("album", gettext("Go to _Album"), false),
            ("artist", gettext("Go to A_rtist"), true),
        ] {
            let uri = uri.clone();
            add(
                name,
                Box::new(move || super::open_song_page(uri.clone(), artist)),
            );
            pages.append(Some(&label), Some(&format!("song.{name}")));
        }
    }
    menu.append_section(None, &pages);
    row.insert_action_group("song", Some(&actions));
    menu
}

/// The entry a row shows: rows are in model order.
fn entry_of(player: &Player, row: &gtk::ListBoxRow) -> Option<QueueEntry> {
    player
        .queue_model()
        .item(u32::try_from(row.index()).ok()?)
        .and_downcast()
}

fn section_header(player: &Player, row: &gtk::ListBoxRow, before: Option<&gtk::ListBoxRow>) {
    let section = |row: &gtk::ListBoxRow| -> u8 {
        // Rows are kept as the queue moves on: their place says which.
        match (row.index(), entry_of(player, row).map(|e| e.entry().origin)) {
            (0, _) => 0,
            (_, Some(Origin::User)) => 1,
            _ => 2,
        }
    };
    let current = section(row);
    if before.is_some_and(|b| section(b) == current) {
        row.set_header(None::<&gtk::Widget>);
        return;
    }
    let label = match current {
        0 => gettext("Now Playing"),
        1 => gettext("Next Up"),
        _ => match player.context_title() {
            // Translators: {} is an album title.
            Some(title) => gettext("Next From: {}").replace("{}", &title),
            None => gettext("Next"),
        },
    };
    row.set_header(Some(&section_label(&label)));
}

fn section_label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(6)
        .css_classes(["dim-label", "caption-heading"])
        .build()
}

/// A song in a Spotify device's queue: shown, not changed.
fn remote_row(entry: &QueueEntry) -> gtk::Widget {
    let track = &entry.entry().track;
    let line = song_line(track, false, track.artist().as_deref());
    let row = gtk::ListBoxRow::builder()
        .child(&line)
        .activatable(false)
        .build();
    if entry.entry().offset == 0 {
        row.add_css_class("now-playing");
    }
    row.upcast()
}

/// A queue entry's row. Kept while the queue moves on, so it reads its
/// place in the list when it's used; only the first row (now playing) is
/// built for its place.
fn queue_row(player: &Player, entry: &QueueEntry) -> gtk::Widget {
    let offset = entry.entry().offset;
    let track = &entry.entry().track;
    // Smart shuffle's picks say so (§7).
    let suggested = entry.entry().origin == Origin::Suggested;
    let subtitle = match (track.artist(), suggested) {
        (Some(artist), true) => Some(format!("{artist} · {}", gettext("Mixed in"))),
        (None, true) => Some(gettext("Mixed in")),
        (artist, false) => artist,
    };
    let line = song_line(track, track.is_stand_in(), subtitle.as_deref());
    if offset > 0 {
        line.prepend(
            &gtk::Image::builder()
                .icon_name("list-drag-handle-symbolic")
                .css_classes(["dim-label", "drag-handle"])
                .build(),
        );
    }
    let row = gtk::ListBoxRow::builder().child(&line).build();
    if offset == 0 {
        row.add_css_class("now-playing");
        row.set_activatable(false);
        line.append(&song_menu(&row, track, SongRow::Playing));
        return row.upcast();
    }

    let remove = gtk::Button::builder()
        .icon_name("list-remove-symbolic")
        .valign(gtk::Align::Center)
        .css_classes(["flat", "circular"])
        .build();
    super::set_accessible_label(&remove, &gettext("Remove from Queue"));
    remove.connect_clicked(glib::clone!(
        #[weak]
        player,
        #[weak]
        row,
        move |_| player.remove_upcoming(row.index() as usize)
    ));
    line.append(&remove);
    // Last, so the ⋮ buttons of all rows line up.
    line.append(&song_menu(&row, track, SongRow::Queued));

    // Drag and drop to reorder (§6.2), within the row's section.
    super::reorder::attach(
        &row,
        glib::clone!(
            #[weak]
            row,
            #[upgrade_or]
            None,
            move || u32::try_from(row.index()).ok()
        ),
        glib::clone!(
            #[weak]
            player,
            move |from, to| player.move_upcoming(from as usize, to as usize)
        ),
    );
    row.upcast()
}

impl Default for QueueView {
    fn default() -> Self {
        glib::Object::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A song clicked in Recently Played: the one before it joins the list.
    #[test]
    fn the_history_gets_only_its_new_rows() {
        assert_eq!(
            rows_gone(&[1, 2, 3], &[2, 3, 4]),
            1,
            "full: the oldest goes"
        );
        assert_eq!(rows_gone(&[1, 2], &[1, 2, 3]), 0);
        assert_eq!(rows_gone(&[1, 2], &[]), 2, "cleared");
        assert_eq!(rows_gone(&[], &[1]), 0);
        assert_eq!(rows_gone(&[1, 2], &[7, 8]), 2);
    }

    /// A song retagged while the queue was open kept its old title there.
    #[test]
    fn a_retagged_song_in_the_history_gets_a_new_row() {
        let song = |id, title: &str| {
            TrackObject::new(jewelcase_core::db::Track {
                record: jewelcase_core::library::TrackRecord {
                    id,
                    path: std::path::PathBuf::new(),
                    tags: jewelcase_core::library::tags::TrackTags {
                        title: Some(title.into()),
                        ..Default::default()
                    },
                    cover_key: None,
                    added: 0,
                },
                album_id: None,
                album_title: None,
                album_artist: None,
                album_cover_key: None,
                album_disc: None,
            })
        };
        let shown = [song(1, "One"), song(2, "Tow"), song(3, "Three")];
        let now = [song(1, "One"), song(2, "Two"), song(3, "Three")];
        assert_eq!(changed_songs(&shown, &now), [1]);
        assert!(changed_songs(&shown, &shown).is_empty());
    }

    /// The view jumped to the top of the history then.
    #[test]
    fn a_changed_history_keeps_what_is_in_sight() {
        let page = 600.0;
        // At rest, "Now Playing" in the middle; it stays there.
        assert_eq!(kept_place(1200.0, page, 1500.0, 1560.0, 0.0), 1260.0);
        // Little history: "Now Playing" goes down until the middle.
        assert_eq!(kept_place(0.0, page, 72.0, 132.0, 0.0), 0.0);
        // Scrolled a little, and with the oldest song gone.
        assert_eq!(kept_place(1000.0, page, 1500.0, 1500.0, 60.0), 1000.0);
        assert_eq!(kept_place(1000.0, page, 1500.0, 1560.0, 0.0), 1060.0);
        // Far up, "Now Playing" out of sight: the songs there stay.
        assert_eq!(kept_place(300.0, page, 1500.0, 1560.0, 0.0), 300.0);
        assert_eq!(kept_place(300.0, page, 1500.0, 1500.0, 60.0), 240.0);
        // Cleared.
        assert_eq!(kept_place(300.0, page, 1500.0, 0.0, 1500.0), 0.0);
    }

    /// An album at its fourth song, after another song and with the second
    /// queued again.
    #[test]
    fn a_saved_queue_has_no_recently_played_song_twice() {
        let rest = [4, 2, 5];
        assert_eq!(played_before(&[9, 1, 2, 9, 3], &rest), [9, 1, 3]);
        assert!(played_before(&[4], &rest).is_empty());
    }
}
