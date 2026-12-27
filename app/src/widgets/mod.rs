mod album_panel;
mod album_tile;
mod artist_page;
mod artist_tile;
mod cover_backdrop;
mod cover_image;
mod device_popover;
mod disc_sheen;
mod fit_bin;
mod grid_reflow;
mod identify_dialog;
mod list_card;
mod lyrics_view;
mod mini_player;
pub mod nas_folders;
pub mod new_releases;
pub mod panel_resizer;
mod player_view;
mod playlist_cover_dialog;
mod playlist_panel;
pub mod playlist_picker;
mod playlist_tile;
pub mod popular_songs;
mod portrait_dialog;
mod queue_view;
pub mod reorder;
mod search_view;
mod sectioned_grid;
mod shuffle_options;
mod slide_view;
mod song_selection;
mod spotify_tile;
pub mod statistics;
mod track_info;
mod track_row;
mod visualizer;

pub use album_panel::AlbumPanel;
pub use album_tile::AlbumTile;
pub use artist_page::ArtistPage;
pub use artist_tile::ArtistTile;
pub use cover_backdrop::CoverBackdrop;
pub use cover_image::CoverImage;
pub use disc_sheen::DiscSheen;
pub use fit_bin::FitBin;
pub use list_card::ListCard;
pub use lyrics_view::LyricsView;
pub use mini_player::MiniPlayer;
pub use player_view::PlayerView;
pub use playlist_panel::{DEFAULT_SORTS as DEFAULT_PLAYLIST_SORTS, PlaylistPanel};
pub use playlist_tile::PlaylistTile;
pub use popular_songs::{POPULAR_CHOICES, POPULAR_CLICKS};
pub use queue_view::QueueView;
pub use search_view::SearchView;
pub use sectioned_grid::SectionedGrid;
pub use slide_view::SlideView;
pub use spotify_tile::{ShelfItem, ShelfKind, tile_content};
pub use track_row::TrackRow;
pub use visualizer::Visualizer;

thread_local! {
    static TILE_SETTINGS: gtk::gio::Settings =
        gtk::gio::Settings::new(crate::config::APP_ID);
}

/// Focuses `widget` at the next idle once it's in a window: a list row
/// that isn't built (scrolled away) gets its widgets back only when the
/// list lays it out, after an idle would have run.
pub fn focus_when_shown(widget: &impl gtk::glib::object::IsA<gtk::Widget>) {
    use gtk::prelude::*;
    let widget = widget.upcast_ref::<gtk::Widget>().clone();
    let focus = |widget: gtk::Widget| {
        gtk::glib::idle_add_local_once(move || {
            widget.grab_focus();
        });
    };
    if widget.root().is_some() {
        focus(widget);
        return;
    }
    let handler = std::rc::Rc::new(std::cell::Cell::new(None));
    let once = handler.clone();
    let id = widget.connect_notify_local(Some("root"), move |widget, _| {
        if widget.root().is_none() {
            return;
        }
        if let Some(id) = once.take() {
            widget.disconnect(id);
        }
        focus(widget.clone());
    });
    handler.set(Some(id));
}

/// The settings the grids' cover size comes from.
fn tile_settings() -> gtk::gio::Settings {
    TILE_SETTINGS.with(Clone::clone)
}

/// The cover size in the grids (Preferences › Appearance, CONCEPT.md §4.1).
pub fn tile_size() -> i32 {
    use gtk::prelude::*;
    tile_settings().int("tile-size")
}

/// Calls `changed` on `owner` when the cover size in the grids changes,
/// while `owner` lives.
pub fn connect_tile_size<O: gtk::glib::object::IsA<gtk::glib::Object>>(
    owner: &O,
    changed: impl Fn(&O) + 'static,
) {
    use gtk::prelude::*;
    let settings = tile_settings();
    let weak = owner.downgrade();
    let id = settings.connect_changed(Some("tile-size"), move |_, _| {
        if let Some(owner) = weak.upgrade() {
            changed(&owner);
        }
    });
    disconnect_with(owner, &settings, id);
}

/// A grid tile's cover: as large as set in Preferences, never larger (a
/// wider cell leaves room around it), smaller only where the window is
/// too narrow for two columns.
pub fn tile_cover() -> CoverImage {
    use gtk::prelude::*;
    let cover: CoverImage = gtk::glib::Object::builder()
        .property("min-size", 120)
        .property("capped", true)
        .build();
    tile_settings()
        .bind("tile-size", &cover, "natural-size")
        .get()
        .build();
    cover
}

/// A cover's side in the grids shown as lists (pixels).
pub const LIST_COVER: i32 = 48;

/// A grid tile (`tile`: its cover, then `text`, a vertical box of its
/// lines) laid out as a line of a list: a small cover beside the text, as
/// wide as its column (the grids shown as lists, sectioned_grid.rs).
pub fn tile_as_list_row(tile: &gtk::Box, cover: &CoverImage, text: &gtk::Box) {
    use gtk::prelude::*;
    // The cover size in Preferences is the grid's.
    gtk::gio::Settings::unbind(cover, "natural-size");
    cover.set_min_size(LIST_COVER);
    cover.set_natural_size(LIST_COVER);
    cover.set_margin_bottom(0);
    cover.set_valign(gtk::Align::Center);
    cover.add_css_class("list-cover");
    tile.set_orientation(gtk::Orientation::Horizontal);
    tile.set_spacing(12);
    tile.set_halign(gtk::Align::Fill);
    text.set_valign(gtk::Align::Center);
    text.set_hexpand(true);
}

/// An album's cover goes into a jewel case while the hidden extra is on
/// (window.rs).
pub fn album_case(cover: &CoverImage) {
    use gtk::prelude::*;
    tile_settings()
        .bind("jewel-cases", cover, "case")
        .get()
        .build();
}

/// The name an icon-only button is announced by (what its tooltip said
/// before tooltips were kept for less common icons).
pub fn set_accessible_label(widget: &impl gtk::prelude::IsA<gtk::Accessible>, label: &str) {
    use gtk::prelude::AccessibleExtManual;
    widget.update_property(&[gtk::accessible::Property::Label(label)]);
}

/// A tile's tooltip: its texts in full, only while one is cut off ("…").
/// Taken from the labels that can shorten, when asked, so a reused tile
/// needs nothing more.
pub fn tooltip_when_cut(widget: &impl gtk::prelude::IsA<gtk::Widget>) {
    use gtk::prelude::*;
    fn collect(widget: &gtk::Widget, texts: &mut Vec<String>, cut: &mut bool) {
        let mut child = widget.first_child();
        while let Some(current) = child {
            if current.is_visible() {
                match current.downcast_ref::<gtk::Label>() {
                    Some(label) => {
                        if label.ellipsize() != gtk::pango::EllipsizeMode::None
                            && !label.text().is_empty()
                        {
                            *cut |= label.layout().is_ellipsized();
                            texts.push(label.text().to_string());
                        }
                    }
                    None => collect(&current, texts, cut),
                }
            }
            child = current.next_sibling();
        }
    }
    widget.set_has_tooltip(true);
    widget.connect_query_tooltip(|widget, _, _, _, tooltip| {
        let mut texts = Vec::new();
        let mut cut = false;
        collect(widget.upcast_ref(), &mut texts, &mut cut);
        if !cut {
            return false;
        }
        tooltip.set_text(Some(&texts.join(" — ")));
        true
    });
}

/// Disconnects a handler `owner` put on a long-lived `source` (the
/// library, player, settings) once `owner` is gone, so pages and dialogs
/// opened again and again don't leave handlers running for nothing.
pub fn disconnect_with(
    owner: &impl gtk::glib::object::IsA<gtk::glib::Object>,
    source: &impl gtk::glib::object::IsA<gtk::glib::Object>,
    id: gtk::glib::SignalHandlerId,
) {
    use gtk::glib::prelude::*;
    let source = source.clone().upcast::<gtk::glib::Object>();
    let _ = owner.add_weak_ref_notify_local(move || source.disconnect(id));
}

/// A toast whose text is shown as it is: a title like "A & B" isn't
/// markup, and as markup it would show nothing.
pub fn plain_toast(title: &str) -> adw::Toast {
    let toast = adw::Toast::new(title);
    toast.set_use_markup(false);
    toast
}

/// The text of an entry row that was applied, and the row emptied (a
/// password or key is never shown again). Emptied like a user would, the
/// row offers to apply the empty text, which would delete what was just
/// saved.
pub fn take_applied(row: &impl gtk::glib::object::IsA<adw::EntryRow>) -> String {
    use adw::prelude::*;
    let row = row.upcast_ref::<adw::EntryRow>();
    let text = row.text().to_string();
    row.set_show_apply_button(false);
    row.set_text("");
    row.set_show_apply_button(true);
    text
}

/// A song's title and the line under it (the artist), with the Spotify
/// icon before the title for songs that play from Spotify (§9.4): the
/// line under starts under the title, not under the icon (like the mini
/// player), and the icon is in the middle of both lines, like the rest of
/// the row (the number, the buttons).
pub fn song_lines(title: &str, from_spotify: bool, subtitle: Option<&str>) -> gtk::Widget {
    song_lines_with(title, from_spotify, subtitle, None)
}

/// Downloads the covers of streamed songs whose rows show none (any more),
/// and shows them.
pub fn load_song_covers(missing: Vec<(i64, gtk::glib::WeakRef<CoverImage>)>) {
    if missing.is_empty() {
        return;
    }
    gtk::glib::spawn_future_local(async move {
        let app = crate::application::JewelcaseApplication::get();
        let ids: Vec<i64> = missing.iter().map(|(id, _)| *id).collect();
        app.spotify().load_stream_covers(ids.clone()).await;
        let tracks = app.library().tracks(&ids);
        for (id, cover) in missing {
            if let (Some(track), Some(cover)) = (tracks.get(&id), cover.upgrade()) {
                cover.set_cover(track.album_cover_key.as_deref());
            }
        }
    });
}

/// `song_lines` with `after_title` right after the title (the album panel's
/// playlist dot), not at the row's end.
pub fn song_lines_with(
    title: &str,
    from_spotify: bool,
    subtitle: Option<&str>,
    after_title: Option<&gtk::Widget>,
) -> gtk::Widget {
    use gtk::prelude::*;
    let grid = gtk::Grid::builder()
        .column_spacing(6)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    if from_spotify {
        let lines = if subtitle.is_some() { 2 } else { 1 };
        grid.attach(&spotify_icon(), 0, 0, 1, lines);
    }
    let label = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    if let Some(after) = after_title {
        label.set_hexpand(false);
        let line = gtk::Box::builder().spacing(8).hexpand(true).build();
        line.append(&label);
        line.append(after);
        grid.attach(&line, 1, 0, 1, 1);
    } else {
        grid.attach(&label, 1, 0, 1, 1);
    }
    if let Some(subtitle) = subtitle {
        grid.attach(
            &gtk::Label::builder()
                .label(subtitle)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["dim-label", "caption"])
                .build(),
            1,
            1,
            1,
            1,
        );
    }
    grid.upcast()
}

/// The Spotify icon's size in lists and the mini player (pixels). Spotify's
/// guidelines ask for 21 at least; the owner chose a smaller one, in line
/// with the other icons (§9.4).
pub const SPOTIFY_ICON_SIZE: i32 = 16;

/// Spotify's icon for content from Spotify, in the colours Spotify's
/// guidelines ask (data/resources/icons/README.md).
pub fn spotify_logo(tooltip: &str) -> gtk::Image {
    gtk::Image::builder()
        .icon_name("jewelcase-spotify-symbolic")
        .pixel_size(SPOTIFY_ICON_SIZE)
        .valign(gtk::Align::Center)
        .tooltip_text(tooltip)
        .css_classes(["spotify-logo"])
        .build()
}

/// The Spotify icon for songs that play from Spotify.
pub fn spotify_icon() -> gtk::Image {
    spotify_logo(&gettextrs::gettext("Plays from Spotify"))
}

/// The artist or album page of a Spotify song (`uri`): the library's when
/// the library has them, else Spotify's. Spotify is asked which they are.
pub fn open_song_page(uri: String, artist: bool) {
    use gettextrs::gettext;
    use gtk::prelude::*;

    use crate::application::JewelcaseApplication;
    use crate::window::JewelcaseWindow;

    gtk::glib::spawn_future_local(async move {
        let app = JewelcaseApplication::get();
        let spotify = app.spotify();
        let unanswered = || {
            app.library()
                .emit_by_name::<()>("message", &[&gettext("Spotify can’t be asked right now")]);
        };
        let Some(links) = spotify.track_links(&uri).await else {
            return unanswered();
        };
        let Some(window) = app.active_window().and_downcast::<JewelcaseWindow>() else {
            return;
        };
        if artist {
            let Some((id, name)) = links.artists.first() else {
                return;
            };
            match app.library().artist_for_spotify(id, name) {
                Some(local) => {
                    let _ = WidgetExt::activate_action(
                        &window,
                        "win.show-artist",
                        Some(&local.to_variant()),
                    );
                }
                None => window.show_spotify_artist(id),
            }
            return;
        }
        let Some(album_id) = links.album_id else {
            return;
        };
        let Some(album) = spotify.album_by_id(&album_id).await else {
            return unanswered();
        };
        match app.library().local_album_for(&album) {
            Some(local) => {
                let _ = WidgetExt::activate_action(
                    &window,
                    "win.show-album",
                    Some(&local.album().id.to_variant()),
                );
            }
            None => window.show_spotify_album(&album),
        }
    });
}

#[cfg(test)]
mod tests {
    /// The panels and the player have no ×: a header bar that hides the
    /// title buttons on the right hides them on the left too, where a
    /// button layout such as `close:` puts the ×.
    #[test]
    fn no_close_button_on_either_side() {
        let ui = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../data/resources/ui");
        let mut one_sided = Vec::new();
        for entry in std::fs::read_dir(&ui).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "blp") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let start = text.matches("show-start-title-buttons: false;").count();
            let end = text.matches("show-end-title-buttons: false;").count();
            if start != end {
                one_sided.push(path.file_name().unwrap().to_string_lossy().into_owned());
            }
        }
        assert!(
            one_sided.is_empty(),
            "one side's title buttons hidden: {one_sided:?}"
        );
    }

    /// The mini player's visualizer is centred between the song and the
    /// controls: the song's box doesn't take half the free space (its
    /// title expands, which GTK passes on to the box unless it says no).
    #[test]
    fn the_mini_players_song_leaves_the_space_to_the_visualizer() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../data/resources/ui/mini_player.blp");
        let text = std::fs::read_to_string(path).unwrap();
        let start = text.find("Gtk.Box text_box {").expect("the song's box");
        // Its own properties, before its first child.
        let own = &text[start..];
        let own = &own[..own.find("Gtk.Grid").expect("its grid")];
        assert!(own.contains("hexpand: false;"), "text_box expands");
        let title = &text[text.find("Gtk.Label title {").expect("the title")..];
        assert!(
            title[..title.find('}').unwrap()].contains("hexpand: true;"),
            "the title no longer expands: is this test still needed?"
        );
    }

    /// A playlist's search field is in the list's first row, which isn't
    /// built while it's scrolled away: focusing it in an idle did nothing
    /// then (no window yet), and typed text went nowhere.
    #[test]
    fn a_widget_is_focused_once_it_is_in_a_window() {
        use gtk::prelude::*;
        crate::gtk_test::run(|| {
            let window = gtk::Window::new();
            let entry = gtk::Entry::new();
            super::focus_when_shown(&entry);
            let context = gtk::glib::MainContext::default();
            while context.iteration(false) {}
            assert!(gtk::prelude::RootExt::focus(&window).is_none());
            window.set_child(Some(&entry));
            while context.iteration(false) {}
            // An entry's focus is in its text.
            assert!(gtk::prelude::RootExt::focus(&window).is_some_and(|f| f.is_ancestor(&entry)));
        });
    }

    /// A Spotify song with an artist line: the icon is in the middle of
    /// both lines, like the number and the buttons (it sat on the title's
    /// line, higher than the rest of the row).
    #[test]
    fn the_spotify_icon_is_beside_both_lines() {
        use gtk::prelude::*;
        crate::gtk_test::run(|| {
            let two = super::song_lines("Song", true, Some("Artist, Guest"))
                .downcast::<gtk::Grid>()
                .expect("a grid");
            assert!(two.child_at(0, 1).is_some_and(|c| c.is::<gtk::Image>()));
            let one = super::song_lines("Song", true, None)
                .downcast::<gtk::Grid>()
                .expect("a grid");
            assert!(one.child_at(0, 0).is_some_and(|c| c.is::<gtk::Image>()));
            assert!(one.child_at(0, 1).is_none());
        });
    }

    /// A tile as a list's line: the small cover beside its text, which
    /// takes the column's width (the tiles' own settings aren't there in
    /// tests: a plain box and cover).
    #[test]
    fn a_tile_as_a_list_line_has_a_small_cover_beside_its_text() {
        use gtk::prelude::*;
        crate::gtk_test::run(|| {
            let cover: super::CoverImage = gtk::glib::Object::builder()
                .property("min-size", 120)
                .property("natural-size", 160)
                .build();
            let text = gtk::Box::new(gtk::Orientation::Vertical, 3);
            let tile = gtk::Box::new(gtk::Orientation::Vertical, 3);
            tile.append(&cover);
            tile.append(&text);
            super::tile_as_list_row(&tile, &cover, &text);
            assert_eq!(tile.orientation(), gtk::Orientation::Horizontal);
            assert_eq!(
                cover.measure(gtk::Orientation::Horizontal, -1),
                (super::LIST_COVER, super::LIST_COVER, -1, -1)
            );
            assert!(text.hexpands());
            assert_eq!(tile.halign(), gtk::Align::Fill);
        });
    }

    /// The playlist dot follows the title, not the row's end: the title
    /// doesn't take the line's spare width.
    #[test]
    fn a_widget_after_the_title_sits_beside_it() {
        use gtk::prelude::*;
        crate::gtk_test::run(|| {
            let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            let lines =
                super::song_lines_with("Song", false, Some("Artist"), Some(dot.upcast_ref()))
                    .downcast::<gtk::Grid>()
                    .expect("a grid");
            let line = lines.child_at(1, 0).expect("the title's line");
            let title = line.first_child().expect("the title");
            assert!(title.is::<gtk::Label>() && !title.hexpands());
            assert_eq!(title.next_sibling().as_ref(), Some(dot.upcast_ref()));
            assert!(line.hexpands());
        });
    }

    /// Enter twice in a password row: the second one applied the emptied
    /// row, which deleted the password just saved.
    #[test]
    fn a_password_is_applied_once() {
        use adw::prelude::*;
        crate::gtk_test::run(|| {
            let row = adw::PasswordEntryRow::builder()
                .show_apply_button(true)
                .build();
            let applied = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            row.connect_apply({
                let applied = applied.clone();
                move |row| applied.borrow_mut().push(super::take_applied(row))
            });
            let window = gtk::Window::builder().child(&row).build();
            row.grab_focus();
            row.set_text(" secret ");
            let entry = row.delegate().expect("the row's text");
            for _ in 0..2 {
                entry.emit_by_name::<()>("activate", &[]);
            }
            assert_eq!(*applied.borrow(), [" secret "]);
            assert_eq!(row.text(), "");
            window.destroy();
        });
    }

    #[test]
    fn a_title_with_an_ampersand_shows_in_a_toast() {
        use adw::prelude::*;
        crate::gtk_test::run(|| {
            fn labels(widget: &gtk::Widget, found: &mut Vec<String>) {
                if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                    found.push(label.text().to_string());
                }
                let mut child = widget.first_child();
                while let Some(widget) = child {
                    labels(&widget, found);
                    child = widget.next_sibling();
                }
            }
            let overlay = adw::ToastOverlay::new();
            overlay.add_toast(super::plain_toast("New album: A & B"));
            let mut found = Vec::new();
            labels(overlay.upcast_ref(), &mut found);
            assert!(found.contains(&"New album: A & B".into()), "{found:?}");
        });
    }
}
