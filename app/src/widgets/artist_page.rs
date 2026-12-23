//! An artist's page (CONCEPT.md §4.2): portrait, counts, Play all, links,
//! a short bio, and the albums grouped by release type, plus
//! Collaborations and "Appears on".

use std::cell::{Cell, RefCell};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::{gio, glib};
use jewelcase_core::db::Album;
use jewelcase_core::library::artists::AlbumRole;
use jewelcase_core::library::covers::CoverSize;
use jewelcase_core::library::titles::ReleaseType;

use super::{AlbumPanel, AlbumTile, CoverBackdrop, CoverImage};
use crate::application::JewelcaseApplication;
use crate::objects::{AlbumObject, ArtistObject, TrackObject};
use crate::{covers, format};

/// The room between album tiles on artist pages.
const TILE_SPACING: i32 = 18;

/// The blurred portrait behind the top of the page: its height.
const ARTIST_BACKDROP_HEIGHT: f32 = 380.0;

mod imp {
    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(resource = "/io/github/sobakah/Jewelcase/ui/artist_page.ui")]
    pub struct ArtistPage {
        #[template_child]
        pub identify_banner: TemplateChild<adw::Banner>,
        #[template_child]
        pub split_view: TemplateChild<crate::widgets::SlideView>,
        #[template_child]
        pub portrait_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub portrait: TemplateChild<CoverImage>,
        #[template_child]
        pub backdrop: TemplateChild<CoverBackdrop>,
        #[template_child]
        pub name: TemplateChild<gtk::Label>,
        #[template_child]
        pub latin_name: TemplateChild<gtk::Label>,
        #[template_child]
        pub counts: TemplateChild<gtk::Label>,
        #[template_child]
        pub links: TemplateChild<adw::WrapBox>,
        #[template_child]
        pub link_row: TemplateChild<adw::WrapBox>,
        #[template_child]
        pub follow_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub bio_box: TemplateChild<gtk::Box>,
        #[template_child]
        pub bio: TemplateChild<gtk::Label>,
        #[template_child]
        pub bio_toggle: TemplateChild<gtk::Button>,
        #[template_child]
        pub sections: TemplateChild<gtk::Box>,
        #[template_child]
        pub album_panel: TemplateChild<AlbumPanel>,
        #[template_child]
        pub actions: TemplateChild<adw::WrapBox>,
        /// A page for an artist only on Spotify (§9.8).
        pub spotify_id: RefCell<Option<String>>,
        /// The artist on Spotify, for following: (Spotify ID, name).
        pub follow: RefCell<Option<(String, String)>>,
        /// Counts fills of the sections; an older "On Spotify" answer is
        /// dropped.
        pub generation: Cell<u64>,
        /// What the next look at Spotify asks it for: the releases read
        /// in the last week, anew (Refresh), or all of them (Show All).
        pub ask_spotify: Cell<crate::spotify::Ask>,

        pub artist_id: Cell<i64>,
        pub artist: RefCell<Option<ArtistObject>>,
        /// The artist's own albums in page order, for Play All.
        pub own_albums: RefCell<Vec<AlbumObject>>,
        /// The album grids, which share one column count.
        pub flows: RefCell<Vec<gtk::FlowBox>>,
        pub columns: Cell<u32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ArtistPage {
        const NAME: &'static str = "JewelcaseArtistPage";
        type Type = super::ArtistPage;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            AlbumPanel::ensure_type();
            CoverImage::ensure_type();
            CoverBackdrop::ensure_type();
            crate::widgets::SlideView::ensure_type();
            klass.bind_template();
            klass.install_action("artist.close", None, |page, _, _| {
                page.emit_by_name::<()>("close", &[]);
            });
            klass.install_action("artist.play", None, |page, _, _| page.play_all(false));
            klass.install_action("artist.shuffle", None, |page, _, _| page.play_all(true));
            klass.install_action("artist.toggle-follow", None, |page, _, _| {
                page.toggle_follow()
            });
            klass.install_action_async("artist.choose-image", None, |page, _, _| async move {
                page.choose_image().await;
            });
            klass.install_action("artist.choose-online", None, |page, _, _| {
                super::super::portrait_dialog::show(page, page.imp().artist_id.get());
            });
            klass.install_action("artist.reset-portrait", None, |page, _, _| {
                JewelcaseApplication::get()
                    .library()
                    .choose_portrait(page.imp().artist_id.get(), None);
            });
            klass.install_action("artist.identify", None, |page, _, _| {
                if let Some(artist) = page.imp().artist.borrow().clone() {
                    super::super::identify_dialog::show(page, &artist);
                }
            });
            klass.install_action("artist.edit-tags", None, |page, _, _| {
                // All tracks of the artist's own albums, e.g. to set
                // ALBUMARTISTS for a real split (§3.3, §10.3).
                let library = JewelcaseApplication::get().library();
                let files: Vec<std::path::PathBuf> = library
                    .artist_albums(page.artist_id())
                    .iter()
                    .filter(|(_, role)| *role == AlbumRole::Credit)
                    .flat_map(|(album, _)| library.album_tracks(album.id))
                    .map(|t| t.track().record.path.clone())
                    .collect();
                JewelcaseApplication::get().tools().edit_tags(files);
            });
            // Spotify's releases asked for anew (only those: a library
            // artist's online lookup isn't repeated).
            klass.install_action("artist.refresh-spotify", None, |page, _, _| {
                page.ask_spotify(crate::spotify::Ask::Again);
            });
            // The releases after the first page (an artist page reads only
            // that: Spotify allows few requests about artists a day).
            klass.install_action("artist.all-releases", None, |page, _, _| {
                page.ask_spotify(crate::spotify::Ask::All);
            });
            klass.install_action("artist.lookup", None, |page, _, _| {
                JewelcaseApplication::get()
                    .library()
                    .lookup_again(page.imp().artist_id.get(), None);
            });
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for ArtistPage {
        fn signals() -> &'static [glib::subclass::Signal] {
            static SIGNALS: std::sync::OnceLock<Vec<glib::subclass::Signal>> =
                std::sync::OnceLock::new();
            SIGNALS.get_or_init(|| vec![glib::subclass::Signal::builder("close").build()])
        }

        fn constructed(&self) {
            self.parent_constructed();
            self.backdrop.follow(&self.portrait);
            // The page is wide: a lower band of color.
            self.backdrop.set_max_height(ARTIST_BACKDROP_HEIGHT);
            let obj = self.obj();
            super::super::connect_tile_size(&*obj, |page| page.queue_resize());
            self.portrait
                .set_placeholder_icon("avatar-default-symbolic");
            obj.set_layout_manager(None::<gtk::LayoutManager>);
            let library = JewelcaseApplication::get().library();
            let changed = library.connect_local(
                "artist-changed",
                false,
                glib::clone!(
                    #[weak]
                    obj,
                    #[upgrade_or]
                    None,
                    move |values| {
                        let id = values[1].get::<i64>().ok()?;
                        if id == -1 || id == obj.imp().artist_id.get() {
                            obj.refresh_header();
                        }
                        None
                    }
                ),
            );
            let reloaded = library.connect_local(
                "reloaded",
                false,
                glib::clone!(
                    #[weak]
                    obj,
                    #[upgrade_or]
                    None,
                    move |_| {
                        obj.refresh();
                        obj.refresh_album_panel();
                        None
                    }
                ),
            );
            crate::widgets::disconnect_with(&*obj, &library, changed);
            crate::widgets::disconnect_with(&*obj, &library, reloaded);
            // Connected or not: the "On Spotify" part comes or goes.
            let spotify = JewelcaseApplication::get().spotify();
            let status = spotify.connect_status_notify(glib::clone!(
                #[weak]
                obj,
                move |spotify| {
                    obj.update_follow_button();
                    obj.check_followed();
                    if obj.spotify_artist_id().is_none() {
                        obj.fill_sections();
                    } else if spotify.is_connected() {
                        // It may have been opened before the login.
                        obj.refresh_spotify();
                    }
                }
            ));
            crate::widgets::disconnect_with(&*obj, &spotify, status);
            // The Popular section follows its setting at once.
            let settings = gtk::gio::Settings::new(crate::config::APP_ID);
            let popular = settings.connect_changed(
                Some("popular-songs"),
                glib::clone!(
                    #[weak]
                    obj,
                    move |_, _| {
                        if obj.spotify_artist_id().is_some() {
                            obj.refresh_spotify();
                        } else if obj.imp().artist.borrow().is_some() {
                            obj.fill_sections();
                        }
                    }
                ),
            );
            crate::widgets::disconnect_with(&*obj, &settings, popular);
            let followed = spotify.connect_local(
                "library-changed",
                false,
                glib::clone!(
                    #[weak]
                    obj,
                    #[upgrade_or]
                    None,
                    move |_| {
                        obj.update_follow_button();
                        None
                    }
                ),
            );
            crate::widgets::disconnect_with(&*obj, &spotify, followed);
            self.album_panel.connect_local(
                "close",
                false,
                glib::clone!(
                    #[weak]
                    obj,
                    #[upgrade_or]
                    None,
                    move |_| {
                        obj.imp().split_view.set_show_sidebar(false);
                        None
                    }
                ),
            );
            self.bio_toggle.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |button| {
                    let bio = &obj.imp().bio;
                    let collapsed = bio.lines() > 0;
                    bio.set_lines(if collapsed { -1 } else { 2 });
                    bio.set_ellipsize(if collapsed {
                        gtk::pango::EllipsizeMode::None
                    } else {
                        gtk::pango::EllipsizeMode::End
                    });
                    button.set_label(&if collapsed {
                        gettext("Less")
                    } else {
                        gettext("More")
                    });
                }
            ));
        }
    }

    // The page lays out its child itself (no layout manager, see
    // constructed()) to learn its width.
    impl WidgetImpl for ArtistPage {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            self.obj()
                .child()
                .map_or(gtk::SizeRequestMode::ConstantSize, |c| c.request_mode())
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            self.obj()
                .child()
                .map_or((0, 0, -1, -1), |c| c.measure(orientation, for_size))
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(child) = self.obj().child() {
                child.allocate(width, height, baseline, None);
            }
            // The cover size set in Preferences in every section: as many
            // columns as fit (the flow boxes are only as wide as their
            // tiles, at the start).
            let available = self.sections.width();
            if available <= 0 {
                return;
            }
            let column = super::super::tile_size() + TILE_SPACING;
            let columns = ((available + TILE_SPACING) / column).clamp(1, 40) as u32;
            if self.columns.replace(columns) != columns {
                let obj = self.obj().downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(obj) = obj.upgrade() {
                        obj.apply_columns();
                    }
                });
            }
        }
    }
    impl BinImpl for ArtistPage {}
}

glib::wrapper! {
    pub struct ArtistPage(ObjectSubclass<imp::ArtistPage>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ArtistPage {
    pub fn new(artist_id: i64) -> Self {
        let page: Self = glib::Object::new();
        page.imp().artist_id.set(artist_id);
        page.refresh();
        page
    }

    /// A page for an artist on Spotify that isn't in the library (§9.8):
    /// their albums, EPs and singles there.
    pub fn new_spotify(spotify_id: &str) -> Self {
        let page: Self = glib::Object::new();
        let imp = page.imp();
        imp.spotify_id.replace(Some(spotify_id.to_owned()));
        imp.actions.set_visible(false);
        imp.bio_box.set_visible(false);
        imp.identify_banner.set_revealed(false);
        imp.latin_name.set_visible(false);
        // Nothing of the library's to change or play: the page is
        // Spotify's (the picture too). The actions go, the picture button
        // stays (without its menu it would be dimmed) but takes no input.
        for action in [
            "artist.play",
            "artist.shuffle",
            "artist.choose-image",
            "artist.choose-online",
            "artist.reset-portrait",
            "artist.identify",
            "artist.edit-tags",
            "artist.lookup",
        ] {
            page.action_set_enabled(action, false);
        }
        imp.portrait_button.set_can_target(false);
        imp.portrait_button.set_can_focus(false);
        page.refresh();
        page
    }

    pub fn artist_id(&self) -> i64 {
        self.imp().artist_id.get()
    }

    pub fn spotify_artist_id(&self) -> Option<String> {
        self.imp().spotify_id.borrow().clone()
    }

    /// Development aid (screenshots): opens the first album on the page.
    pub fn open_first_album(&self) {
        let first = self.imp().flows.borrow().first().cloned();
        if let Some(child) = first.and_then(|flow| flow.child_at_index(0)) {
            child.activate();
        }
    }

    /// The page with its album panel.
    pub fn split_view(&self) -> crate::widgets::SlideView {
        self.imp().split_view.get()
    }

    fn refresh(&self) {
        if self.spotify_artist_id().is_some() {
            self.refresh_spotify();
            return;
        }
        let library = JewelcaseApplication::get().library();
        let Some(artist) = library.artist(self.artist_id()) else {
            // The artist left the library; the window pops the page.
            return;
        };
        library.request_lookup_now(&artist);
        self.imp().artist.replace(Some(artist));
        self.refresh_header();
        self.fill_sections();
    }

    fn refresh_header(&self) {
        let imp = self.imp();
        let library = JewelcaseApplication::get().library();
        let Some(artist) = library.artist(self.artist_id()) else {
            return;
        };
        let info = artist.artist();
        imp.name.set_label(&info.name);
        let latin = library.aliases().latin_name(&info.name);
        imp.latin_name.set_visible(latin.is_some());
        imp.latin_name
            .set_label(latin.as_deref().unwrap_or_default());
        let portrait = info
            .portrait_key
            .as_deref()
            .and_then(|key| covers::portrait(key, CoverSize::Panel));
        imp.portrait.set_texture(portrait.as_ref());
        imp.portrait.set_label(&info.name);
        // Commons images need their attribution (CONCEPT.md §8).
        let attribution = info
            .meta
            .custom_portrait_key
            .is_none()
            .then(|| info.meta.portrait_attribution.clone())
            .flatten();
        let tooltip = match attribution {
            Some(attribution) => format!("{}\n{attribution}", gettext("Change Image")),
            None => gettext("Change Image"),
        };
        imp.portrait_button.set_tooltip_text(Some(&tooltip));

        imp.counts.set_label(&format!(
            "{} · {}",
            ngettext("{} album", "{} albums", info.album_count)
                .replace("{}", &info.album_count.to_string()),
            format::song_count(info.track_count)
        ));

        let bio = info.meta.bio.clone().filter(|_| library.online_enabled());
        imp.bio_box.set_visible(bio.is_some());
        imp.bio.set_label(bio.as_deref().unwrap_or_default());

        self.fill_links(&artist);
        let state = info.meta.lookup_state.as_deref();
        let unclear = library.online_enabled() && matches!(state, Some("ambiguous" | "not-found"));
        imp.identify_banner.set_title(&match state {
            Some("ambiguous") => {
                // Translators: {} is an artist name.
                gettext("Several artists are called “{}”").replace("{}", &info.name)
            }
            _ => gettext("This artist wasn't found online"),
        });
        imp.identify_banner.set_revealed(unclear);
        imp.artist.replace(Some(artist));
    }

    fn fill_links(&self, artist: &ArtistObject) {
        let imp = self.imp();
        while let Some(child) = imp.links.first_child() {
            imp.links.remove(&child);
        }
        let info = artist.artist();
        let meta = &info.meta;
        let mut links: Vec<(String, String)> = Vec::new();
        if JewelcaseApplication::get().library().online_enabled() {
            if let Some(id) = &meta.spotify_id {
                links.push((gettext("Spotify"), spotify_uri(id)));
            }
            if let Some(url) = &meta.wikipedia_url {
                links.push((gettext("Wikipedia"), url.clone()));
            }
            if let Some(mbid) = &info.mbid {
                links.push((
                    gettext("MusicBrainz"),
                    format!("https://musicbrainz.org/artist/{mbid}"),
                ));
            }
            if let Some(url) = &meta.website {
                links.push((gettext("Website"), url.clone()));
            }
        }
        imp.links.set_visible(!links.is_empty());
        for (label, uri) in links {
            let button = gtk::Button::builder()
                .label(&label)
                .tooltip_text(&uri)
                .css_classes(["pill", "small"])
                .build();
            // (Headless tests open nothing.)
            button.connect_clicked(move |_| crate::spotify::open_in_browser(&uri));
            imp.links.append(&button);
        }
        self.update_link_row();
    }

    /// The links' row shows while it has something.
    fn update_link_row(&self) {
        let imp = self.imp();
        // Their own visibility (is_visible() also asks the row itself).
        imp.link_row
            .set_visible(imp.links.get_visible() || imp.follow_button.get_visible());
    }

    /// Jewelcase knows the artist on Spotify: they can be followed.
    fn set_follow(&self, spotify_id: &str, name: &str) {
        self.imp()
            .follow
            .replace(Some((spotify_id.to_owned(), name.to_owned())));
        self.update_follow_button();
        self.check_followed();
    }

    /// Spotify's own answer (the Spotify app may have changed it).
    fn check_followed(&self) {
        let spotify = JewelcaseApplication::get().spotify();
        if let Some(item) = self.library_item().filter(|_| spotify.is_connected()) {
            glib::spawn_future_local(async move { spotify.check_in_library(item).await });
        }
    }

    fn library_item(&self) -> Option<crate::spotify::LibraryItem> {
        let (id, name) = self.imp().follow.borrow().clone()?;
        Some(crate::spotify::LibraryItem::Artist { id, name })
    }

    fn update_follow_button(&self) {
        let imp = self.imp();
        let spotify = JewelcaseApplication::get().spotify();
        match self.library_item().filter(|_| spotify.is_connected()) {
            Some(item) => {
                let followed = spotify.in_library(&item);
                imp.follow_button.set_label(&if followed {
                    gettext("Following")
                } else {
                    gettext("Follow")
                });
                imp.follow_button.set_tooltip_text(Some(&if followed {
                    gettext("Unfollow on Spotify")
                } else {
                    gettext("Follow on Spotify")
                }));
                // Waiting for Spotify's answer.
                self.action_set_enabled("artist.toggle-follow", !spotify.library_pending(&item));
                imp.follow_button.set_visible(true);
            }
            None => imp.follow_button.set_visible(false),
        }
        self.update_link_row();
    }

    fn toggle_follow(&self) {
        let Some(item) = self.library_item() else {
            return;
        };
        let spotify = JewelcaseApplication::get().spotify();
        if spotify.library_pending(&item) {
            return;
        }
        let followed = spotify.in_library(&item);
        glib::spawn_future_local(
            async move { spotify.set_in_library(item, !followed, true).await },
        );
    }

    fn fill_sections(&self) {
        let imp = self.imp();
        while let Some(child) = imp.sections.first_child() {
            imp.sections.remove(&child);
        }
        imp.flows.borrow_mut().clear();
        let library = JewelcaseApplication::get().library();
        let albums = library.artist_albums(self.artist_id());

        let pick = |filter: &dyn Fn(&Album, AlbumRole) -> bool| -> Vec<AlbumObject> {
            let mut groups: Vec<AlbumObject> = Vec::new();
            for (album, role) in &albums {
                if !filter(album, *role) {
                    continue;
                }
                if let Some(group) = library.album_group(album.id)
                    && !groups.iter().any(|g| g.group_key() == group.group_key())
                {
                    groups.push(group);
                }
            }
            groups
        };
        let own = |a: &Album, r: AlbumRole| r == AlbumRole::Credit && !a.soundtrack;
        let full = pick(&|a, r| own(a, r) && a.release_type == ReleaseType::Album);
        let short = pick(&|a, r| own(a, r) && a.release_type != ReleaseType::Album);
        let soundtracks = pick(&|a, r| r == AlbumRole::Credit && a.soundtrack);
        let collaborations = pick(&|_, r| r == AlbumRole::Collaboration);

        if let Some(artist) = imp.artist.borrow().clone() {
            let info = artist.artist();
            let popular = super::popular_songs::Artist {
                id: Some(self.artist_id()),
                name: info.name.clone(),
                deezer_key: super::popular_songs::Artist::deezer_key(
                    info.meta.spotify_id.as_deref(),
                    &info.name,
                ),
                titles: albums
                    .iter()
                    .map(|(album, _)| album.title.clone())
                    .collect(),
            };
            if let Some(section) = super::popular_songs::section(popular) {
                imp.sections.append(&section);
            }
        }
        self.add_album_section(&gettext("Albums"), &full);
        self.add_album_section(&gettext("EPs & Singles"), &short);
        self.add_album_section(&gettext("Soundtracks"), &soundtracks);
        self.add_album_section(&gettext("Collaborations"), &collaborations);
        self.add_appears_on(&library.appears_on(self.artist_id()));

        let mut own_albums = full;
        own_albums.extend(short);
        own_albums.extend(soundtracks);
        imp.own_albums.replace(own_albums);
        self.fill_on_spotify();
    }

    /// The header and releases of a Spotify artist's page.
    fn refresh_spotify(&self) {
        let Some(id) = self.spotify_artist_id() else {
            return;
        };
        let generation = self.next_generation();
        let ask = self.imp().ask_spotify.take();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                let spotify = JewelcaseApplication::get().spotify();
                let artist = spotify.spotify_artist(&id).await;
                if let Some(artist) = &artist {
                    page.show_spotify_header(artist);
                }
                let discography = spotify.discography(&id, ask).await;
                if page.imp().generation.get() != generation {
                    return;
                }
                page.clear_sections();
                // Your streamed songs of theirs, and Deezer's (not
                // Spotify's: it has no top tracks for apps like this).
                if let Some(artist) = &artist {
                    let titles = match &discography {
                        Ok(d) => d.albums.iter().map(|a| a.name.clone()).collect(),
                        Err(_) => Vec::new(),
                    };
                    let popular = super::popular_songs::Artist {
                        id: None,
                        name: artist.name.clone(),
                        deezer_key: artist.spotify_id.clone(),
                        titles,
                    };
                    if let Some(section) = super::popular_songs::section(popular) {
                        page.imp().sections.append(&section);
                    }
                }
                let discography = match discography {
                    Ok(discography) => discography,
                    Err(why) => {
                        page.add_spotify_problem(&why);
                        return;
                    }
                };
                page.imp()
                    .sections
                    .append(&page.freshness(&discography, ask));
                if discography.albums.is_empty() {
                    page.add_note(&gettext("No albums, EPs or singles on Spotify"));
                }
                page.add_spotify_sections(&discography.albums, None);
                page.add_show_all(discography.total, true);
            }
        ));
    }

    fn show_spotify_header(&self, artist: &jewelcase_core::db::SpotifyArtist) {
        let imp = self.imp();
        imp.name.set_label(&artist.name);
        imp.counts.set_label(&if artist.genres.is_empty() {
            gettext("On Spotify")
        } else {
            format!(
                "{} · {}",
                gettext("On Spotify"),
                artist
                    .genres
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        });
        imp.portrait.set_label(&artist.name);
        imp.portrait.set_cover(artist.cover_key().as_deref());
        let id = artist.spotify_id.clone();
        while let Some(child) = imp.links.first_child() {
            imp.links.remove(&child);
        }
        // Like a library artist's links.
        let button = gtk::Button::builder()
            .label(gettext("Spotify"))
            .tooltip_text(gettext("Open in Spotify"))
            .css_classes(["pill", "small"])
            .build();
        button.connect_clicked(move |_| crate::spotify::open_on_spotify("artist", &id));
        imp.links.append(&button);
        imp.links.set_visible(true);
        self.set_follow(&artist.spotify_id, &artist.name);
        self.fill_spotify_bio(&artist.spotify_id);
        if let Some(url) = artist.image_url.clone() {
            let portrait = imp.portrait.get();
            let key = artist.cover_key();
            crate::spotify::fetch_covers(vec![url], move || portrait.set_cover(key.as_deref()));
        }
    }

    /// A Spotify artist's biography from Wikipedia and a link to the
    /// article, once found (kept in the database, like a library artist's).
    fn fill_spotify_bio(&self, spotify_id: &str) {
        let id = spotify_id.to_owned();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                let library = JewelcaseApplication::get().library();
                let Some(found) = library.spotify_artist_bio(&id).await else {
                    return;
                };
                let imp = page.imp();
                if imp.spotify_id.borrow().as_deref() != Some(id.as_str()) {
                    return;
                }
                imp.bio_box.set_visible(found.bio.is_some());
                imp.bio.set_label(found.bio.as_deref().unwrap_or_default());
                let Some(url) = found.wikipedia_url else {
                    return;
                };
                // Shown already (the header was filled again meanwhile).
                let mut child = imp.links.first_child();
                while let Some(button) = child {
                    if button.tooltip_text().as_deref() == Some(url.as_str()) {
                        return;
                    }
                    child = button.next_sibling();
                }
                let button = gtk::Button::builder()
                    .label(gettext("Wikipedia"))
                    .tooltip_text(&url)
                    .css_classes(["pill", "small"])
                    .build();
                button.connect_clicked(move |_| crate::spotify::open_in_browser(&url));
                imp.links.append(&button);
                page.update_link_row();
            }
        ));
    }

    fn next_generation(&self) -> u64 {
        let generation = self.imp().generation.get() + 1;
        self.imp().generation.set(generation);
        generation
    }

    fn clear_sections(&self) {
        let imp = self.imp();
        while let Some(child) = imp.sections.first_child() {
            imp.sections.remove(&child);
        }
        imp.flows.borrow_mut().clear();
    }

    /// Below a library artist's albums: their releases on Spotify that
    /// aren't in the library (§9.8).
    fn fill_on_spotify(&self) {
        let spotify = JewelcaseApplication::get().spotify();
        let Some(artist) = self.imp().artist.borrow().clone() else {
            return;
        };
        let generation = self.next_generation();
        let ask = self.imp().ask_spotify.take();
        if !spotify.is_connected() {
            return;
        }
        let info = artist.artist();
        let name = info.name.clone();
        let known = info.meta.spotify_id.clone();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                // Spotify can't be asked now (too many requests, offline):
                // said under "On Spotify", or the page would just lack
                // the part without a word.
                let id = match spotify.artist_id_for(&name, known.as_deref()).await {
                    Ok(Some(id)) => id,
                    Ok(None) => return,
                    Err(why) => {
                        if page.imp().generation.get() == generation {
                            page.add_spotify_heading(None);
                            page.add_spotify_problem(&why);
                        }
                        return;
                    }
                };
                if page.imp().generation.get() == generation {
                    page.set_follow(&id, &name);
                }
                let discography = spotify.discography(&id, ask).await;
                if page.imp().generation.get() != generation {
                    return;
                }
                let discography = match discography {
                    Ok(discography) => discography,
                    Err(why) => {
                        page.add_spotify_heading(None);
                        page.add_spotify_problem(&why);
                        return;
                    }
                };
                let library = JewelcaseApplication::get().library();
                let missing: Vec<_> = discography
                    .albums
                    .iter()
                    .filter(|album| library.local_album_for(album).is_none())
                    .cloned()
                    .collect();
                let freshness = page.freshness(&discography, ask);
                if missing.is_empty() {
                    // Still said, with Refresh: a new release shows up here.
                    page.add_spotify_heading(Some(&freshness));
                    page.add_note(&if discography.total.is_some() {
                        gettext("The releases Spotify lists first are all in your library")
                    } else {
                        gettext("Everything they released on Spotify is in your library")
                    });
                } else {
                    page.add_spotify_sections(&missing, Some(&freshness));
                }
                page.add_show_all(discography.total, false);
            }
        ));
    }

    /// Albums, and EPs and singles, from Spotify; with `heading`, under
    /// "On Spotify" (on a library artist's page), with that widget beside.
    fn add_spotify_sections(
        &self,
        albums: &[jewelcase_core::db::SpotifyAlbum],
        heading: Option<&gtk::Widget>,
    ) {
        if albums.is_empty() {
            return;
        }
        if let Some(beside) = heading {
            self.add_spotify_heading(Some(beside));
        }
        let (singles, full): (Vec<_>, Vec<_>) = albums.iter().cloned().partition(|a| a.is_single());
        self.add_spotify_section(&gettext("Albums"), full);
        self.add_spotify_section(&gettext("EPs & Singles"), singles);
    }

    /// "On Spotify", above a library artist's releases there; `beside`
    /// at its end (when they were read, Refresh).
    fn add_spotify_heading(&self, beside: Option<&gtk::Widget>) {
        let row = gtk::Box::builder().spacing(12).margin_top(12).build();
        row.append(
            &gtk::Label::builder()
                .label(gettext("On Spotify"))
                .xalign(0.0)
                .hexpand(true)
                .css_classes(["title-2"])
                .build(),
        );
        if let Some(beside) = beside {
            beside.set_valign(gtk::Align::Center);
            row.append(beside);
        }
        self.imp().sections.append(&row);
    }

    /// When Spotify was asked for the releases, and a button to ask again
    /// (they're kept a week, as Spotify limits requests about artists).
    /// After a Refresh that Spotify didn't answer: why, as a message.
    fn freshness(
        &self,
        discography: &crate::spotify::Discography,
        ask: crate::spotify::Ask,
    ) -> gtk::Widget {
        if let (true, Some(why)) = (ask != crate::spotify::Ask::Stored, &discography.problem) {
            JewelcaseApplication::get().spotify().message(&format!(
                "{} {why}",
                gettext("Spotify can’t be asked right now.")
            ));
        }
        self.action_set_enabled("artist.refresh-spotify", true);
        let row = gtk::Box::builder().spacing(6).build();
        row.append(
            &gtk::Label::builder()
                // Translators: {} is "today", "yesterday" or "3 days ago".
                .label(
                    gettext("Read from Spotify {}")
                        .replace("{}", &crate::format::days_ago(discography.read)),
                )
                .xalign(0.0)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
        row.append(
            &gtk::Button::builder()
                .icon_name("view-refresh-symbolic")
                .tooltip_text(gettext("Ask Spotify Again"))
                .action_name("artist.refresh-spotify")
                .valign(gtk::Align::Center)
                .css_classes(["flat", "circular"])
                .build(),
        );
        row.upcast()
    }

    /// Spotify asked anew (Refresh, Show All): only its part of the page.
    fn ask_spotify(&self, ask: crate::spotify::Ask) {
        self.imp().ask_spotify.set(ask);
        self.action_set_enabled("artist.refresh-spotify", false);
        self.action_set_enabled("artist.all-releases", false);
        if self.spotify_artist_id().is_some() {
            self.refresh_spotify();
        } else {
            self.fill_sections();
        }
    }

    /// Below the releases from Spotify when they're only the first ones:
    /// a button for all `total` of them; with `counted`, it says how many
    /// (not on a library artist's page, which shows only those missing
    /// from the library: the count would promise more than it shows).
    fn add_show_all(&self, total: Option<u32>, counted: bool) {
        let Some(total) = total else {
            return;
        };
        self.action_set_enabled("artist.all-releases", true);
        let label = if counted && total > 0 {
            ngettext("Show All {} Release", "Show All {} Releases", total)
                .replace("{}", &total.to_string())
        } else {
            gettext("Show All Releases")
        };
        self.imp().sections.append(
            &gtk::Button::builder()
                .label(label)
                .action_name("artist.all-releases")
                .halign(gtk::Align::Center)
                .css_classes(["pill"])
                .build(),
        );
    }

    /// Why Spotify's part is missing (e.g. how long Spotify asks to wait).
    fn add_spotify_problem(&self, why: &str) {
        self.action_set_enabled("artist.refresh-spotify", true);
        self.add_note(&format!(
            "{}\n{why}",
            gettext("Spotify can’t show this artist’s releases right now")
        ));
    }

    fn add_note(&self, note: &str) {
        self.imp().sections.append(
            &gtk::Label::builder()
                .label(note)
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label"])
                .build(),
        );
    }

    fn add_spotify_section(&self, title: &str, albums: Vec<jewelcase_core::db::SpotifyAlbum>) {
        if albums.is_empty() {
            return;
        }
        let section = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();
        section.append(
            &gtk::Label::builder()
                .label(title)
                .xalign(0.0)
                .css_classes(["title-4"])
                .build(),
        );
        let columns = self.imp().columns.get().max(1);
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            // At least one (a fixed minimum: with the current count, an
            // album beside the page waited for the columns to drop; with
            // two, a page as narrow as the window was cut off).
            .min_children_per_line(1)
            .max_children_per_line(columns)
            .column_spacing(TILE_SPACING as u32)
            .row_spacing(TILE_SPACING as u32)
            .halign(gtk::Align::Start)
            .activate_on_single_click(true)
            .build();
        let mut covers = Vec::new();
        let mut urls = Vec::new();
        // Plain tiles, opened by the flow box (click, Enter), like the
        // library's sections: one stop each for the keyboard.
        for album in &albums {
            let item = super::ShelfItem {
                cover_key: album.cover_key(),
                title: album.name.clone(),
                subtitle: album.year.map(|y| y.to_string()).unwrap_or_default(),
                kind: super::ShelfKind::Album,
            };
            let (tile, cover) = super::tile_content(&item, false);
            super::tooltip_when_cut(&tile);
            if let Some(url) = album.image_url.clone() {
                covers.push((url.clone(), cover, album.cover_key()));
                urls.push(url);
            }
            flow.append(&tile);
        }
        flow.connect_child_activated(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, child| {
                if let Some(album) = albums.get(child.index() as usize) {
                    page.show_spotify_album(album);
                }
            }
        ));
        crate::spotify::fetch_covers_in_batches(urls, move |ready| {
            for (url, cover, key) in &covers {
                if ready.contains(url) {
                    cover.set_cover(key.as_deref());
                }
            }
        });
        section.append(&flow);
        self.imp().sections.append(&section);
        self.imp().flows.borrow_mut().push(flow);
    }

    fn show_spotify_album(&self, album: &jewelcase_core::db::SpotifyAlbum) {
        let imp = self.imp();
        imp.album_panel.set_spotify_album(album);
        imp.split_view.set_show_sidebar(true);
    }

    fn add_album_section(&self, title: &str, albums: &[AlbumObject]) {
        if albums.is_empty() {
            return;
        }
        let section = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();
        section.append(
            &gtk::Label::builder()
                .label(title)
                .xalign(0.0)
                .css_classes(["title-4"])
                .build(),
        );
        // A fixed column count (see size_allocate), so a section with few
        // releases doesn't stretch its tiles: albums, EPs and singles all
        // look the same size.
        let columns = self.imp().columns.get().max(1);
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            // At least one (a fixed minimum: with the current count, an
            // album beside the page waited for the columns to drop; with
            // two, a page as narrow as the window was cut off).
            .min_children_per_line(1)
            .max_children_per_line(columns)
            .column_spacing(TILE_SPACING as u32)
            .row_spacing(TILE_SPACING as u32)
            .halign(gtk::Align::Start)
            .activate_on_single_click(true)
            .build();
        for album in albums {
            let tile = AlbumTile::new();
            // Only cover and title: the page is the artist (§4.2).
            tile.bind_title_only(album);
            flow.append(&tile);
        }
        let albums = albums.to_vec();
        flow.connect_child_activated(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, child| {
                if let Some(album) = albums.get(child.index() as usize) {
                    page.show_album(album);
                }
            }
        ));
        section.append(&flow);
        self.imp().sections.append(&section);
        self.imp().flows.borrow_mut().push(flow);
    }

    fn apply_columns(&self) {
        let columns = self.imp().columns.get().max(1);
        for flow in self.imp().flows.borrow().iter() {
            flow.set_max_children_per_line(columns);
        }
    }

    fn add_appears_on(&self, tracks: &[TrackObject]) {
        if tracks.is_empty() {
            return;
        }
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        for track in tracks {
            let row = {
                let row = adw::ActionRow::builder()
                    .use_markup(false)
                    .activatable(true)
                    .build();
                row.set_title(&track.title());
                row.set_subtitle(
                    &([
                        track.track().album_title.clone(),
                        track.track().album_artist.clone(),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" — ")),
                );
                row
            };
            let cover: CoverImage = glib::Object::builder()
                .property("min-size", 40)
                .property("natural-size", 40)
                .build();
            cover.set_cover(track.cover_key());
            cover.set_valign(gtk::Align::Center);
            row.add_prefix(&cover);
            row.add_suffix(&appears_on_actions(track));
            row.add_suffix(
                &gtk::Label::builder()
                    .label(format::duration(track.duration_ms()))
                    .css_classes(["dim-label", "numeric"])
                    .build(),
            );
            list.append(&row);
        }
        let count = tracks.len();
        let tracks = tracks.to_vec();
        list.connect_row_activated(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, row| {
                let Some(track) = tracks.get(row.index() as usize) else {
                    return;
                };
                let library = JewelcaseApplication::get().library();
                if let Some(album) = track
                    .track()
                    .album_id
                    .and_then(|id| library.album_group(id))
                {
                    page.show_album(&album);
                    page.imp().album_panel.highlight_track(track.id());
                }
            }
        ));
        // Always shown, after the artist's own releases (§4.2).
        let section = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();
        section.append(
            &gtk::Label::builder()
                .label(
                    ngettext("Appears On ({})", "Appears On ({})", count as u32)
                        .replace("{}", &count.to_string()),
                )
                .xalign(0.0)
                .css_classes(["title-4"])
                .build(),
        );
        section.append(&list);
        self.imp().sections.append(&section);
    }

    /// After a reload: the open album's new version (tags edited, songs
    /// added), or the panel closes when it's gone, as in the window.
    fn refresh_album_panel(&self) {
        let imp = self.imp();
        // A Spotify album isn't in the library: nothing to reload.
        let Some(open) = imp.album_panel.album() else {
            return;
        };
        let library = JewelcaseApplication::get().library();
        let albums = library.albums();
        let reloaded = (0..albums.n_items())
            .filter_map(|i| albums.item(i).and_downcast::<AlbumObject>())
            .find(|a| a.group_key() == open.group_key());
        match reloaded {
            Some(album) => imp.album_panel.set_album(&album),
            None => imp.split_view.set_show_sidebar(false),
        }
    }

    fn show_album(&self, album: &AlbumObject) {
        let imp = self.imp();
        imp.album_panel.set_album(album);
        imp.split_view.set_show_sidebar(true);
    }

    fn play_all(&self, shuffle: bool) {
        let library = JewelcaseApplication::get().library();
        let tracks: Vec<TrackObject> = self
            .imp()
            .own_albums
            .borrow()
            .iter()
            .flat_map(|album| library.album_tracks(album.album().id))
            .collect();
        let name = self
            .imp()
            .artist
            .borrow()
            .as_ref()
            .map(|a| a.artist().name.clone());
        JewelcaseApplication::get()
            .player()
            .play_tracks(tracks, None, shuffle, name);
    }

    async fn choose_image(&self) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&gettext("Images")));
        filter.add_mime_type("image/*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Choose Artist Image"))
            .modal(true)
            .filters(&filters)
            .build();
        let window = self.root().and_downcast::<gtk::Window>();
        let file = match dialog.open_future(window.as_ref()).await {
            Ok(file) => file,
            Err(err) => {
                if !err.matches(gtk::DialogError::Dismissed) {
                    tracing::warn!("File chooser failed: {err}");
                }
                return;
            }
        };
        let library = JewelcaseApplication::get().library();
        let result = match file.load_bytes_future().await {
            Ok((bytes, _)) => {
                library
                    .set_custom_portrait(self.artist_id(), bytes.to_vec())
                    .await
            }
            Err(err) => Err(err.to_string()),
        };
        if let Err(err) = result {
            tracing::warn!("Cannot use the image: {err}");
            library.emit_by_name::<()>("message", &[&gettext("This image can't be used")]);
        }
    }
}

/// The artist on Spotify (§4.2): the web page, or with the setting (and
/// the app installed) a `spotify:` link for the app, which the Linux
/// Spotify app takes as "play".
fn spotify_uri(id: &str) -> String {
    let in_app = JewelcaseApplication::get()
        .player()
        .settings()
        .boolean("spotify-links-in-app");
    if in_app && gio::AppInfo::default_for_uri_scheme("spotify").is_some() {
        format!("spotify:artist:{id}")
    } else {
        format!("https://open.spotify.com/artist/{id}")
    }
}

/// Play (its album, from this song), Add to Queue and Add to Playlist for
/// an "Appears On" song.
fn appears_on_actions(track: &TrackObject) -> gtk::Box {
    let button = |icon: &str, tooltip: String| {
        gtk::Button::builder()
            .icon_name(icon)
            .tooltip_text(tooltip)
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build()
    };
    let play = button("media-playback-start-symbolic", gettext("Play"));
    // A common symbol: announced, no tooltip.
    play.set_tooltip_text(None);
    super::set_accessible_label(&play, &gettext("Play"));
    play.connect_clicked(glib::clone!(
        #[strong]
        track,
        move |_| {
            let Some(album_id) = track.track().album_id else {
                return;
            };
            let library = JewelcaseApplication::get().library();
            let index = library
                .album_tracks(album_id)
                .iter()
                .position(|t| t.id() == track.id());
            JewelcaseApplication::get()
                .player()
                .play_album(album_id, index, false);
        }
    ));
    let queue = button("list-add-symbolic", gettext("Add to Queue"));
    queue.connect_clicked(glib::clone!(
        #[strong]
        track,
        move |_| {
            JewelcaseApplication::get()
                .player()
                .add_to_queue(vec![track.clone()]);
        }
    ));
    let playlist = button("view-list-bullet-symbolic", gettext("Add to Playlist…"));
    let track_id = track.id();
    playlist.connect_clicked(move |button| {
        super::playlist_picker::show(button, vec![track_id]);
    });
    let actions = gtk::Box::builder().spacing(3).build();
    actions.append(&play);
    actions.append(&queue);
    actions.append(&playlist);
    actions
}
