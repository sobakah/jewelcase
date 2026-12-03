//! A disc's sheen around the full player's cover (CONCEPT.md §4.3), as the
//! side panels have it over their backdrop (`cover_backdrop.rs`, the same
//! drawing) and Jewelcase Mobile's pages: fine grooves centred on the cover
//! like a CD's data side, and the "bow tie" of light a disc throws, two
//! opposite wedges in the cover's colours. In the player it lies over the
//! blurred cover and the tint, under the controls, and fades out a little
//! beyond the cover so the lyrics and the queue stay clear.
//!
//! It follows the cover: drawn again when the cover is laid out anew (a
//! pane opened, the window resized), shown or hidden, or changes. No tick
//! callback: the player stays idle between songs' frames.

use std::cell::{Cell, RefCell};

use adw::subclass::prelude::*;
use gtk::prelude::*;
use gtk::{gdk, glib, graphene};

use super::CoverImage;
use super::cover_backdrop::{Sheen, draw_sheen, sheen_hues, texture_palette};

/// How far the sheen reaches, in cover radii from the centre.
const REACH: f32 = 2.4;

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct DiscSheen {
        pub cover: glib::WeakRef<CoverImage>,
        pub handlers: RefCell<Vec<(glib::WeakRef<glib::Object>, glib::SignalHandlerId)>>,
        /// The cover's dominant colour (from the scan) and main colours.
        pub tint: Cell<Option<[u8; 3]>>,
        pub palette: RefCell<Option<Vec<[u8; 3]>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DiscSheen {
        const NAME: &'static str = "JewelcaseDiscSheen";
        type Type = super::DiscSheen;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for DiscSheen {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().set_can_target(false);
        }

        fn dispose(&self) {
            self.obj().disconnect_cover();
        }
    }

    impl WidgetImpl for DiscSheen {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let Some(cover) = self.cover.upgrade() else {
                return;
            };
            let picture = cover.picture();
            let palette = self.palette.borrow();
            let (Some(palette), true) = (palette.as_ref(), picture.is_mapped()) else {
                return;
            };
            let Some(bounds) = picture.compute_bounds(&*obj) else {
                return;
            };
            let radius = bounds.width().min(bounds.height()) / 2.0;
            if radius <= 0.0 {
                return;
            }
            let groove = obj.color();
            // Light text: a dark page.
            let dark = groove.red() + groove.green() + groove.blue() > 1.5;
            let area = graphene::Rect::new(0.0, 0.0, obj.width() as f32, obj.height() as f32);
            draw_sheen(
                snapshot,
                &area,
                &Sheen {
                    center: bounds.center(),
                    radius,
                    hues: sheen_hues(self.tint.get(), palette, dark),
                    groove,
                    reach: Some(radius * REACH),
                },
            );
        }
    }
}

glib::wrapper! {
    pub struct DiscSheen(ObjectSubclass<imp::DiscSheen>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl DiscSheen {
    /// Centres on `cover` and takes its colours, also when they change.
    pub fn follow(&self, cover: &CoverImage) {
        self.disconnect_cover();
        let imp = self.imp();
        imp.cover.set(Some(cover));
        let picture = cover.picture();
        let mut handlers = Vec::new();
        let changed = picture.connect_paintable_notify(glib::clone!(
            #[weak(rename_to = sheen)]
            self,
            #[weak]
            cover,
            move |picture| sheen.show_picture(picture, &cover)
        ));
        handlers.push((picture.upcast_ref::<glib::Object>().downgrade(), changed));
        for widget in [cover.upcast_ref::<gtk::Widget>(), picture.upcast_ref()] {
            for id in [
                widget.connect_map(glib::clone!(
                    #[weak(rename_to = sheen)]
                    self,
                    move |_| sheen.queue_draw()
                )),
                widget.connect_unmap(glib::clone!(
                    #[weak(rename_to = sheen)]
                    self,
                    move |_| sheen.queue_draw()
                )),
            ] {
                handlers.push((widget.upcast_ref::<glib::Object>().downgrade(), id));
            }
        }
        imp.handlers.replace(handlers);
        cover.connect_placed(glib::clone!(
            #[weak(rename_to = sheen)]
            self,
            move || sheen.queue_draw()
        ));
        self.show_picture(&picture, cover);
    }

    fn disconnect_cover(&self) {
        for (object, handler) in self.imp().handlers.take() {
            if let Some(object) = object.upgrade() {
                object.disconnect(handler);
            }
        }
    }

    fn show_picture(&self, picture: &gtk::Picture, cover: &CoverImage) {
        let imp = self.imp();
        let texture = picture.paintable().and_downcast::<gdk::Texture>();
        imp.tint
            .set(cover.key().as_deref().and_then(crate::covers::color));
        imp.palette.replace(texture.as_ref().map(texture_palette));
        self.queue_draw();
    }
}
