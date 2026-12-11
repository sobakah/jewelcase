//! A tile in the artist grid: portrait (a rounded square, like album
//! covers) and name (CONCEPT.md §4.1).

use adw::prelude::*;
use gtk::glib;
use gtk::subclass::prelude::*;
use jewelcase_core::library::covers::CoverSize;

use super::CoverImage;
use crate::covers;
use crate::objects::ArtistObject;

mod imp {
    use super::*;

    #[derive(Debug)]
    pub struct ArtistTile {
        pub portrait: CoverImage,
        pub name: gtk::Label,
        /// Under the name in a list: the albums and songs.
        pub details: gtk::Label,
        /// The name (and details), under the portrait or beside it.
        pub text: gtk::Box,
        pub list: std::cell::Cell<bool>,
    }

    impl Default for ArtistTile {
        fn default() -> Self {
            Self {
                portrait: super::super::tile_cover(),
                // Narrow on its own: the portrait decides the tile's width.
                name: gtk::Label::builder()
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .width_chars(1)
                    .max_width_chars(1)
                    .css_classes(["album-title", "artist-name"])
                    .build(),
                details: gtk::Label::builder()
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .width_chars(1)
                    .max_width_chars(1)
                    .visible(false)
                    .css_classes(["dim-label"])
                    .build(),
                text: gtk::Box::new(gtk::Orientation::Vertical, 3),
                list: std::cell::Cell::new(false),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ArtistTile {
        const NAME: &'static str = "JewelcaseArtistTile";
        type Type = super::ArtistTile;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for ArtistTile {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            // The names in full, only when cut off.
            super::super::tooltip_when_cut(&*obj);
            obj.set_orientation(gtk::Orientation::Vertical);
            obj.set_spacing(3);
            // The portrait's size, also in a wider cell.
            obj.set_halign(gtk::Align::Center);
            obj.add_css_class("artist-tile");
            self.portrait
                .set_placeholder_icon("avatar-default-symbolic");
            self.portrait.set_margin_bottom(6);
            obj.append(&self.portrait);
            self.text.append(&self.name);
            self.text.append(&self.details);
            obj.append(&self.text);
        }
    }

    impl WidgetImpl for ArtistTile {}
    impl BoxImpl for ArtistTile {}
}

glib::wrapper! {
    pub struct ArtistTile(ObjectSubclass<imp::ArtistTile>)
        @extends gtk::Widget, gtk::Box,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl ArtistTile {
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// A line of a list: small portrait, the name, albums and songs.
    pub fn new_list() -> Self {
        let tile = Self::new();
        let imp = tile.imp();
        imp.list.set(true);
        imp.details.set_visible(true);
        super::tile_as_list_row(tile.upcast_ref(), &imp.portrait, &imp.text);
        tile
    }

    pub fn bind(&self, artist: &ArtistObject) {
        let imp = self.imp();
        let info = artist.artist();
        imp.name.set_label(&info.name);
        if imp.list.get() {
            imp.details
                .set_label(&artist_details(info.album_count, info.track_count));
        }
        let portrait = info
            .portrait_key
            .as_deref()
            .and_then(|key| covers::portrait(key, CoverSize::Grid));
        imp.portrait.set_texture(portrait.as_ref());
        imp.portrait.set_label(&info.name);
    }
}

/// "3 albums · 42 songs"; only the songs for an artist without albums of
/// their own (on others' albums only).
fn artist_details(albums: u32, songs: u32) -> String {
    let songs = crate::format::song_count(songs);
    if albums == 0 {
        return songs;
    }
    let albums =
        gettextrs::ngettext("{} album", "{} albums", albums).replace("{}", &albums.to_string());
    format!("{albums} · {songs}")
}

impl Default for ArtistTile {
    fn default() -> Self {
        Self::new()
    }
}
