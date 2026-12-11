//! The album or artist grid, and at its end, apart from the library,
//! collapsible sections: Spotify's saved albums or followed artists
//! (CONCEPT.md §9.8).
//!
//! GTK's grid view has no sections, so this is a list view of rows, each
//! a line of tiles: only the rows on screen are built, as in a grid view,
//! and a row can be a full-width header. Tiles keep the cover size set in
//! Preferences: a width change only changes the number of columns (the
//! rows are laid out again then) and the room between them.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gettextrs::gettext;
use gtk::subclass::prelude::*;
use gtk::{gio, glib, graphene};

use super::grid_reflow::{Built, Lattice, Reflow, TileKey};
use super::{ShelfItem, tile_content};
use crate::application::JewelcaseApplication;
use crate::config::APP_ID;

/// The grid's padding on each side (style.css: .album-grid, .artist-grid).
const PADDING: i32 = 12;
/// One column on a window too narrow for two: the tiles keep their size,
/// and none is cut off by the window's edge.
const MIN_COLUMNS: i32 = 1;
/// A panel beside the grid leaves it this many columns.
const KEPT_COLUMNS: i32 = 2;
const MAX_COLUMNS: i32 = 40;

/// A column's narrowest width in a grid shown as a list: a line's cover,
/// and room for a title (the columns share what's left over).
const LIST_COLUMN: i32 = 320;
/// About how high a line of a list is, until one is measured.
const LIST_ROW: i32 = 66;

/// The columns a grid `width` wide has room for, a column being at least
/// `column` wide.
fn columns(width: i32, column: i32) -> u32 {
    ((width - 2 * PADDING) / column.max(1)).clamp(MIN_COLUMNS, MAX_COLUMNS) as u32
}

/// About how many tiles a grid `width` × `height` shows at once: its
/// columns, and a row more than fits (`row`: about as high as a row, or
/// less: rows of tiles are taller than a cover).
fn tiles_on_screen(width: i32, height: i32, column: i32, row: i32) -> usize {
    let rows = height.max(0) / row.max(1) + 1;
    columns(width, column) as usize * rows as usize
}

/// The width two columns of covers `tile_size` wide with `tile_padding`
/// around each take (panel_resizer.rs: a panel beside the grid gets no
/// wider than leaves this).
pub fn min_width(tile_size: i32, tile_padding: i32) -> i32 {
    KEPT_COLUMNS * (tile_size + tile_padding) + 2 * PADDING
}

/// How many rows at the start stay as they are: the same lines, their
/// items unchanged (`local_dirty`, `dirty` per section), and laid out for
/// the same columns (a row of fewer items than columns is the same line
/// for other columns, but its tiles go to other places).
fn rows_kept(
    old: &[Row],
    new: &[Row],
    local_dirty: bool,
    dirty: &[bool],
    columns_changed: bool,
) -> usize {
    old.iter()
        .zip(new)
        .take_while(|(a, b)| {
            a == b
                && match a {
                    Row::Local { .. } => !local_dirty && !columns_changed,
                    Row::Section { section, .. } => {
                        !dirty.get(*section).copied().unwrap_or(true) && !columns_changed
                    }
                    Row::Header(_) => true,
                }
        })
        .count()
}

/// Where the row at `position` starts, rows of tiles being `pitch` high
/// and headers `header` (the library's rows come first: no walk through
/// them).
fn row_offset(rows: &[Row], position: usize, pitch: f64, header: f64) -> f64 {
    let local = rows
        .iter()
        .take_while(|r| matches!(r, Row::Local { .. }))
        .count();
    if position <= local {
        return position as f64 * pitch;
    }
    rows[local..position.min(rows.len())]
        .iter()
        .fold(local as f64 * pitch, |y, row| {
            y + if matches!(row, Row::Header(_)) {
                header
            } else {
                pitch
            }
        })
}

/// Whether a row from `top` to `top + height` is on screen, with `value`
/// the scrolled distance and `page` the height shown, or within a page of
/// it.
fn row_near(top: f64, height: f64, value: f64, page: f64) -> bool {
    top + height >= value - page && top <= value + 2.0 * page
}

/// One line of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// Library items `start..start + len`.
    Local { start: u32, len: u32 },
    /// A section's header ("Saved on Spotify (N)"), which opens and
    /// closes it.
    Header(usize),
    /// A section's items `start..start + len`.
    Section {
        section: usize,
        start: u32,
        len: u32,
    },
}

/// A part of the grid apart from the library.
struct Section {
    /// "Saved on Spotify ({})".
    title: String,
    /// The boolean setting that keeps it open.
    key: String,
    items: Rc<Vec<ShelfItem>>,
    activate: Option<SpotifyActivate>,
    /// Shows a way to connect to Spotify again.
    needs_permission: bool,
    /// The items changed: their rows show other items now.
    dirty: bool,
    /// The row showing the header, to update it in place.
    header_row: glib::WeakRef<GridRow>,
}

/// Makes a tile; `true`: as a line of a list.
type Create = Rc<dyn Fn(bool) -> gtk::Widget>;
type Bind = Rc<dyn Fn(&gtk::Widget, &glib::Object)>;
type Activate = Rc<dyn Fn(&glib::Object)>;
type SpotifyActivate = Rc<dyn Fn(usize)>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct SectionedGrid {
        pub scroller: gtk::ScrolledWindow,
        pub list: gtk::ListView,
        pub rows: OnceCell<gio::ListStore>,
        pub local: RefCell<Option<gio::ListModel>>,
        pub(super) sections: RefCell<Vec<Section>>,
        pub create: OnceCell<Create>,
        pub bind: OnceCell<Bind>,
        pub activate: OnceCell<Activate>,
        /// A tile's padding on both sides (style.css: .grid-tile).
        pub tile_padding: Cell<i32>,
        /// 0 until the first width is known (rows built for a guess would
        /// show huge tiles for a frame). Shared with the rows, which size
        /// their tiles by it.
        pub columns: Rc<Cell<u32>>,
        pub rebuild_pending: Cell<bool>,
        pub settings: OnceCell<gio::Settings>,
        /// The rows in the list now, so a rebuild only replaces what
        /// changed (rows that stay keep their widgets, and focus).
        pub shown: RefCell<Vec<Row>>,
        /// The library's items changed: their rows show other items now.
        pub local_dirty: Cell<bool>,
        /// The tiles gliding to their places after the columns changed
        /// (shared with the rows, which draw them there).
        pub reflow: Rc<RefCell<Reflow>>,
        pub reflow_animation: OnceCell<adw::SpringAnimation>,
        /// Every row widget made, to find the tiles built now.
        pub row_widgets: RefCell<Vec<glib::WeakRef<GridRow>>>,
        /// The width of the last layout.
        pub laid_width: Cell<i32>,
        /// The column count the rows were made for.
        pub built_columns: Cell<u32>,
        /// Off screen since the last layout (another page was shown): the
        /// tiles weren't seen where they were, so they don't glide.
        pub hidden: Cell<bool>,
        /// While a panel beside the grid is resized by hand, the width the
        /// grid is laid out at: the one from before the drag. The tiles
        /// hold still (the panel covers the grid's end, or an empty strip
        /// shows there), and glide to their new places once, at the end:
        /// a column change on the way reshuffled nearly every tile, again
        /// and again as the hand moved.
        pub held_width: Cell<Option<i32>>,
        /// Following the panel view the grid is in.
        pub watching_resize: Cell<bool>,
        /// The height of a row of tiles and of a header, as last measured
        /// (0: not yet), for the rows far from the screen, which wait with
        /// their tiles (`GridRow::waiting`).
        pub pitch: Cell<i32>,
        pub header_height: Cell<i32>,
        /// Shown as a list: lines (a small cover beside the text) in
        /// columns, instead of covers (`set_list`).
        pub list_mode: Cell<bool>,
        /// The column width of the last layout (its cover size or list).
        pub laid_column: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SectionedGrid {
        const NAME: &'static str = "JewelcaseSectionedGrid";
        type Type = super::SectionedGrid;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for SectionedGrid {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            self.tile_padding.set(18);
            let rows = gio::ListStore::new::<glib::BoxedAnyObject>();
            let factory = gtk::SignalListItemFactory::new();
            let columns = self.columns.clone();
            let reflow = self.reflow.clone();
            factory.connect_setup(glib::clone!(
                #[weak]
                obj,
                move |_, item| {
                    let item = item.downcast_ref::<gtk::ListItem>().expect("list item");
                    // Tiles take the focus and clicks, not the rows.
                    item.set_activatable(false);
                    item.set_selectable(false);
                    item.set_focusable(false);
                    let row = GridRow::default();
                    row.imp().columns.replace(Some(columns.clone()));
                    row.imp().list_item.set(Some(item));
                    row.imp().reflow.replace(Some(reflow.clone()));
                    row.imp().grid.set(Some(obj.upcast_ref()));
                    let mut rows = obj.imp().row_widgets.borrow_mut();
                    rows.retain(|r| r.upgrade().is_some());
                    rows.push(row.downgrade());
                    item.set_child(Some(&row));
                }
            ));
            factory.connect_unbind(|_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().expect("list item");
                if let Some(row) = item.child().and_downcast::<GridRow>() {
                    row.imp().bound.set(None);
                }
            });
            factory.connect_bind(glib::clone!(
                #[weak]
                obj,
                move |_, item| {
                    let item = item.downcast_ref::<gtk::ListItem>().expect("list item");
                    let (Some(widget), Some(row)) = (
                        item.child().and_downcast::<GridRow>(),
                        item.item().and_downcast::<glib::BoxedAnyObject>(),
                    ) else {
                        return;
                    };
                    let row = *row.borrow::<Row>();
                    obj.bind_row(&widget, row);
                }
            ));
            self.list.set_factory(Some(&factory));
            self.list
                .set_model(Some(&gtk::NoSelection::new(Some(rows.clone()))));
            self.list.add_css_class("sectioned-grid");
            let _ = self.rows.set(rows);
            self.scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
            self.scroller.set_child(Some(&self.list));
            self.scroller.set_parent(&*obj);
            // The list's background also where the list isn't: beside it
            // while a panel's edge is dragged (held_width).
            obj.add_css_class("view");
            super::super::connect_tile_size(&*obj, |grid| grid.queue_resize());
            // Critically damped, about as long as a panel takes to open.
            let target = adw::CallbackAnimationTarget::new(glib::clone!(
                #[weak]
                obj,
                move |value| obj.reflow_moved(value)
            ));
            let animation = adw::SpringAnimation::new(
                &*obj,
                0.0,
                1.0,
                adw::SpringParams::new(1.0, 1.0, 280.0),
                target,
            );
            animation.set_clamp(true);
            animation.connect_done(glib::clone!(
                #[weak]
                obj,
                move |_| obj.end_reflow()
            ));
            let _ = self.reflow_animation.set(animation);
        }

        fn dispose(&self) {
            self.scroller.unparent();
        }
    }

    impl WidgetImpl for SectionedGrid {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            self.scroller.measure(orientation, for_size)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let width = self.held_width.get().unwrap_or(width);
            let column = self.obj().column_width();
            let columns = super::columns(width, column);
            let old = self.columns.get();
            if columns != old {
                // Before the rows are laid out anew: the tiles are still
                // where they were.
                if old != 0 && !self.hidden.get() && self.laid_column.get() == column {
                    self.obj().start_reflow(lattice(self.laid_width.get(), old));
                } else {
                    self.obj().end_reflow();
                }
                self.columns.set(columns);
                // Not while allocating: the rows change the list.
                self.obj().rebuild_soon();
            }
            self.laid_width.set(width);
            self.laid_column.set(column);
            self.hidden.set(false);
            self.scroller.allocate(width, height, baseline, None);
            // Once the rows for the new columns are laid out (not while
            // laying out: scrolling lays them out again).
            if !self.rebuild_pending.get()
                && self.built_columns.get() == columns
                && let Some((key, y)) = self.reflow.borrow_mut().take_anchor()
            {
                glib::idle_add_local_once(glib::clone!(
                    #[weak(rename_to = grid)]
                    self.obj(),
                    move || grid.keep_in_place(key, y)
                ));
            }
        }

        fn map(&self) {
            self.parent_map();
            self.obj().watch_resizing();
        }

        fn unmap(&self) {
            self.parent_unmap();
            self.hidden.set(true);
            self.obj().end_reflow();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            if !self.reflow.borrow().running() {
                obj.snapshot_child(&self.scroller, snapshot);
                return;
            }
            // While tiles move, the list doesn't cut them off at its sides
            // (they come from beyond them; the panel covers that side):
            // only above and below the grid.
            let (width, height) = (obj.width() as f32, obj.height() as f32);
            snapshot.push_clip(&graphene::Rect::new(-width, 0.0, 3.0 * width, height));
            obj.snapshot_child(&self.scroller, snapshot);
            let built: Vec<Built> = obj.built_tiles().into_iter().map(|(b, _)| b).collect();
            let now = lattice(obj.width(), self.columns.get());
            let leaving = self.reflow.borrow().leaving_tiles(&built, now);
            for (image, rect, opacity) in leaving {
                snapshot.save();
                snapshot.translate(&rect.top_left());
                if opacity < 1.0 {
                    snapshot.push_opacity(f64::from(opacity));
                }
                image.snapshot(snapshot, f64::from(rect.width()), f64::from(rect.height()));
                if opacity < 1.0 {
                    snapshot.pop();
                }
                snapshot.restore();
            }
            snapshot.pop();
        }
    }
}

/// The columns of a grid `width` wide in `columns`, as the rows lay out
/// their tiles (the rows' height is measured: `row_pitch`).
fn lattice(width: i32, columns: u32) -> Lattice {
    let column = (width - 2 * PADDING) / columns.max(1) as i32;
    Lattice {
        columns,
        column: column as f32,
        pitch: 0.0,
    }
}

glib::wrapper! {
    pub struct SectionedGrid(ObjectSubclass<imp::SectionedGrid>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl SectionedGrid {
    /// The library part: `create` makes a tile, `bind` shows an item in it,
    /// `activate` opens an item. `tile_padding` is a tile's padding on both
    /// sides;
    /// `class` the grid's style class ("album-grid", "artist-grid").
    pub fn setup(
        &self,
        model: &impl IsA<gio::ListModel>,
        tile_padding: i32,
        class: &str,
        create: impl Fn(bool) -> gtk::Widget + 'static,
        bind: impl Fn(&gtk::Widget, &glib::Object) + 'static,
        activate: impl Fn(&glib::Object) + 'static,
    ) {
        let imp = self.imp();
        imp.tile_padding.set(tile_padding);
        imp.list.add_css_class(class);
        let _ = imp.create.set(Rc::new(create));
        let _ = imp.bind.set(Rc::new(bind));
        let _ = imp.activate.set(Rc::new(activate));
        let model = model.clone().upcast::<gio::ListModel>();
        model.connect_items_changed(glib::clone!(
            #[weak(rename_to = grid)]
            self,
            move |_, _, _, _| {
                grid.imp().local_dirty.set(true);
                grid.rebuild_soon();
            }
        ));
        imp.local.replace(Some(model));
        self.rebuild_soon();
    }

    /// About how many tiles the grid shows at once (before its first
    /// layout: the window's size, else a big screen's).
    pub fn screenful(&self) -> usize {
        let (mut width, mut height) = (self.width(), self.height());
        if width <= 0 || height <= 0 {
            let window = self.root().and_downcast::<gtk::Window>();
            (width, height) = window
                .map(|w| w.default_size())
                .filter(|(w, h)| *w > 0 && *h > 0)
                .unwrap_or((2560, 1440));
        }
        let row = if self.imp().list_mode.get() {
            LIST_ROW
        } else {
            super::tile_size() + self.imp().tile_padding.get()
        };
        tiles_on_screen(width, height, self.column_width(), row)
    }

    /// A column's narrowest width: a cover and its padding, or a list's
    /// line.
    fn column_width(&self) -> i32 {
        let imp = self.imp();
        if imp.list_mode.get() {
            LIST_COLUMN
        } else {
            super::tile_size() + imp.tile_padding.get()
        }
    }

    /// How high a row seems before one is measured: a cover, or a line.
    fn pitch_guess(&self) -> i32 {
        if self.imp().list_mode.get() {
            LIST_ROW
        } else {
            super::tile_size()
        }
    }

    /// Whether the grid is shown as a list.
    pub fn is_list(&self) -> bool {
        self.imp().list_mode.get()
    }

    /// Shows the grid as a list (lines in columns) or as covers: every
    /// tile is made anew for it.
    pub fn set_list(&self, list: bool) {
        let imp = self.imp();
        if imp.list_mode.replace(list) == list {
            return;
        }
        // Other tiles: nothing glides.
        self.end_reflow();
        for row in imp
            .row_widgets
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
        {
            // Headers stay as they are.
            if matches!(row.imp().kind.get(), RowKind::Local | RowKind::Spotify) {
                row.clear();
                row.imp().kind.set(RowKind::None);
            }
        }
        imp.local_dirty.set(true);
        for section in imp.sections.borrow_mut().iter_mut() {
            section.dirty = true;
        }
        imp.pitch.set(0);
        if list {
            imp.list.add_css_class("list-mode");
        } else {
            imp.list.remove_css_class("list-mode");
        }
        self.queue_resize();
        self.rebuild_soon();
    }

    /// Shows the grid as a list while the boolean setting `key` is on.
    pub fn follow_list_setting(&self, key: &str) {
        let settings = self
            .imp()
            .settings
            .get_or_init(|| gio::Settings::new(APP_ID));
        self.set_list(settings.boolean(key));
        settings.connect_changed(
            Some(key),
            glib::clone!(
                #[weak(rename_to = grid)]
                self,
                move |settings, key| grid.set_list(settings.boolean(key))
            ),
        );
    }

    /// Scrolls to the end (screenshot tests of the Spotify sections).
    pub fn scroll_to_end(&self) {
        let adjustment = self.imp().scroller.vadjustment();
        adjustment.set_value(adjustment.upper());
    }

    /// Holds the layout while the panel view the grid is in is resized by
    /// hand (`held_width`).
    fn watch_resizing(&self) {
        let imp = self.imp();
        if imp.watching_resize.get() {
            return;
        }
        let Some(view) = self
            .ancestor(super::SlideView::static_type())
            .and_downcast::<super::SlideView>()
        else {
            return;
        };
        imp.watching_resize.set(true);
        view.connect_resizing_notify(glib::clone!(
            #[weak(rename_to = grid)]
            self,
            move |view| {
                let imp = grid.imp();
                let held = (view.resizing() && grid.is_mapped()).then(|| imp.laid_width.get());
                imp.held_width.set(held.filter(|w| *w > 0));
                grid.queue_resize();
            }
        ));
    }

    /// The tiles built now, with where they're laid out.
    fn built_tiles(&self) -> Vec<(Built, gtk::Widget)> {
        let rows: Vec<GridRow> = self
            .imp()
            .row_widgets
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
            .filter(|r| r.is_drawable())
            .collect();
        rows.iter()
            .flat_map(GridRow::tiles)
            .filter_map(|(key, widget)| {
                let at = widget.compute_bounds(self)?.top_left();
                Some((Built { key, at }, widget))
            })
            .collect()
    }

    /// The height of a row of tiles now.
    fn row_pitch(&self) -> f32 {
        self.imp()
            .row_widgets
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
            .find(|r| r.is_drawable() && r.imp().header.borrow().is_none())
            .map_or(0.0, |r| r.height() as f32)
    }

    /// The columns change (from `old`): the tiles glide from where they're
    /// drawn now to their new places.
    fn start_reflow(&self, mut old: Lattice) {
        let imp = self.imp();
        let pitch = self.row_pitch();
        old.pitch = pitch;
        let height = self.height() as f32;
        let tiles: Vec<_> = self
            .built_tiles()
            .into_iter()
            .filter_map(|(tile, widget)| {
                let bounds = widget.compute_bounds(self)?;
                // Only what's on screen (or may move onto it).
                if bounds.y() + bounds.height() < -pitch || bounds.y() > height + pitch {
                    return None;
                }
                let image = gtk::WidgetPaintable::new(Some(&widget)).current_image();
                Some((tile, Some(image), (bounds.width(), bounds.height())))
            })
            .collect();
        if tiles.is_empty() {
            self.end_reflow();
            return;
        }
        // The first tile mostly in view stays where it is.
        let anchor = tiles
            .iter()
            .filter(|(tile, _, (_, h))| tile.key.place().is_some() && tile.at.y() + h / 2.0 >= 0.0)
            .min_by(|(a, _, _), (b, _, _)| {
                (a.at.y(), a.at.x())
                    .partial_cmp(&(b.at.y(), b.at.x()))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(tile, _, _)| (tile.key, tile.at.y()));
        let mut reflow = imp.reflow.borrow_mut();
        reflow.start(&tiles, old);
        reflow.set_anchor(anchor);
        drop(reflow);
        imp.scroller.set_overflow(gtk::Overflow::Visible);
        imp.list.set_overflow(gtk::Overflow::Visible);
        if let Some(animation) = imp.reflow_animation.get() {
            animation.pause();
            animation.set_value_from(0.0);
            animation.set_value_to(1.0);
            animation.set_initial_velocity(0.0);
            animation.play();
        }
        self.queue_draw();
    }

    /// Scrolls so that the tile `key` is at `y` again.
    fn keep_in_place(&self, key: TileKey, y: f32) {
        let imp = self.imp();
        let built: Vec<Built> = self.built_tiles().into_iter().map(|(b, _)| b).collect();
        let now = built
            .iter()
            .find(|b| b.key == key)
            .map(|b| b.at.y())
            .or_else(|| {
                // Not built: from a tile of its run that is.
                let (run, index) = key.place()?;
                let other = built
                    .iter()
                    .find(|b| b.key.place().is_some_and(|(r, _)| r == run))?;
                let (_, other_index) = other.key.place()?;
                let mut lattice = lattice(self.width(), imp.columns.get());
                lattice.pitch = self.row_pitch();
                Some(lattice.place(other.at, other_index, index).y())
            });
        if let Some(now) = now {
            let adjustment = imp.scroller.vadjustment();
            adjustment.set_value(adjustment.value() + f64::from(now - y));
        }
    }

    fn reflow_moved(&self, progress: f64) {
        let imp = self.imp();
        imp.reflow.borrow_mut().set_progress(progress);
        for row in imp
            .row_widgets
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
        {
            row.queue_draw();
        }
        self.queue_draw();
    }

    fn end_reflow(&self) {
        let imp = self.imp();
        if !imp.reflow.borrow().running() {
            return;
        }
        if let Some(animation) = imp.reflow_animation.get() {
            animation.pause();
        }
        imp.reflow.borrow_mut().finish();
        imp.scroller.set_overflow(gtk::Overflow::Hidden);
        imp.list.set_overflow(gtk::Overflow::Hidden);
        for row in imp
            .row_widgets
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
        {
            row.queue_draw();
        }
        self.queue_draw();
    }

    /// Clicks the first tile on screen (screenshot tests).
    pub fn click_first_tile(&self) {
        fn find(widget: &gtk::Widget) -> Option<gtk::Button> {
            if widget.has_css_class("grid-tile") {
                return widget.clone().downcast().ok();
            }
            let mut child = widget.first_child();
            while let Some(current) = child {
                if let Some(found) = find(&current) {
                    return Some(found);
                }
                child = current.next_sibling();
            }
            None
        }
        if let Some(button) = find(self.imp().list.upcast_ref()) {
            button.emit_clicked();
        }
    }

    /// The library's items.
    pub fn local_model(&self) -> Option<gio::ListModel> {
        self.imp().local.borrow().clone()
    }

    /// Adds a section after the library (and the sections added before):
    /// `title` with a `{}` for the count; `key` the boolean setting that
    /// keeps it open. Returns its index for `set_section`.
    pub fn add_section(&self, title: &str, key: &str) -> usize {
        let imp = self.imp();
        let settings = imp.settings.get_or_init(|| gio::Settings::new(APP_ID));
        settings.connect_changed(
            Some(key),
            glib::clone!(
                #[weak(rename_to = grid)]
                self,
                move |_, _| grid.rebuild_soon()
            ),
        );
        let mut sections = imp.sections.borrow_mut();
        sections.push(Section {
            title: title.to_owned(),
            key: key.to_owned(),
            items: Rc::default(),
            activate: None,
            needs_permission: false,
            dirty: false,
            header_row: glib::WeakRef::new(),
        });
        sections.len() - 1
    }

    /// A section's items (shown only when there are any, or with
    /// `needs_permission`, which asks to connect to Spotify again);
    /// `activate` opens one.
    pub fn set_section(
        &self,
        section: usize,
        items: Vec<ShelfItem>,
        needs_permission: bool,
        activate: impl Fn(usize) + 'static,
    ) {
        if let Some(s) = self.imp().sections.borrow_mut().get_mut(section) {
            s.items = Rc::new(items);
            s.dirty = true;
            s.needs_permission = needs_permission;
            s.activate = Some(Rc::new(activate));
        }
        self.rebuild_soon();
    }

    fn section_open(&self, section: usize) -> bool {
        let imp = self.imp();
        let key = imp.sections.borrow().get(section).map(|s| s.key.clone());
        match (imp.settings.get(), key) {
            (Some(settings), Some(key)) => settings.boolean(&key),
            _ => false,
        }
    }

    fn rebuild_soon(&self) {
        let imp = self.imp();
        if imp.rebuild_pending.replace(true) {
            return;
        }
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = grid)]
            self,
            move || {
                grid.imp().rebuild_pending.set(false);
                grid.rebuild();
            }
        ));
    }

    /// The rows for the current items and column count.
    fn rebuild(&self) {
        let imp = self.imp();
        let columns = imp.columns.get();
        if columns == 0 {
            // Not laid out yet: no rows rather than rows for a guess.
            return;
        }
        let chunks = |count: u32, make: &dyn Fn(u32, u32) -> Row| -> Vec<Row> {
            (0..count)
                .step_by(columns as usize)
                .map(|start| make(start, columns.min(count - start)))
                .collect()
        };
        let local = imp
            .local
            .borrow()
            .as_ref()
            .map_or(0, gio::ListModel::n_items);
        let counts: Vec<(u32, bool)> = imp
            .sections
            .borrow()
            .iter()
            .map(|s| (s.items.len() as u32, s.needs_permission))
            .collect();
        let mut rows = chunks(local, &|start, len| Row::Local { start, len });
        for (section, &(count, needs_permission)) in counts.iter().enumerate() {
            if count == 0 && !needs_permission {
                continue;
            }
            rows.push(Row::Header(section));
            if self.section_open(section) {
                rows.extend(chunks(count, &|start, len| Row::Section {
                    section,
                    start,
                    len,
                }));
            }
        }
        // A row with the same items is laid out anew for other columns
        // (with fewer items than columns, the row didn't change, and kept
        // the old columns' places: its tiles overlapped).
        let columns_changed = imp.built_columns.replace(columns) != columns;
        // Only what changed: rows that stay keep their widgets (no new
        // textures, focus kept); changed items change every row after them.
        let old = imp.shown.replace(rows.clone());
        let local_dirty = imp.local_dirty.replace(false);
        let dirty: Vec<bool> = imp
            .sections
            .borrow_mut()
            .iter_mut()
            .map(|s| std::mem::take(&mut s.dirty))
            .collect();
        // Other items in the tiles: they'd glide to the wrong places.
        if local_dirty || dirty.contains(&true) {
            self.end_reflow();
        }
        let keep = rows_kept(&old, &rows, local_dirty, &dirty, columns_changed);
        if let Some(store) = imp.rows.get() {
            // The changed rows that were there before show their new
            // lines (their widgets stay: new ones would build every tile
            // anew); only the count changes in the list.
            let shared = old.len().min(rows.len());
            for (position, row) in rows.iter().enumerate().take(shared).skip(keep) {
                if let Some(object) = store
                    .item(position as u32)
                    .and_downcast::<glib::BoxedAnyObject>()
                {
                    *object.borrow_mut::<Row>() = *row;
                }
            }
            let added: Vec<glib::BoxedAnyObject> = rows[shared..]
                .iter()
                .copied()
                .map(glib::BoxedAnyObject::new)
                .collect();
            store.splice(shared as u32, (old.len() - shared) as u32, &added);
            self.rebind(keep as u32..shared as u32);
        }
        // A header that stayed shows the new count and state.
        let headers: Vec<Option<GridRow>> = imp
            .sections
            .borrow()
            .iter()
            .map(|s| s.header_row.upgrade())
            .collect();
        for (section, row) in headers.into_iter().enumerate() {
            // Not when the row went on to show another section's header.
            if let Some(row) = row.filter(|r| r.imp().section.get() == section) {
                self.update_header(&row);
            }
        }
    }

    /// Binds the rows built at `positions` again (their lines changed).
    fn rebind(&self, positions: std::ops::Range<u32>) {
        let rows: Vec<GridRow> = self
            .imp()
            .row_widgets
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
            .collect();
        for widget in rows {
            let Some(item) = widget.imp().list_item.upgrade() else {
                continue;
            };
            if !positions.contains(&item.position()) {
                continue;
            }
            if let Some(object) = item.item().and_downcast::<glib::BoxedAnyObject>() {
                let row = *object.borrow::<Row>();
                self.bind_row(&widget, row);
            }
        }
    }

    fn bind_row(&self, widget: &GridRow, row: Row) {
        self.bind_row_near(widget, row, false);
    }

    /// Binds `widget` to `row`: with its tiles if it is `near` the screen
    /// or seems to be.
    fn bind_row_near(&self, widget: &GridRow, row: Row, near: bool) {
        let imp = self.imp();
        widget.imp().bound.set(Some(row));
        let columns = imp.columns.get() as usize;
        // GTK's list view keeps up to 200 rows built, most far off screen:
        // with all their tiles, 1,200 tiles were styled and measured in a
        // big library's first frame (100 ms). Those wait, as high as a row
        // of tiles, until the list lays them out on screen (`size_allocate`
        // fills them then, in the same frame).
        let waiting = !near
            && !matches!(row, Row::Header(_))
            && widget
                .imp()
                .list_item
                .upgrade()
                .is_some_and(|item| !self.is_near(item.position()));
        widget.set_waiting(waiting);
        if waiting {
            return;
        }
        match row {
            Row::Header(section) => {
                widget.ensure_header(self);
                widget.imp().section.set(section);
                if let Some(s) = imp.sections.borrow().get(section) {
                    s.header_row.set(Some(widget));
                }
                self.update_header(widget);
            }
            Row::Local { start, len } => {
                let Some(model) = imp.local.borrow().clone() else {
                    return;
                };
                let (Some(create), Some(bind), Some(activate)) =
                    (imp.create.get(), imp.bind.get(), imp.activate.get())
                else {
                    return;
                };
                widget.prepare(RowKind::Local, columns, Some(create), activate.clone());
                let items: Vec<Option<glib::Object>> = (0..columns as u32)
                    .map(|i| (i < len).then(|| model.item(start + i)).flatten())
                    .collect();
                widget.fill_local(items, bind);
            }
            Row::Section {
                section,
                start,
                len,
            } => {
                let Some((items, activate)) = imp
                    .sections
                    .borrow()
                    .get(section)
                    .map(|s| (s.items.clone(), s.activate.clone()))
                else {
                    return;
                };
                widget.imp().section.set(section);
                widget.fill_spotify(columns, &items, start as usize, len as usize, activate);
            }
        }
    }

    /// Whether the row at `position` seems to be on screen or near it:
    /// from the row heights, so only near the top, where the list placed
    /// the rows by their measured heights; further down, the list guesses
    /// the heights of rows it never measured, and a row the guess left
    /// waiting fills when it's laid out.
    fn is_near(&self, position: u32) -> bool {
        let imp = self.imp();
        let adjustment = imp.scroller.vadjustment();
        let page = if adjustment.page_size() > 0.0 {
            adjustment.page_size()
        } else {
            f64::from(self.height())
        };
        // Not measured yet: a row is at least as high as a cover, so this
        // fills every row that may be near, and a few more.
        let pitch = match imp.pitch.get() {
            0 => self.pitch_guess(),
            pitch => pitch,
        };
        let header = match imp.header_height.get() {
            0 => pitch,
            header => header,
        };
        let pitch = f64::from(pitch);
        let top = row_offset(
            &imp.shown.borrow(),
            position as usize,
            pitch,
            f64::from(header),
        );
        row_near(top, pitch, adjustment.value(), page)
    }

    /// Fills a row that waited, now laid out on screen.
    fn fill_waiting(&self, widget: &GridRow) {
        if let Some(row) = widget.imp().bound.get() {
            self.bind_row_near(widget, row, true);
        }
    }

    fn toggle_section(&self, section: usize) {
        let imp = self.imp();
        let key = imp.sections.borrow().get(section).map(|s| s.key.clone());
        if let (Some(settings), Some(key)) = (imp.settings.get(), key) {
            let _ = settings.set_boolean(&key, !settings.boolean(&key));
        }
    }

    /// The header's title and count, open/closed state (shown and told to
    /// screen readers) and the "connect again" note.
    fn update_header(&self, row: &GridRow) {
        let imp = self.imp();
        let row_imp = row.imp();
        let section = row_imp.section.get();
        let open = self.section_open(section);
        let Some((title, count, needs_permission)) = imp
            .sections
            .borrow()
            .get(section)
            .map(|s| (s.title.clone(), s.items.len(), s.needs_permission))
        else {
            return;
        };
        if let Some(content) = row_imp.header_content.borrow().as_ref() {
            content.set_label(&title.replace("{}", &count.to_string()));
            content.set_icon_name(if open {
                "pan-down-symbolic"
            } else {
                "pan-end-symbolic"
            });
        }
        if let Some(toggle) = row_imp.header_toggle.borrow().as_ref() {
            toggle.update_state(&[gtk::accessible::State::Expanded(Some(open))]);
        }
        if let Some(permission) = row_imp.header_permission.borrow().as_ref() {
            permission.set_visible(needs_permission && open);
        }
    }
}

impl Default for SectionedGrid {
    fn default() -> Self {
        glib::Object::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RowKind {
    #[default]
    None,
    Local,
    Header,
    Spotify,
}

mod row_imp {
    use super::*;

    /// A line of tiles (or the section header). It lays them out itself,
    /// each in the middle of an equal column and no wider than it wants
    /// (the cover size), and may get narrower than its tiles: the grid
    /// picks fewer columns then, so the window can shrink.
    #[derive(Default)]
    pub struct GridRow {
        pub kind: Cell<RowKind>,
        /// Each tile is a button around the tile widget.
        pub slots: RefCell<Vec<gtk::Button>>,
        /// The header, in a header row, and its parts that change.
        pub header: RefCell<Option<gtk::Widget>>,
        pub header_toggle: RefCell<Option<gtk::Button>>,
        pub header_content: RefCell<Option<adw::ButtonContent>>,
        pub header_permission: RefCell<Option<gtk::Box>>,
        /// What each library tile shows, for its click.
        pub items: RefCell<Vec<Option<glib::Object>>>,
        pub activate: RefCell<Option<Activate>>,
        /// The grid's column count now (tiles are sized by it, also before
        /// the rows are rebuilt for a new width).
        pub columns: RefCell<Option<Rc<Cell<u32>>>>,
        /// The section of a header or section row.
        pub section: Cell<usize>,
        /// The first section item of the row, and what opens one.
        pub spotify_start: Cell<usize>,
        pub spotify_activate: RefCell<Option<SpotifyActivate>>,
        /// What the row shows now, and the list's item it shows.
        pub bound: Cell<Option<Row>>,
        pub list_item: glib::WeakRef<gtk::ListItem>,
        /// Far from the screen: its tiles hidden (or not built yet) until
        /// the list lays it out on screen, as high as a row of tiles.
        pub waiting: Cell<bool>,
        /// The grid's reflow, and the grid (where tiles are drawn from).
        pub reflow: RefCell<Option<Rc<RefCell<Reflow>>>>,
        pub grid: glib::WeakRef<gtk::Widget>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GridRow {
        const NAME: &'static str = "JewelcaseGridRow";
        type Type = super::GridRow;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for GridRow {
        fn dispose(&self) {
            self.obj().clear();
        }
    }

    impl GridRow {
        /// As many columns as the grid has now, or as there are tiles
        /// (narrowing: until rebuilt, more tiles than columns share it).
        fn column_count(&self, slots: usize) -> i32 {
            let live = self
                .columns
                .borrow()
                .as_ref()
                .map_or(0, |c| c.get() as usize);
            live.max(slots).max(1) as i32
        }

        /// A tile's width in a column: its natural width (the cover size
        /// and padding), less where the column is narrower, never below
        /// its minimum; a list's line fills its column.
        fn slot_width(&self, slot: &gtk::Button, column: i32) -> i32 {
            let (narrowest, natural, _, _) = slot.measure(gtk::Orientation::Horizontal, -1);
            if self.obj().list_mode() {
                return column.max(narrowest);
            }
            column.min(natural).max(narrowest)
        }
    }

    impl WidgetImpl for GridRow {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let grid = self.grid.upgrade().and_downcast::<SectionedGrid>();
            if self.waiting.get() {
                let pitch = match grid.as_ref().map_or(0, |g| g.imp().pitch.get()) {
                    0 => grid.map_or_else(super::super::tile_size, |g| g.pitch_guess()),
                    pitch => pitch,
                };
                return match orientation {
                    gtk::Orientation::Horizontal => (0, 0, -1, -1),
                    _ => (pitch, pitch, -1, -1),
                };
            }
            if let Some(header) = self.header.borrow().as_ref() {
                let (min, natural, _, _) = header.measure(orientation, for_size);
                return match orientation {
                    gtk::Orientation::Horizontal => (0, natural, -1, -1),
                    _ => {
                        if let Some(grid) = grid {
                            grid.imp().header_height.set(natural);
                        }
                        (min, natural, -1, -1)
                    }
                };
            }
            let slots = self.slots.borrow();
            let count = self.column_count(slots.len());
            match orientation {
                gtk::Orientation::Horizontal => {
                    let natural = slots
                        .iter()
                        .map(|s| s.measure(orientation, -1).1)
                        .max()
                        .unwrap_or(0);
                    (0, natural * count, -1, -1)
                }
                _ => {
                    let (mut min, mut natural) = (0, 0);
                    for slot in slots.iter() {
                        let width = if for_size < 0 {
                            -1
                        } else {
                            self.slot_width(slot, for_size / count)
                        };
                        let (m, n, _, _) = slot.measure(orientation, width);
                        min = min.max(m);
                        natural = natural.max(n);
                    }
                    if let Some(grid) = grid.filter(|_| natural > 0 && for_size >= 0) {
                        grid.imp().pitch.set(natural);
                    }
                    (min, natural, -1, -1)
                }
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if self.waiting.get() {
                // Laid out: on screen (the list leaves the rows it keeps
                // off screen unallocated). Filled now, drawn in this frame.
                let grid = self.grid.upgrade().and_downcast::<SectionedGrid>();
                match grid {
                    Some(grid) if height > 0 => grid.fill_waiting(&self.obj()),
                    _ => return,
                }
                if self.waiting.get() {
                    return;
                }
            }
            if let Some(header) = self.header.borrow().as_ref() {
                header.allocate(width, height, baseline, None);
                return;
            }
            let slots = self.slots.borrow();
            let count = self.column_count(slots.len());
            let column = width / count;
            // More tiles than the grid has columns now: until the rows are
            // rebuilt (a frame or two), the tiles keep their size (they're
            // drawn where they were, see grid_reflow.rs).
            let stale = count as usize == slots.len()
                && self
                    .columns
                    .borrow()
                    .as_ref()
                    .is_some_and(|c| (c.get() as usize) < slots.len());
            for (index, slot) in slots.iter().enumerate() {
                // Never below the tile's own minimum (it'd overflow into
                // the next column only while the grid picks fewer columns).
                let slot_width = if stale {
                    slot.measure(gtk::Orientation::Horizontal, -1).1
                } else {
                    self.slot_width(slot, column)
                };
                let x = column * index as i32 + ((column - slot_width) / 2).max(0);
                let transform =
                    gtk::gsk::Transform::new().translate(&gtk::graphene::Point::new(x as f32, 0.0));
                slot.allocate(slot_width, height, -1, Some(transform));
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let reflow = self.reflow.borrow().clone();
            let grid = self.grid.upgrade();
            let (Some(reflow), Some(grid)) = (reflow, grid) else {
                self.parent_snapshot(snapshot);
                return;
            };
            let reflow = reflow.borrow();
            if !reflow.running() || self.bound.get().is_none() {
                self.parent_snapshot(snapshot);
                return;
            }
            // Each tile where it is on its way (grid_reflow.rs).
            for (key, tile) in obj.tiles() {
                let Some(bounds) = tile.compute_bounds(&grid) else {
                    obj.snapshot_child(&tile, snapshot);
                    continue;
                };
                let (at, opacity) = reflow.drawn(key, bounds.top_left());
                snapshot.save();
                snapshot.translate(&graphene::Point::new(
                    at.x() - bounds.x(),
                    at.y() - bounds.y(),
                ));
                if opacity < 1.0 {
                    snapshot.push_opacity(f64::from(opacity));
                }
                obj.snapshot_child(&tile, snapshot);
                if opacity < 1.0 {
                    snapshot.pop();
                }
                snapshot.restore();
            }
        }
    }
}

glib::wrapper! {
    pub struct GridRow(ObjectSubclass<row_imp::GridRow>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for GridRow {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl GridRow {
    /// Whether the grid is shown as a list.
    fn list_mode(&self) -> bool {
        self.imp()
            .grid
            .upgrade()
            .and_downcast::<SectionedGrid>()
            .is_some_and(|g| g.is_list())
    }

    /// The tiles shown (or the header), each with what it shows.
    fn tiles(&self) -> Vec<(TileKey, gtk::Widget)> {
        let imp = self.imp();
        let slots = |key: &dyn Fn(u32) -> TileKey, len: u32| -> Vec<(TileKey, gtk::Widget)> {
            imp.slots
                .borrow()
                .iter()
                .take(len as usize)
                .enumerate()
                .filter(|(_, s)| s.is_visible())
                .map(|(i, s)| (key(i as u32), s.clone().upcast()))
                .collect()
        };
        match imp.bound.get() {
            None => Vec::new(),
            Some(Row::Header(section)) => imp
                .header
                .borrow()
                .iter()
                .map(|h| (TileKey::Header(section), h.clone()))
                .collect(),
            Some(Row::Local { start, len }) => slots(&|i| TileKey::Local(start + i), len),
            Some(Row::Section {
                section,
                start,
                len,
            }) => slots(&|i| TileKey::Section(section, start + i), len),
        }
    }

    /// Hides the tiles while far from the screen (`waiting`); the binding
    /// that comes near shows them again.
    fn set_waiting(&self, waiting: bool) {
        let imp = self.imp();
        if imp.waiting.replace(waiting) == waiting {
            return;
        }
        if waiting {
            if imp.kind.get() == RowKind::Header {
                // A header's widgets aren't a tile row's: made anew.
                self.clear();
                imp.kind.set(RowKind::None);
            }
            for slot in imp.slots.borrow().iter() {
                slot.set_visible(false);
            }
        }
        self.queue_resize();
    }

    fn clear(&self) {
        let imp = self.imp();
        for slot in imp.slots.take() {
            slot.unparent();
        }
        if let Some(header) = imp.header.take() {
            header.unparent();
        }
        imp.header_toggle.replace(None);
        imp.header_content.replace(None);
        imp.header_permission.replace(None);
    }

    /// `columns` tile buttons of `kind`: the row's own when they are (as
    /// many as are needed: the columns changed, and every row with them).
    fn prepare(&self, kind: RowKind, columns: usize, create: Option<&Create>, activate: Activate) {
        let imp = self.imp();
        imp.activate.replace(Some(activate));
        if imp.kind.get() != kind {
            self.clear();
            imp.kind.set(kind);
        }
        let mut slots = imp.slots.take();
        if slots.len() == columns {
            imp.slots.replace(slots);
            return;
        }
        for extra in slots.drain(columns.min(slots.len())..) {
            extra.unparent();
        }
        for index in slots.len()..columns {
            let button = gtk::Button::builder()
                .css_classes(["flat", "grid-tile"])
                .build();
            if let Some(create) = create {
                button.set_child(Some(&create(self.list_mode())));
            }
            // Spotify's tiles: their names in full, only when cut off
            // (library tiles have their own).
            super::tooltip_when_cut(&button);
            button.connect_clicked(glib::clone!(
                #[weak(rename_to = row)]
                self,
                move |_| row.clicked(index)
            ));
            button.set_parent(self);
            slots.push(button);
        }
        imp.slots.replace(slots);
        self.queue_resize();
    }

    fn clicked(&self, index: usize) {
        let imp = self.imp();
        match imp.kind.get() {
            RowKind::Local => {
                let item = imp.items.borrow().get(index).cloned().flatten();
                let activate = imp.activate.borrow().clone();
                if let (Some(item), Some(activate)) = (item, activate) {
                    activate(&item);
                }
            }
            RowKind::Spotify => {
                let activate = imp.spotify_activate.borrow().clone();
                if let Some(activate) = activate {
                    activate(imp.spotify_start.get() + index);
                }
            }
            _ => {}
        }
    }

    fn fill_local(&self, items: Vec<Option<glib::Object>>, bind: &Bind) {
        let imp = self.imp();
        for (button, item) in imp.slots.borrow().iter().zip(&items) {
            // Empty places at the end: hidden (not announced), the row's
            // layout keeps the tiles their width.
            button.set_visible(item.is_some());
            if let (Some(item), Some(child)) = (item, button.child()) {
                bind(&child, item);
            }
        }
        imp.items.replace(items);
    }

    fn fill_spotify(
        &self,
        columns: usize,
        items: &[ShelfItem],
        start: usize,
        len: usize,
        activate: Option<SpotifyActivate>,
    ) {
        let imp = self.imp();
        let list = self.list_mode();
        self.prepare(RowKind::Spotify, columns, None, Rc::new(|_| {}));
        imp.spotify_start.set(start);
        imp.spotify_activate.replace(activate);
        for (index, button) in imp.slots.borrow().iter().enumerate() {
            let item = (index < len).then(|| items.get(start + index)).flatten();
            button.set_visible(item.is_some());
            match item {
                Some(item) => {
                    button.set_child(Some(&tile_content(item, list).0));
                }
                None => button.set_child(None::<&gtk::Widget>),
            }
        }
    }

    /// A section's header (built once per row widget, then only updated,
    /// so the toggle keeps the focus): the open/close toggle and, when the
    /// login lacks the permission, a way to connect again.
    fn ensure_header(&self, grid: &SectionedGrid) {
        let imp = self.imp();
        if imp.kind.get() == RowKind::Header && imp.header.borrow().is_some() {
            return;
        }
        self.clear();
        imp.kind.set(RowKind::Header);
        let header = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["grid-section-header"])
            .build();
        let content = adw::ButtonContent::new();
        let toggle = gtk::Button::builder()
            .child(&content)
            .halign(gtk::Align::Start)
            .css_classes(["flat", "heading"])
            .build();
        toggle.connect_clicked(glib::clone!(
            #[weak]
            grid,
            #[weak(rename_to = row)]
            self,
            move |_| grid.toggle_section(row.imp().section.get())
        ));
        header.append(&toggle);
        let permission = gtk::Box::builder().spacing(12).margin_start(12).build();
        permission.append(
            &gtk::Label::builder()
                .label(gettext(
                    "Connect to Spotify again to allow Jewelcase to read your saved albums and followed artists.",
                ))
                .wrap(true)
                .xalign(0.0)
                .hexpand(true)
                .css_classes(["dim-label"])
                .build(),
        );
        let button = gtk::Button::builder()
            .label(gettext("_Connect Again"))
            .use_underline(true)
            .valign(gtk::Align::Center)
            .css_classes(["pill"])
            .build();
        button.connect_clicked(|_| {
            let spotify = JewelcaseApplication::get().spotify();
            glib::spawn_future_local(async move { spotify.connect().await });
        });
        permission.append(&button);
        header.append(&permission);
        header.set_parent(self);
        imp.header.replace(Some(header.upcast()));
        imp.header_toggle.replace(Some(toggle));
        imp.header_content.replace(Some(content));
        imp.header_permission.replace(Some(permission));
        self.queue_resize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The library's rows by their count, the sections' after them with
    /// their headers' height.
    #[test]
    fn a_row_starts_after_the_rows_before_it() {
        let rows = [
            Row::Local { start: 0, len: 4 },
            Row::Local { start: 4, len: 2 },
            Row::Header(0),
            Row::Section {
                section: 0,
                start: 0,
                len: 4,
            },
            Row::Header(1),
        ];
        assert_eq!(row_offset(&rows, 0, 200.0, 50.0), 0.0);
        assert_eq!(row_offset(&rows, 2, 200.0, 50.0), 400.0);
        assert_eq!(row_offset(&rows, 3, 200.0, 50.0), 450.0);
        assert_eq!(row_offset(&rows, 4, 200.0, 50.0), 650.0);
    }

    /// A screenful: the columns that fit, and a row more than fits.
    #[test]
    fn a_screenful_of_tiles() {
        // 1,000 wide: (1000 - 24) / 200 = 4 columns; 700 high: 3 rows + 1.
        assert_eq!(tiles_on_screen(1000, 700, 200, 200), 16);
        // Not laid out: one column, one row.
        assert_eq!(tiles_on_screen(0, 0, 200, 200), 1);
        // A list: 3 columns of lines, 10 lines + 1.
        assert_eq!(tiles_on_screen(1000, 700, LIST_COLUMN, LIST_ROW), 33);
    }

    /// Rows within a page of the screen get their tiles; further ones wait.
    #[test]
    fn rows_within_a_page_of_the_screen_are_near() {
        // Scrolled 1,000 down, 500 shown: near from 500 to 2,000.
        assert!(row_near(1200.0, 200.0, 1000.0, 500.0));
        assert!(row_near(350.0, 200.0, 1000.0, 500.0));
        assert!(row_near(2000.0, 200.0, 1000.0, 500.0));
        assert!(!row_near(250.0, 200.0, 1000.0, 500.0));
        assert!(!row_near(2001.0, 200.0, 1000.0, 500.0));
    }

    /// A grid too narrow for two columns of covers has one, so no tile is
    /// cut off by the window's edge (360 px window, 160 px covers: 202 px
    /// a column).
    #[test]
    fn a_narrow_grid_has_one_column() {
        assert_eq!(columns(360, 178), 1);
        assert_eq!(columns(2 * 178 + 2 * PADDING, 178), 2);
        assert_eq!(columns(0, 178), 1);
    }

    /// Two playlists in a row of eight columns, then of two: the row is
    /// the same line ("items 0 and 1"), but its tiles were left in the
    /// eight columns' places, on top of each other.
    #[test]
    fn a_short_row_is_laid_out_again_for_other_columns() {
        let rows = [
            Row::Local { start: 0, len: 2 },
            Row::Header(0),
            Row::Section {
                section: 0,
                start: 0,
                len: 1,
            },
        ];
        assert_eq!(rows_kept(&rows, &rows, false, &[false], false), 3);
        assert_eq!(rows_kept(&rows, &rows, false, &[false], true), 0);
        // Changed items: their rows and every row after them.
        assert_eq!(rows_kept(&rows, &rows, true, &[false], false), 0);
        assert_eq!(rows_kept(&rows[1..], &rows[1..], false, &[true], false), 1);
    }
}
