//! A tile in the album grid: cover, album title and album artist, one line
//! each (CONCEPT.md §4.1).

use gettextrs::gettext;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::CoverImage;
use crate::objects::AlbumObject;

mod imp {
    use super::*;

    #[derive(Debug)]
    pub struct AlbumTile {
        pub cover: CoverImage,
        pub title: gtk::Label,
        pub artist: gtk::Label,
        /// The title and artist lines, under the cover or beside it.
        pub text: gtk::Box,
        /// A line of a list (`AlbumTile::new_list`).
        pub list: std::cell::Cell<bool>,
    }

    impl Default for AlbumTile {
        fn default() -> Self {
            let label = |classes: &[&str]| {
                // Narrow on their own: the cover decides the tile's width.
                gtk::Label::builder()
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .width_chars(1)
                    .max_width_chars(1)
                    .css_classes(classes)
                    .build()
            };
            Self {
                cover: super::super::tile_cover(),
                title: label(&["album-title"]),
                artist: label(&["dim-label"]),
                text: gtk::Box::new(gtk::Orientation::Vertical, 3),
                list: std::cell::Cell::new(false),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for AlbumTile {
        const NAME: &'static str = "JewelcaseAlbumTile";
        type Type = super::AlbumTile;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for AlbumTile {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            // The names in full, only when cut off.
            super::super::tooltip_when_cut(&*obj);
            obj.set_orientation(gtk::Orientation::Vertical);
            obj.set_spacing(3);
            // The cover's size, also in a wider cell.
            obj.set_halign(gtk::Align::Center);
            obj.add_css_class("album-tile");
            self.cover.set_margin_bottom(6);
            super::super::album_case(&self.cover);
            obj.append(&self.cover);
            self.text.append(&self.title);
            self.text.append(&self.artist);
            obj.append(&self.text);
        }
    }

    impl WidgetImpl for AlbumTile {}
    impl BoxImpl for AlbumTile {}
}

glib::wrapper! {
    pub struct AlbumTile(ObjectSubclass<imp::AlbumTile>)
        @extends gtk::Widget, gtk::Box,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl AlbumTile {
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// A line of a list: small cover, the title and "artist · year".
    pub fn new_list() -> Self {
        let tile = Self::new();
        let imp = tile.imp();
        imp.list.set(true);
        super::tile_as_list_row(tile.upcast_ref(), &imp.cover, &imp.text);
        tile
    }

    pub fn bind(&self, album: &AlbumObject) {
        let imp = self.imp();
        let info = album.album();
        let mut artist = artist_or_unknown(&info.artist_credit);
        if imp.list.get()
            && let Some(year) = info.year
        {
            artist = format!("{artist} · {year}");
        }
        imp.title.set_label(&info.title);
        imp.artist.set_label(&artist);
        imp.cover.set_cover(info.cover_key.as_deref());
        // Translators: accessible label of an album cover; {} is the album title.
        imp.cover
            .set_label(&gettext("Cover of {}").replace("{}", &info.title));
    }
}

impl Default for AlbumTile {
    fn default() -> Self {
        Self::new()
    }
}

impl AlbumTile {
    /// Cover and title only, for the artist page (CONCEPT.md §4.2).
    pub fn bind_title_only(&self, album: &AlbumObject) {
        self.bind(album);
        self.imp().artist.set_visible(false);
    }
}

pub fn artist_or_unknown(credit: &str) -> String {
    if credit.is_empty() {
        gettext("Unknown Artist")
    } else {
        credit.to_owned()
    }
}
