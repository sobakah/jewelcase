//! A content with a panel that slides in at its end: the album and
//! playlist panels, the artist page over the artist grid and the album
//! panel on an artist page (CONCEPT.md §4.1, §4.2). Like
//! AdwOverlaySplitView (beside the content, or over it), but the panel
//! moves like a record sleeve pushed in: a spring that runs a little past
//! its place and settles back, with a shadow on its edge. Every panel uses
//! it, so all of them move alike.
//!
//! Over the content, the content is dimmed behind the panel; a click on it
//! or Escape closes the panel.
//!
//! `set_width_rule` decides the panel's width, and whether it goes over
//! the content for want of room, in each layout from the room there is
//! (panel_resizer.rs): never a frame behind the window, so a panel
//! doesn't cover content that should be beside it while the window is
//! resized, and comes back beside it as soon as there's room.

use std::cell::{Cell, OnceCell, RefCell};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib};

/// Sliding in: slower than libadwaita's panels and a little bouncy (it
/// runs about 2 % past its place).
fn open_spring() -> adw::SpringParams {
    adw::SpringParams::new(0.78, 1.0, 280.0)
}

/// Sliding out: as unhurried, without a bounce (one would only flash the
/// panel's edge once more).
fn close_spring() -> adw::SpringParams {
    adw::SpringParams::new(1.0, 1.0, 380.0)
}

/// What a panel's width is worked out from, in each layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    /// The panel view's width.
    pub width: i32,
    /// The content's own minimum width.
    pub content_min: i32,
}

/// Where the panel goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    Beside,
    /// Over the content, which is dimmed.
    Over,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Panel {
    pub width: i32,
    pub place: Place,
}

pub type WidthRule = Box<dyn Fn(Room) -> Panel>;

mod imp {
    use super::*;

    #[derive(glib::Properties)]
    #[properties(wrapper_type = super::SlideView)]
    pub struct SlideView {
        #[property(get, set = Self::set_show_sidebar)]
        pub show_sidebar: Cell<bool>,
        /// The panel's edge is being dragged: a grid in the content keeps
        /// its layout until the drag ends (sectioned_grid.rs).
        #[property(get, set)]
        pub resizing: Cell<bool>,
        #[property(get = Self::content, set = Self::set_content, nullable)]
        pub content: std::marker::PhantomData<Option<gtk::Widget>>,
        #[property(get = Self::sidebar, set = Self::set_sidebar, nullable)]
        pub sidebar: std::marker::PhantomData<Option<gtk::Widget>>,

        pub content_bin: adw::Bin,
        pub dimming: OnceCell<gtk::Widget>,
        pub pane: adw::Bin,
        /// The panel's width and place from the room.
        pub width_rule: RefCell<Option<WidthRule>>,
        /// Over the content in the last layout (no room beside it);
        /// notified after the layout.
        #[property(get = Self::is_over, name = "over", type = bool)]
        pub over: Cell<bool>,
        /// 0 hidden, 1 in place; above 1 while it bounces.
        pub progress: Cell<f64>,
        pub animation: OnceCell<adw::SpringAnimation>,
    }

    impl Default for SlideView {
        fn default() -> Self {
            Self {
                show_sidebar: Cell::new(false),
                resizing: Cell::new(false),
                content: Default::default(),
                sidebar: Default::default(),
                content_bin: adw::Bin::new(),
                dimming: OnceCell::new(),
                pane: adw::Bin::new(),
                width_rule: RefCell::new(None),
                over: Cell::new(false),
                progress: Cell::new(0.0),
                animation: OnceCell::new(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SlideView {
        const NAME: &'static str = "JewelcaseSlideView";
        type Type = super::SlideView;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("slide-view");
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for SlideView {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_overflow(gtk::Overflow::Hidden);
            self.content_bin.set_parent(&*obj);
            let dimming = glib::Object::builder::<adw::Bin>()
                .property("css-name", "dimming")
                .build()
                .upcast::<gtk::Widget>();
            dimming.set_child_visible(false);
            dimming.set_parent(&*obj);
            // A click beside an overlaid panel closes it.
            let click = gtk::GestureClick::new();
            click.connect_released(glib::clone!(
                #[weak]
                obj,
                move |_, _, _, _| {
                    if obj.imp().over.get() {
                        obj.set_show_sidebar(false);
                    }
                }
            ));
            dimming.add_controller(click);
            self.dimming.set(dimming).expect("constructed once");
            self.pane.add_css_class("slide-pane");
            self.pane.set_child_visible(false);
            self.pane.set_parent(&*obj);
            // Escape closes an overlaid panel (an inner one first).
            let keys = gtk::EventControllerKey::new();
            keys.connect_key_pressed(glib::clone!(
                #[weak]
                obj,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, key, _, _| {
                    if key == gdk::Key::Escape && obj.imp().over.get() && obj.show_sidebar() {
                        obj.set_show_sidebar(false);
                        glib::Propagation::Stop
                    } else {
                        glib::Propagation::Proceed
                    }
                }
            ));
            obj.add_controller(keys);

            let target = adw::CallbackAnimationTarget::new(glib::clone!(
                #[weak]
                obj,
                move |value| obj.imp().set_progress(value)
            ));
            let animation = adw::SpringAnimation::new(&*obj, 0.0, 1.0, open_spring(), target);
            self.animation.set(animation).expect("constructed once");
            self.update_styles();
        }

        fn dispose(&self) {
            self.content_bin.unparent();
            if let Some(dimming) = self.dimming.get() {
                dimming.unparent();
            }
            self.pane.unparent();
        }
    }

    impl WidgetImpl for SlideView {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        // Children are measured without a size.
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let (content_min, content_nat, _, _) = self.content_bin.measure(orientation, -1);
            let (pane_min, pane_nat, _, _) = self.pane.measure(orientation, -1);
            let horizontal = orientation == gtk::Orientation::Horizontal;
            // The panel can go over the content: it needs no room beside it.
            let min = if horizontal {
                content_min
            } else {
                content_min.max(pane_min)
            };
            (min, content_nat.max(pane_nat), -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let progress = self.progress.get();
            let (content_min, _, _, _) = self.content_bin.measure(gtk::Orientation::Horizontal, -1);
            let Panel {
                width: panel,
                place,
            } = self.layout(width, content_min);
            let over = place == Place::Over;
            if self.over.replace(over) != over {
                // Not during the layout: new style classes would undo it
                // (drawn "without a current allocation").
                let obj = self.obj().downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(obj) = obj.upgrade() {
                        obj.imp().update_styles();
                        obj.notify_over();
                    }
                });
            }
            // The content takes its final width once, when the panel
            // starts to move (a grid behind it would reflow its columns on
            // every frame): narrow as it starts opening, full as it starts
            // closing, under the panel sliding away (staying narrow until
            // the end left an empty strip behind the panel).
            let content_width = if place == Place::Beside && self.show_sidebar.get() {
                (width - panel).max(content_min)
            } else {
                width.max(content_min)
            };
            self.content_bin
                .allocate(content_width, height, baseline, None);

            if let Some(dimming) = self.dimming.get() {
                let dim = over && progress > 0.0;
                dimming.set_child_visible(dim);
                dimming.set_opacity(progress.clamp(0.0, 1.0));
                // Only an open panel's dimming takes clicks (not one
                // sliding out).
                dimming.set_can_target(dim && self.show_sidebar.get());
                dimming.allocate(width, height, -1, None);
            }

            // In from the end. While it bounces past its place, the panel
            // is drawn a little wider to stay against the edge (laid out
            // wider, an artist page could change its number of columns
            // for a moment).
            let shown = f64::from(panel) * progress;
            let x = f64::from(width) - shown;
            let stretch = (shown / f64::from(panel.max(1))).max(1.0);
            let transform = gtk::gsk::Transform::new()
                .translate(&gtk::graphene::Point::new(x.round() as f32, 0.0))
                .scale(stretch as f32, 1.0);
            self.pane.allocate(panel, height, -1, Some(transform));
        }
    }

    impl SlideView {
        fn content(&self) -> Option<gtk::Widget> {
            self.content_bin.child()
        }

        fn set_content(&self, content: Option<&gtk::Widget>) {
            self.content_bin.set_child(content);
        }

        fn sidebar(&self) -> Option<gtk::Widget> {
            self.pane.child()
        }

        fn set_sidebar(&self, sidebar: Option<&gtk::Widget>) {
            self.pane.set_child(sidebar);
        }

        /// The panel's width out of `width`, and whether it goes over the
        /// content.
        fn layout(&self, width: i32, content_min: i32) -> Panel {
            let (pane_min, _, _, _) = self.pane.measure(gtk::Orientation::Horizontal, -1);
            // Without a rule (each panel gets one before it's shown): over
            // the content, as wide.
            let panel = self.width_rule.borrow().as_ref().map_or(
                Panel {
                    width,
                    place: Place::Over,
                },
                |rule| rule(Room { width, content_min }),
            );
            Panel {
                width: panel.width.max(pane_min).min(width.max(pane_min)),
                ..panel
            }
        }

        fn is_over(&self) -> bool {
            self.over.get()
        }

        /// The panel's width in place, out of `width`.
        pub fn sidebar_width_for(&self, width: i32) -> i32 {
            let (content_min, _, _, _) = self.content_bin.measure(gtk::Orientation::Horizontal, -1);
            self.layout(width, content_min).width
        }

        fn set_show_sidebar(&self, show: bool) {
            if self.show_sidebar.replace(show) == show {
                return;
            }
            self.animate_to(if show { 1.0 } else { 0.0 });
            self.obj().queue_resize();
        }

        /// The same style classes as libadwaita's split view, so panels
        /// look as they did: beside the content a sidebar, over it an
        /// overlay.
        fn update_styles(&self) {
            let over = self.over.get();
            for class in ["sidebar-pane", "end"] {
                if over {
                    self.pane.remove_css_class(class);
                } else {
                    self.pane.add_css_class(class);
                }
            }
            if over {
                self.pane.add_css_class("overlay-pane");
                self.content_bin.remove_css_class("content-pane");
            } else {
                self.pane.remove_css_class("overlay-pane");
                self.content_bin.add_css_class("content-pane");
            }
        }

        fn animation(&self) -> &adw::SpringAnimation {
            self.animation.get().expect("made in constructed")
        }

        /// Springs from where the panel is now, keeping its speed (when
        /// it's turned around halfway).
        fn animate_to(&self, to: f64) {
            let animation = self.animation();
            let velocity = if animation.state() == adw::AnimationState::Playing {
                animation.velocity()
            } else {
                0.0
            };
            animation.pause();
            animation.set_value_from(self.progress.get());
            animation.set_value_to(to);
            animation.set_initial_velocity(velocity);
            animation.set_spring_params(&if to > 0.5 {
                open_spring()
            } else {
                close_spring()
            });
            animation.play();
        }

        fn set_progress(&self, progress: f64) {
            self.progress.set(progress);
            self.pane.set_child_visible(progress > 0.0);
            self.obj().queue_allocate();
        }
    }
}

glib::wrapper! {
    pub struct SlideView(ObjectSubclass<imp::SlideView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for SlideView {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl SlideView {
    /// The panel's width in place (not while it bounces).
    pub fn sidebar_width(&self) -> i32 {
        self.imp().sidebar_width_for(self.width())
    }

    /// The panel's width and place from the room, in each layout.
    pub fn set_width_rule(&self, rule: impl Fn(Room) -> Panel + 'static) {
        self.imp().width_rule.replace(Some(Box::new(rule)));
        self.queue_resize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A panel without room beside the content stays open over it, in the
    /// same layout, and comes back beside it when there's room: what was
    /// opened last stays in sight.
    #[test]
    fn a_panel_without_room_lies_over_the_content() {
        crate::gtk_test::run(|| {
            let view = SlideView::default();
            let content = gtk::Label::new(Some("page"));
            view.set_content(Some(content.upcast_ref::<gtk::Widget>()));
            let album = gtk::Label::new(Some("album"));
            view.set_sidebar(Some(album.upcast_ref::<gtk::Widget>()));
            view.set_width_rule(|room| {
                if room.width - 320 < 480 {
                    Panel {
                        width: room.width,
                        place: Place::Over,
                    }
                } else {
                    Panel {
                        width: 320,
                        place: Place::Beside,
                    }
                }
            });
            view.set_show_sidebar(true);
            // Asks for no room beside the content.
            assert_eq!(
                view.measure(gtk::Orientation::Horizontal, -1).0,
                content.measure(gtk::Orientation::Horizontal, -1).0
            );
            // No room: over the content, all of the view; still open.
            view.allocate(700, 600, -1, None);
            assert!(view.over());
            assert!(view.show_sidebar());
            assert_eq!(album.width(), 700);
            // Room again: back beside it.
            view.allocate(900, 600, -1, None);
            assert!(!view.over());
            assert_eq!(content.width(), 900 - 320);
        });
    }
}
