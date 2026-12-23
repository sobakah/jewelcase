//! The full player in the expanded bottom sheet (CONCEPT.md §4.3).
//!
//! Layouts by width (`AdwMultiLayoutView`):
//! - wide (> 1000sp): lyrics and queue panes can both sit next to the cover
//! - medium: one pane at a time next to the cover
//! - narrow (≤ 640sp): the pane replaces the cover; a small cover moves
//!   into the header
//!
//! The cover's dominant color themes the view (theme.rs), with the blurred
//! cover as the backdrop.

use std::cell::{Cell, RefCell};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::glib;
use jewelcase_core::library::covers::CoverSize;

use super::mini_player::update_play_button;
use super::{CoverImage, DiscSheen, LyricsView, QueueView};
use crate::application::JewelcaseApplication;
use crate::objects::TrackObject;
use crate::player::Player;
use crate::{covers, format, theme};

/// Below this window width: one pane at a time, replacing the cover.
const NARROW_BELOW: i32 = 640;
/// Below this window width (its surface's, with the shadow): the lyrics
/// and queue buttons go to the header bar, so the transport row fits a
/// phone's width (it needs 396 px with them).
const TINY_BELOW: i32 = 480;
/// From this window width, lyrics and queue fit next to each other.
const WIDE_FROM: i32 = 1400;
const MAIN_MIN: i32 = 620;
const MAIN_MAX: i32 = 820;
const PANE_WIDTH: i32 = 420;
/// Room left beside the player, so it reads as a card.
const SIDE_GAP: i32 = 24;

/// The layout for a window whose surface is `available` wide, with `room`
/// for the player (the window's own width less the side gap): by the
/// window's width, but narrow while the wide layout was measured wider
/// than the room (`wide_min`, with the panes now open).
fn width_for(available: i32, room: i32, wide_min: Option<i32>) -> Width {
    let width = if available < NARROW_BELOW {
        Width::Narrow
    } else if available < WIDE_FROM {
        Width::Medium
    } else {
        Width::Wide
    };
    match wide_min {
        Some(min) if min > room => Width::Narrow,
        _ => width,
    }
}

/// The setting with the volume the speaker button muted (0: none).
const BEFORE_MUTE: &str = "volume-before-mute";

/// The speaker button: mutes, remembering the volume, or brings back the
/// remembered volume (half volume when muted without one, e.g. by the
/// slider). Returns the new volume and what to remember.
fn toggle_mute(volume: f64, unmuted: Option<f64>) -> (f64, Option<f64>) {
    if volume > 0.0 {
        (0.0, Some(volume))
    } else {
        (unmuted.filter(|v| *v > 0.0).unwrap_or(0.5), None)
    }
}

/// Whether the slider's volume is sent on: to a Spotify device always, as
/// `local` isn't the device's, and here only when it's a new one.
fn sends_volume(remote: bool, local: f64, wanted: f64) -> bool {
    remote || (local - wanted).abs() > f64::EPSILON
}

/// Room between the cover and the volume beside it.
const SIDE_VOLUME_GAP: i32 = 12;

/// Where the volume beside the cover goes, in an area `width` × `height`
/// whose cover is the centred square that fits: right of the cover, its
/// bottom on the cover's bottom. None when it doesn't fit there.
fn side_volume_position(width: i32, height: i32, child: (i32, i32)) -> Option<(i32, i32)> {
    let side = width.min(height);
    let x = (width + side) / 2 + SIDE_VOLUME_GAP;
    let y = (height + side) / 2 - child.1;
    (x + child.0 <= width && y >= 0).then_some((x, y))
}

/// Shows or hides one of the two volume controls, keeping its space.
fn set_volume_shown(widget: &gtk::Widget, shown: bool) {
    widget.set_opacity(if shown { 1.0 } else { 0.0 });
    widget.set_can_target(shown);
    widget.set_can_focus(shown);
    widget.update_state(&[gtk::accessible::State::Hidden(!shown)]);
}

/// Which of the controls being hidden (slider, button) has the focus, in
/// it or on it.
fn moved_focus(focus: &gtk::Widget, hidden: &[gtk::Widget; 2]) -> Option<usize> {
    hidden
        .iter()
        .position(|widget| focus == widget || focus.is_ancestor(widget))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Width {
    #[default]
    Wide,
    Medium,
    Narrow,
}

mod imp {
    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(resource = "/io/github/sobakah/Jewelcase/ui/player_view.ui")]
    pub struct PlayerView {
        #[template_child]
        pub breakpoint_bin: TemplateChild<adw::BreakpointBin>,
        #[template_child]
        pub overlay: TemplateChild<gtk::Overlay>,
        #[template_child]
        pub backdrop: TemplateChild<gtk::Picture>,
        #[template_child]
        pub sheen: TemplateChild<DiscSheen>,
        #[template_child]
        pub toolbar: TemplateChild<adw::ToolbarView>,
        #[template_child]
        pub header_track: TemplateChild<gtk::Box>,
        #[template_child]
        pub header_cover: TemplateChild<CoverImage>,
        #[template_child]
        pub header_title: TemplateChild<gtk::Label>,
        #[template_child]
        pub layout_view: TemplateChild<adw::MultiLayoutView>,
        #[template_child]
        pub narrow_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub cover: TemplateChild<CoverImage>,
        #[template_child]
        pub lyrics_view: TemplateChild<LyricsView>,
        #[template_child]
        pub queue_view: TemplateChild<QueueView>,
        #[template_child]
        pub title: TemplateChild<gtk::Label>,
        #[template_child]
        pub spotify_mark: TemplateChild<gtk::Image>,
        #[template_child]
        pub subtitle: TemplateChild<gtk::Label>,
        #[template_child]
        pub position_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub seek: TemplateChild<gtk::Scale>,
        #[template_child]
        pub seek_adjustment: TemplateChild<gtk::Adjustment>,
        #[template_child]
        pub duration_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub play_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub repeat_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub lyrics_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub queue_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub info_popover: TemplateChild<gtk::Popover>,
        #[template_child]
        pub shuffle_options: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub repeat_options: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub info_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub playlist_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub devices_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub shuffle_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub devices_popover: TemplateChild<gtk::Popover>,
        #[template_child]
        pub remote_banner: TemplateChild<adw::Banner>,
        #[template_child]
        pub transport: TemplateChild<gtk::Box>,
        #[template_child]
        pub player_header: TemplateChild<adw::HeaderBar>,
        #[template_child]
        pub pane_row: TemplateChild<gtk::CenterBox>,
        #[template_child]
        pub pane_end: TemplateChild<gtk::Box>,
        #[template_child]
        pub lyrics_content: TemplateChild<adw::ButtonContent>,
        #[template_child]
        pub queue_content: TemplateChild<adw::ButtonContent>,
        #[template_child]
        pub volume_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub volume_adjustment: TemplateChild<gtk::Adjustment>,
        #[template_child]
        pub volume_scale: TemplateChild<gtk::Scale>,
        #[template_child]
        pub row_volume: TemplateChild<gtk::Box>,
        #[template_child]
        pub cover_overlay: TemplateChild<gtk::Overlay>,
        #[template_child]
        pub side_volume: TemplateChild<gtk::Box>,
        #[template_child]
        pub side_volume_scale: TemplateChild<gtk::Scale>,
        #[template_child]
        pub side_volume_button: TemplateChild<gtk::Button>,
        /// The volume is beside the cover, not in the row under it.
        pub volume_beside: Cell<bool>,
        pub width: Cell<Width>,
        /// The window's width (see set_available_width).
        pub available: Cell<i32>,
        /// The window's own width, without its shadow.
        pub window_width: Cell<i32>,
        /// The wide layout's minimum width with these panes open (lyrics,
        /// queue), measured when it didn't fit: narrow while the window
        /// has less room.
        pub too_wide: Cell<Option<(i32, (bool, bool))>>,
        /// Avoids re-entrant toggling while panes are updated.
        pub updating: Cell<bool>,
        /// The lyrics pane was closed for a Spotify song without lyrics and
        /// opens again with the next library song.
        pub lyrics_suspended: Cell<bool>,
        /// A pane opens or closes by itself (not the user's choice, so not
        /// remembered).
        pub pane_auto: Cell<bool>,
        /// What the artist and album links under the title open.
        pub artist_link: Cell<Option<i64>>,
        pub album_link: Cell<Option<i64>>,
        /// The Spotify song shown (not in the library), for its links.
        pub spotify_uri: RefCell<Option<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PlayerView {
        const NAME: &'static str = "JewelcasePlayerView";
        type Type = super::PlayerView;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            CoverImage::ensure_type();
            DiscSheen::ensure_type();
            crate::widgets::Visualizer::ensure_type();
            LyricsView::ensure_type();
            QueueView::ensure_type();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for PlayerView {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().setup();
        }
    }

    // The player lays out its child itself (no layout manager, see setup)
    // to ask for its target width rather than its content's.
    impl WidgetImpl for PlayerView {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.obj().child() else {
                return (0, 0, -1, -1);
            };
            let (min, natural, _, _) = child.measure(orientation, for_size);
            if orientation == gtk::Orientation::Horizontal {
                let target = self.obj().target_width();
                (
                    min,
                    if target > 0 { target.max(min) } else { natural },
                    -1,
                    -1,
                )
            } else {
                (min, natural, -1, -1)
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(child) = self.obj().child() {
                child.allocate(width, height, baseline, None);
            }
        }
    }
    impl BinImpl for PlayerView {}
}

glib::wrapper! {
    pub struct PlayerView(ObjectSubclass<imp::PlayerView>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl PlayerView {
    fn setup(&self) {
        self.set_layout_manager(None::<gtk::LayoutManager>);
        let imp = self.imp();
        let player = JewelcaseApplication::get().player();
        // The overlay sizes itself from the controls, not the backdrop.
        imp.overlay.set_measure_overlay(&*imp.toolbar, true);
        imp.sheen.follow(&imp.cover);
        // Another font or text size: the wide layout's measured minimum
        // (too_wide) no longer holds.
        if let Some(settings) = gtk::Settings::default() {
            for property in ["gtk-font-name", "gtk-xft-dpi"] {
                settings.connect_notify_local(
                    Some(property),
                    glib::clone!(
                        #[weak(rename_to = view)]
                        self,
                        move |_, _| {
                            view.imp().too_wide.set(None);
                            view.choose_width();
                        }
                    ),
                );
            }
        }
        // The artist and album under the title open their pages.
        imp.subtitle.connect_activate_link(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, uri| {
                let imp = view.imp();
                let (action, id) = match uri {
                    "artist" => ("win.show-artist", imp.artist_link.get()),
                    "album" => ("win.show-album", imp.album_link.get()),
                    "spotify-artist" | "spotify-album" => {
                        view.open_spotify_link(uri == "spotify-artist");
                        return glib::Propagation::Stop;
                    }
                    _ => return glib::Propagation::Proceed,
                };
                if let Some(id) = id {
                    let _ = view.activate_action(action, Some(&id.to_variant()));
                }
                glib::Propagation::Stop
            }
        ));

        player.connect_current_track_notify(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |player| view.update_track(player)
        ));
        // Whether Spotify songs have lyrics (LRCLIB) can change any time.
        for key in ["lyrics-lrclib", "online-metadata"] {
            player.settings().connect_changed(
                Some(key),
                glib::clone!(
                    #[weak(rename_to = view)]
                    self,
                    #[weak]
                    player,
                    move |_, _| view.update_track(&player)
                ),
            );
        }
        // The Spotify icon before the title (§9).
        let mark = imp.spotify_mark.get();
        let show_mark = move |player: &Player| mark.set_visible(player.plays_from_spotify());
        show_mark(&player);
        let on_track = show_mark.clone();
        player.connect_current_track_notify(move |player| on_track(player));
        player.connect_remote_device_notify(move |player| show_mark(player));
        player.connect_playing_notify(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |player| update_play_button(&view.imp().play_button, player.playing())
        ));
        player.connect_position_notify(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |player| view.update_position(player)
        ));
        player.connect_duration_notify(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |player| view.update_position(player)
        ));
        player.connect_repeat_notify(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |player| view.update_repeat(player)
        ));
        // A rescan can bring new covers and colors.
        JewelcaseApplication::get().library().connect_local(
            "reloaded",
            false,
            glib::clone!(
                #[weak(rename_to = view)]
                self,
                #[upgrade_or]
                None,
                move |_| {
                    view.update_track(&JewelcaseApplication::get().player());
                    None
                }
            ),
        );
        adw::StyleManager::default().connect_dark_notify(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_| view.update_theme(JewelcaseApplication::get().player().current_track())
        ));

        imp.seek.connect_change_value(glib::clone!(
            #[weak]
            player,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _, value| {
                player.seek(value.max(0.0) as u64);
                glib::Propagation::Proceed
            }
        ));

        super::mini_player::make_end_time_toggle(
            &imp.duration_label,
            glib::clone!(
                #[weak(rename_to = view)]
                self,
                move || view.update_position(&JewelcaseApplication::get().player())
            ),
        );

        super::mini_player::show_shuffle(&imp.shuffle_button);
        imp.shuffle_options
            .set_popover(Some(&super::shuffle_options::shuffle_popover()));
        imp.repeat_options
            .set_popover(Some(&super::shuffle_options::repeat_popover()));

        super::device_popover::setup(
            &imp.devices_button,
            &imp.devices_popover,
            &imp.remote_banner,
        );

        // The current song into a playlist; a device's song is kept as a
        // streamed one for it.
        imp.playlist_button.connect_clicked(|button| {
            let app = JewelcaseApplication::get();
            let id = app
                .player()
                .current_track()
                .and_then(|track| app.spotify().durable_id(&track));
            if let Some(id) = id {
                super::playlist_picker::show(button, vec![id]);
            }
        });
        // Its tooltip names the playlists that have the song, asked when
        // it shows (playlists change meanwhile).
        imp.playlist_button.set_has_tooltip(true);
        imp.playlist_button
            .connect_query_tooltip(|_, _, _, _, tooltip| {
                let app = JewelcaseApplication::get();
                let library = app.library();
                let mut names: Vec<String> = app
                    .player()
                    .current_track()
                    .map(|track| library.playlists_containing(&track))
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|id| library.playlist(id))
                    .map(|p| p.playlist().name.clone())
                    .collect();
                names.sort_by_key(|name| name.to_lowercase());
                let text = if names.is_empty() {
                    gettext("Add to Playlist…")
                } else {
                    // Translators: {} is a list of playlist names.
                    format!(
                        "{}\n{}",
                        gettext("Add to Playlist…"),
                        gettext("Already in {}").replace("{}", &names.join(", "))
                    )
                };
                tooltip.set_text(Some(&text));
                true
            });

        // Song Info: built for the current song whenever it opens.
        imp.info_popover.connect_show(|popover| {
            let player = JewelcaseApplication::get().player();
            let child: gtk::Widget = match player.current_track() {
                Some(track) => super::track_info::grid(&track, true).upcast(),
                None => gtk::Label::new(Some(&gettext("Not Playing"))).upcast(),
            };
            child.set_margin_top(6);
            child.set_margin_bottom(6);
            child.set_margin_start(6);
            child.set_margin_end(6);
            popover.set_child(Some(&child));
        });

        // Volume, shared with MPRIS and the saved setting.
        imp.volume_adjustment.set_value(player.volume());
        self.update_volume_icon(player.volume());
        imp.volume_adjustment.connect_value_changed(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[weak]
            player,
            move |adjustment| {
                let volume = adjustment.value();
                if sends_volume(player.is_remote(), player.volume(), volume) {
                    player.set_volume(volume);
                }
                view.update_volume_icon(volume);
            }
        ));
        // Back from a Spotify device: the volume here again.
        player.connect_remote_device_notify(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |player| {
                if !player.is_remote() {
                    view.imp().volume_adjustment.set_value(player.volume());
                }
            }
        ));
        for button in [&*imp.volume_button, &*imp.side_volume_button] {
            button.connect_clicked(glib::clone!(
                #[weak(rename_to = view)]
                self,
                move |_| {
                    // Saved, so a restart while muted still brings it back.
                    let player = JewelcaseApplication::get().player();
                    let settings = player.settings();
                    let saved = settings.double(BEFORE_MUTE);
                    let adjustment = &view.imp().volume_adjustment;
                    let (volume, unmuted) =
                        toggle_mute(adjustment.value(), (saved > 0.0).then_some(saved));
                    let _ = settings.set_double(BEFORE_MUTE, unmuted.unwrap_or(0.0));
                    adjustment.set_value(volume);
                }
            ));
        }
        self.setup_side_volume();
        player.settings().connect_changed(
            Some("volume"),
            glib::clone!(
                #[weak(rename_to = view)]
                self,
                move |settings, key| {
                    // Not the device's volume.
                    if JewelcaseApplication::get().player().is_remote() {
                        return;
                    }
                    let volume = settings.double(key);
                    let adjustment = &view.imp().volume_adjustment;
                    if (adjustment.value() - volume).abs() > f64::EPSILON {
                        adjustment.set_value(volume);
                    }
                }
            ),
        );

        // The panes as chosen in Preferences, or as they were left.
        let settings = player.settings();
        let open_at_start = |mode: &str, was: &str| match settings.string(mode).as_str() {
            "open" => true,
            "closed" => false,
            _ => settings.boolean(was),
        };
        imp.lyrics_button
            .set_active(open_at_start("lyrics-pane", "lyrics-pane-open"));
        imp.queue_button
            .set_active(open_at_start("queue-pane", "queue-pane-open"));
        for button in [&*imp.lyrics_button, &*imp.queue_button] {
            button.connect_toggled(glib::clone!(
                #[weak(rename_to = view)]
                self,
                move |button| view.pane_toggled(button)
            ));
        }

        self.update_track(&player);
        self.update_repeat(&player);
        self.update_panes();
        update_play_button(&imp.play_button, player.playing());
    }

    /// The window's width (`available`: its surface's, with the shadow;
    /// `window_width`: without), from which the player picks its layout
    /// and its own width (it isn't full width: the main column stays in
    /// the middle, side panes widen it). Deciding from the window, not
    /// from the player's own width, keeps opening panes from changing the
    /// layout class.
    pub fn set_available_width(&self, available: i32, window_width: i32) {
        let imp = self.imp();
        let same = imp.available.replace(available) == available;
        if imp.window_width.replace(window_width) == window_width && same {
            return;
        }
        self.place_pane_buttons(available > 0 && available < TINY_BELOW);
        self.choose_width();
    }

    /// The layout for the window's width; narrow also while the wide one,
    /// with the panes open, doesn't fit: the player (in its sheet, also
    /// while closed) asked the window for more width than it had, and the
    /// window cut off its right side (mini player, panels).
    fn choose_width(&self) {
        let imp = self.imp();
        if imp.available.get() <= 0 {
            // Not shown yet: set_available_width decides.
            return;
        }
        let room = imp.window_width.get() - SIDE_GAP;
        let panes = self.open_panes();
        let known = imp
            .too_wide
            .get()
            .filter(|(_, open)| *open == panes)
            .map(|(min, _)| min);
        let width = width_for(imp.available.get(), room, known);
        if width != imp.width.get() {
            self.set_width(width);
        } else {
            self.queue_resize();
        }
        if width == Width::Narrow || imp.window_width.get() <= 0 {
            return;
        }
        // Measured in the wide layout (just set, the panes as now open).
        let min = self
            .child()
            .map_or(0, |child| child.measure(gtk::Orientation::Horizontal, -1).0);
        if min > room {
            imp.too_wide.set(Some((min, self.open_panes())));
            self.set_width(Width::Narrow);
        }
    }

    /// Which panes are open: (lyrics, queue).
    fn open_panes(&self) -> (bool, bool) {
        let imp = self.imp();
        (imp.lyrics_button.is_active(), imp.queue_button.is_active())
    }

    /// The width the player asks for: the main column plus open panes.
    fn target_width(&self) -> i32 {
        let imp = self.imp();
        let available = imp.available.get();
        if available <= 0 || imp.width.get() == Width::Narrow {
            return available.max(0);
        }
        let main = (available * 6 / 10).clamp(MAIN_MIN, MAIN_MAX);
        let panes = [&*imp.lyrics_button, &*imp.queue_button]
            .iter()
            .filter(|b| b.is_active())
            .count() as i32;
        (main + panes * PANE_WIDTH).min(available - SIDE_GAP)
    }

    fn set_width(&self, width: Width) {
        let imp = self.imp();
        imp.width.set(width);
        // Narrow: icon-only pane buttons and a tighter transport.
        let narrow = width == Width::Narrow;
        imp.lyrics_content.set_label(&if narrow {
            String::new()
        } else {
            gettext("Lyrics")
        });
        imp.queue_content.set_label(&if narrow {
            String::new()
        } else {
            gettext("Queue")
        });
        imp.transport.set_spacing(if narrow { 6 } else { 18 });
        self.update_panes();
    }

    /// The lyrics and queue buttons beside the transport, or (`in_header`)
    /// in the header bar on very narrow windows.
    fn place_pane_buttons(&self, in_header: bool) {
        let imp = self.imp();
        let lyrics = imp.lyrics_button.get();
        let queue = imp.queue_button.get();
        let header = imp.player_header.get();
        let in_header_now = lyrics
            .parent()
            .is_some_and(|p| p != *imp.pane_row.upcast_ref::<gtk::Widget>());
        if in_header == in_header_now {
            return;
        }
        if in_header {
            imp.pane_row.set_start_widget(None::<&gtk::Widget>);
            imp.pane_end.remove(&queue);
            header.pack_start(&lyrics);
            header.pack_end(&queue);
        } else {
            header.remove(&lyrics);
            header.remove(&queue);
            imp.pane_row.set_start_widget(Some(&lyrics));
            imp.pane_end.append(&queue);
        }
    }

    /// Shows or hides the lyrics pane (Ctrl+L).
    pub fn toggle_lyrics(&self) {
        let button = &self.imp().lyrics_button;
        if !button.is_sensitive() {
            return;
        }
        button.set_active(!button.is_active());
    }

    /// Shows or hides the queue pane (Ctrl+U).
    pub fn toggle_queue(&self) {
        let button = &self.imp().queue_button;
        button.set_active(!button.is_active());
    }

    fn pane_toggled(&self, button: &gtk::ToggleButton) {
        let imp = self.imp();
        if imp.updating.get() {
            return;
        }
        // Without room for both, turning one pane on turns the other off.
        if button.is_active() && imp.width.get() != Width::Wide {
            let other = if button == &*imp.lyrics_button {
                &imp.queue_button
            } else {
                &imp.lyrics_button
            };
            imp.updating.set(true);
            other.set_active(false);
            imp.updating.set(false);
            // The queue opened while the lyrics were closed for a song
            // without any: it stays when they could come back.
            if !imp.pane_auto.get() {
                imp.lyrics_suspended.set(false);
            }
        }
        if !imp.pane_auto.get() {
            let player = JewelcaseApplication::get().player();
            let settings = player.settings();
            // Closed only for a song without lyrics: still open.
            let lyrics = imp.lyrics_button.is_active() || imp.lyrics_suspended.get();
            let _ = settings.set_boolean("lyrics-pane-open", lyrics);
            let _ = settings.set_boolean("queue-pane-open", imp.queue_button.is_active());
        }
        self.update_panes();
        // A pane beside the main column may not fit (or, closed, let the
        // wide layout back).
        self.choose_width();
    }

    fn update_panes(&self) {
        let imp = self.imp();
        let (lyrics, queue) = (imp.lyrics_button.is_active(), imp.queue_button.is_active());
        if imp.width.get() == Width::Medium && lyrics && queue {
            // Narrowed from wide with both open: keep the lyrics.
            imp.updating.set(true);
            imp.queue_button.set_active(false);
            imp.updating.set(false);
            return self.update_panes();
        }
        let narrow = imp.width.get() == Width::Narrow;
        imp.layout_view
            .set_layout_name(if narrow { "narrow" } else { "wide" });
        if narrow {
            imp.lyrics_view.set_visible(true);
            imp.queue_view.set_visible(true);
            let page = if queue {
                "queue"
            } else if lyrics {
                "lyrics"
            } else {
                "cover"
            };
            imp.narrow_stack.set_visible_child_name(page);
            imp.header_track.set_visible(page != "cover");
        } else {
            imp.lyrics_view.set_visible(lyrics);
            imp.queue_view.set_visible(queue);
            imp.header_track.set_visible(false);
        }
        self.queue_resize();
    }

    /// The speaker's icon and the slider's percentage for this volume.
    fn update_volume_icon(&self, volume: f64) {
        let imp = self.imp();
        if volume > 0.0 {
            // Changed by hand (or elsewhere) since muting.
            let player = JewelcaseApplication::get().player();
            let settings = player.settings();
            if settings.double(BEFORE_MUTE) > 0.0 {
                let _ = settings.set_double(BEFORE_MUTE, 0.0);
            }
        }
        let icon = if volume <= 0.0 {
            "audio-volume-muted-symbolic"
        } else if volume < 0.34 {
            "audio-volume-low-symbolic"
        } else if volume < 0.67 {
            "audio-volume-medium-symbolic"
        } else {
            "audio-volume-high-symbolic"
        };
        let label = if volume <= 0.0 {
            gettext("Unmute")
        } else {
            gettext("Mute")
        };
        for button in [&*imp.volume_button, &*imp.side_volume_button] {
            button.set_icon_name(icon);
            super::set_accessible_label(button, &label);
        }
        // Translators: {} is the volume in percent.
        let percent = gettext("{}%").replace("{}", &format!("{:.0}", volume * 100.0));
        imp.volume_scale.set_tooltip_text(Some(&percent));
        imp.side_volume_scale.set_tooltip_text(Some(&percent));
    }

    /// The volume beside the cover, placed where the cover is drawn; where
    /// it doesn't fit (or the cover is hidden), the row under the cover
    /// shows it instead. Both keep their space, so switching only redraws.
    fn setup_side_volume(&self) {
        let imp = self.imp();
        imp.side_volume_scale
            .set_adjustment(&*imp.volume_adjustment);
        imp.cover_overlay.connect_get_child_position(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[upgrade_or]
            None,
            move |overlay, child| {
                let (_, width, _, _) = child.measure(gtk::Orientation::Horizontal, -1);
                let (_, height, _, _) = child.measure(gtk::Orientation::Vertical, width);
                let place =
                    side_volume_position(overlay.width(), overlay.height(), (width, height));
                view.show_volume_beside(place.is_some());
                let (x, y) = place.unwrap_or((0, 0));
                Some(gtk::gdk::Rectangle::new(x, y, width, height))
            }
        ));
        imp.cover_overlay.connect_unmap(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_| view.show_volume_beside(false)
        ));
        imp.volume_beside.set(true);
        self.show_volume_beside(false);
    }

    fn show_volume_beside(&self, beside: bool) {
        let imp = self.imp();
        if imp.volume_beside.replace(beside) == beside {
            return;
        }
        // The slider and button that show, then those that hide.
        let side: [gtk::Widget; 2] = [
            imp.side_volume_scale.clone().upcast(),
            imp.side_volume_button.clone().upcast(),
        ];
        let row: [gtk::Widget; 2] = [
            imp.volume_scale.clone().upcast(),
            imp.volume_button.clone().upcast(),
        ];
        let (shown, hidden) = if beside { (side, row) } else { (row, side) };
        let (shown_box, hidden_box) = if beside {
            (
                imp.side_volume.upcast_ref::<gtk::Widget>(),
                imp.row_volume.upcast_ref(),
            )
        } else {
            (
                imp.row_volume.upcast_ref::<gtk::Widget>(),
                imp.side_volume.upcast_ref(),
            )
        };
        set_volume_shown(shown_box, true);
        // Focus doesn't leave a widget that can no longer take it: it
        // moves to its twin, so the keys don't steer a hidden slider.
        let focus = self.root().and_then(|root| root.focus());
        if let Some(index) = focus.and_then(|focus| moved_focus(&focus, &hidden)) {
            shown[index].grab_focus();
        }
        set_volume_shown(hidden_box, false);
    }

    /// "Artist — Album" under the title; both open their page: the
    /// library's for library songs, else Spotify's (looked up when
    /// clicked), or the library artist's page when the artist is there.
    fn set_subtitle(&self, track: &TrackObject) {
        let imp = self.imp();
        let album_id = track.track().album_id;
        let artist_id = album_id.and_then(|id| {
            JewelcaseApplication::get()
                .library()
                .album_artists(id)
                .first()
                .map(|(id, _)| *id)
        });
        imp.album_link.set(album_id);
        imp.artist_link.set(artist_id);
        let spotify_uri = JewelcaseApplication::get()
            .spotify()
            .stand_in_uri(track.id())
            .filter(|uri| uri.starts_with("spotify:track:"));
        let from_spotify = spotify_uri.is_some();
        imp.spotify_uri.replace(spotify_uri);
        let link = |text: &str, uri: &str, linked: bool, tooltip: &str| {
            let text = glib::markup_escape_text(text);
            if linked {
                format!(
                    "<a href=\"{uri}\" title=\"{}\">{text}</a>",
                    glib::markup_escape_text(tooltip)
                )
            } else {
                text.to_string()
            }
        };
        let artist = track.artist().map(|artist| {
            let (uri, linked) = match artist_id {
                Some(_) => ("artist", true),
                None => ("spotify-artist", from_spotify),
            };
            // Translators: tooltip of the artist link in the player.
            link(&artist, uri, linked, &gettext("Go to Artist"))
        });
        let album = track.track().album_title.as_deref().map(|album| {
            let (uri, linked) = match album_id {
                Some(_) => ("album", true),
                None => ("spotify-album", from_spotify),
            };
            // Translators: tooltip of the album link in the player.
            link(album, uri, linked, &gettext("Go to Album"))
        });
        let subtitle = match (artist, album) {
            (Some(artist), Some(album)) => format!("{artist} — {album}"),
            (Some(text), None) | (None, Some(text)) => text,
            (None, None) => String::new(),
        };
        imp.subtitle.set_markup(&subtitle);
    }

    /// The artist or album of a Spotify song was clicked: its page in the
    /// library if the library has it, else on Spotify.
    fn open_spotify_link(&self, artist: bool) {
        if let Some(uri) = self.imp().spotify_uri.borrow().clone() {
            super::open_song_page(uri, artist);
        }
    }

    /// For screenshots: `picker` opens "Add to Playlist…", `history:N` the
    /// menu of a Recently Played song, `history:N:action` runs one of its
    /// actions.
    pub fn open_song_menu(&self, which: &str) {
        let imp = self.imp();
        let mut parts = which.split(':');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("history"), n, action) => imp
                .queue_view
                .open_history_menu(n.and_then(|n| n.parse().ok()).unwrap_or(0), action),
            _ => imp.playlist_button.emit_clicked(),
        }
    }

    fn update_track(&self, player: &Player) {
        let imp = self.imp();
        let track = player.current_track();
        let key = track.as_ref().and_then(|t| t.cover_key());
        imp.cover.set_cover(key);
        imp.header_cover.set_cover(key);
        let backdrop = key.and_then(|k| covers::texture(k, CoverSize::Grid));
        imp.backdrop.set_paintable(backdrop.as_ref());
        match &track {
            Some(track) => {
                imp.title.set_label(&track.title());
                imp.header_title.set_label(&track.title());
                self.set_subtitle(track);
                // Translators: accessible label of the cover; {} is a song title.
                imp.cover
                    .set_label(&gettext("Cover of {}").replace("{}", &track.title()));
            }
            None => {
                imp.title.set_label(&gettext("Not Playing"));
                // The narrow header and the cover's label too: nothing of
                // the last song stays.
                imp.header_title.set_label(&gettext("Not Playing"));
                imp.cover.set_label("");
                imp.spotify_uri.replace(None);
                imp.album_link.set(None);
                imp.artist_link.set(None);
                imp.subtitle.set_text(&gettext("Pick an album to start"));
            }
        }
        imp.playlist_button.set_sensitive(track.is_some());
        // Spotify songs not in the library have lyrics only from LRCLIB
        // (when it's on in Preferences).
        let stand_in =
            track.as_ref().is_some_and(TrackObject::is_stand_in) && !crate::lrclib::enabled();
        imp.lyrics_button.set_sensitive(!stand_in);
        imp.lyrics_button.set_tooltip_text(Some(&if stand_in {
            gettext("No lyrics for songs that aren't in your library")
        } else {
            gettext("Lyrics (Ctrl+L)")
        }));
        imp.pane_auto.set(true);
        if stand_in && imp.lyrics_button.is_active() {
            imp.lyrics_suspended.set(true);
            imp.lyrics_button.set_active(false);
        } else if !stand_in && imp.lyrics_suspended.replace(false) {
            imp.lyrics_button.set_active(true);
        }
        imp.pane_auto.set(false);
        self.update_theme(track);
        self.update_position(player);
    }

    fn update_theme(&self, track: Option<TrackObject>) {
        let color = track
            .as_ref()
            .and_then(|t| t.cover_key())
            .and_then(covers::color);
        theme::apply(color, adw::StyleManager::default().is_dark());
        if color.is_some() {
            self.add_css_class("themed");
        } else {
            self.remove_css_class("themed");
        }
    }

    fn update_position(&self, player: &Player) {
        let imp = self.imp();
        let duration = player.duration();
        imp.seek_adjustment.set_upper(duration.max(1) as f64);
        // No length known (yet): an empty bar that can't be dragged.
        let known = duration > 0;
        imp.seek_adjustment
            .set_value(if known { player.position() as f64 } else { 0.0 });
        imp.seek
            .set_sensitive(known && player.current_track().is_some());
        imp.position_label
            .set_label(&format::duration(player.position()));
        imp.duration_label.set_label(&format::end_time(
            player.position(),
            duration,
            super::mini_player::show_remaining(),
        ));
    }

    fn update_repeat(&self, player: &Player) {
        super::mini_player::update_repeat_button(&self.imp().repeat_button, player);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Between 640 px and the width the main column and an open pane need
    /// (about 880), the wide layout asked the window for more than it had,
    /// and the window cut off the player and the panels on its right.
    #[test]
    fn a_pane_without_room_beside_the_controls_makes_the_player_narrow() {
        assert_eq!(width_for(800, 776, None), Width::Medium);
        // The wide layout with the lyrics pane needs 879 px.
        assert_eq!(width_for(800, 776, Some(879)), Width::Narrow);
        assert_eq!(width_for(1000, 976, Some(879)), Width::Medium);
        assert_eq!(width_for(1500, 1476, Some(879)), Width::Wide);
        assert_eq!(width_for(600, 576, None), Width::Narrow);
    }

    #[test]
    fn the_speaker_mutes_and_brings_the_volume_back() {
        assert_eq!(toggle_mute(0.37, None), (0.0, Some(0.37)));
        assert_eq!(toggle_mute(0.0, Some(0.37)), (0.37, None));
        // Slid down to nothing: unmuting gives half volume.
        assert_eq!(toggle_mute(0.0, None), (0.5, None));
    }

    /// Muted on a Spotify device and back to the volume playback here has:
    /// the device never heard of it and stayed silent.
    #[test]
    fn a_device_is_sent_the_volume_playback_here_has_too() {
        assert!(sends_volume(true, 0.6, 0.6));
        assert!(sends_volume(false, 0.6, 0.0));
        assert!(!sends_volume(false, 0.6, 0.6));
    }

    #[test]
    fn the_volume_goes_beside_the_cover_where_there_is_room() {
        // A wide area: the 500 px cover leaves 150 px each side; the
        // volume sits 12 px right of it, its bottom on the cover's.
        assert_eq!(side_volume_position(800, 500, (34, 160)), Some((662, 340)));
        // A tall, narrow area: the cover takes the whole width.
        assert_eq!(side_volume_position(400, 700, (34, 160)), None);
        // Room for the cover, but not for the volume beside it.
        assert_eq!(side_volume_position(540, 500, (34, 160)), None);
        // A cover lower than the volume.
        assert_eq!(side_volume_position(800, 100, (34, 160)), None);
    }
}
