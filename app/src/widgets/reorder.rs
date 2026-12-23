//! Drag and drop reordering for list rows (queue, playlists), animated:
//! the row under the pointer opens a gap where the dragged one would land,
//! and the dragged row fades while it's carried (styles in style.css).

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

/// A row's place in its list now, or `None` once it's gone.
type Index = Rc<dyn Fn() -> Option<u32>>;

/// The row being dragged.
struct Dragged {
    /// Its list: a drop only counts there (an index means nothing in
    /// another, the queue's in a playlist).
    list: glib::WeakRef<gtk::Widget>,
    index: Index,
}

thread_local! {
    static DRAGGED: RefCell<Option<Dragged>> = const { RefCell::new(None) };
}

/// The list `row` is in: a list box, or a list view (whose rows' content
/// carries the drag, see `attach_item`).
fn list_of(row: &gtk::Widget) -> Option<gtk::Widget> {
    row.ancestor(gtk::ListBox::static_type())
        .or_else(|| row.ancestor(gtk::ListView::static_type()))
}

/// `row`, now at `index`, is being dragged.
fn pick_up(row: &gtk::Widget, index: Index) {
    let list = glib::WeakRef::new();
    list.set(list_of(row).as_ref());
    DRAGGED.set(Some(Dragged { list, index }));
}

/// The place of the row being dragged in `row`'s list; `None` if it comes
/// from another list. Asked at the drop: a song that ends during the drag
/// leaves the queue, and those behind it move up.
fn dragged_index(row: &gtk::Widget) -> Option<u32> {
    let index = DRAGGED.with_borrow(|dragged| {
        let dragged = dragged.as_ref()?;
        let list = dragged.list.upgrade()?;
        (Some(list) == list_of(row)).then(|| dragged.index.clone())
    })?;
    index()
}

/// Makes `row` draggable and a drop target; `index()` is its place (asked
/// each time: rows may be kept when others come and go), `None` once it's
/// gone. `on_move(from,
/// to)` gets the final index of the moved row, as for "remove, then
/// insert". Alt+Up and Alt+Down move it too, for the keyboard; the focus
/// follows.
pub fn attach(
    row: &gtk::ListBoxRow,
    index: impl Fn() -> Option<u32> + 'static,
    on_move: impl Fn(u32, u32) + 'static,
) {
    let on_move = Rc::new(on_move);
    let index: Index = Rc::new(index);
    keyboard(row, index.clone(), on_move.clone());
    let last = row.downgrade();
    drag_and_drop(
        row.upcast_ref(),
        index,
        Rc::new(move || {
            last.upgrade()
                .is_some_and(|row| row.next_sibling().is_none())
        }),
        on_move,
    );
}

/// `attach` for a row of a list view: `item` is the row's content (the
/// list view's own row widgets are reused for other items). `is_last()`:
/// it's the list's last row. For the keyboard, see `attach_list_keys`.
pub fn attach_item(
    item: &gtk::Widget,
    index: impl Fn() -> Option<u32> + 'static,
    is_last: impl Fn() -> bool + 'static,
    on_move: impl Fn(u32, u32) + 'static,
) {
    drag_and_drop(item, Rc::new(index), Rc::new(is_last), Rc::new(on_move));
}

fn drag_and_drop(
    row: &gtk::Widget,
    index: Index,
    is_last: Rc<dyn Fn() -> bool>,
    on_move: Rc<dyn Fn(u32, u32)>,
) {
    let drag = gtk::DragSource::builder()
        .actions(gdk::DragAction::MOVE)
        .build();
    let drag_index = index.clone();
    drag.connect_prepare(move |_, _, _| {
        // The value only says that it's a row: the drop asks for its place.
        drag_index().map(|index| gdk::ContentProvider::for_value(&index.to_value()))
    });
    let drag_index = index.clone();
    drag.connect_drag_begin(glib::clone!(
        #[weak]
        row,
        move |source, _| {
            let paintable = gtk::WidgetPaintable::new(Some(&row));
            source.set_icon(Some(&paintable), 24, 24);
            row.add_css_class("dragging");
            pick_up(&row, drag_index.clone());
        }
    ));
    drag.connect_drag_end(glib::clone!(
        #[weak_allow_none]
        row,
        move |_, _, _| {
            if let Some(row) = row {
                row.remove_css_class("dragging");
            }
            release_sheet();
            DRAGGED.set(None);
        }
    ));
    row.add_controller(drag);

    let drop = gtk::DropTarget::new(u32::static_type(), gdk::DragAction::MOVE);
    // The gap opens above the row under the pointer; only the last row
    // also offers "after it", in its lower quarter. One direction per row
    // keeps rows from flipping back and forth as the pointer moves.
    let after = move |row: &gtk::Widget, y: f64| is_last() && y > f64::from(row.height()) * 0.75;
    let after = Rc::new(after);
    let gap_after = after.clone();
    let update_gap = glib::clone!(
        #[weak]
        row,
        #[upgrade_or]
        gdk::DragAction::empty(),
        move |y: f64| {
            if dragged_index(&row).is_none() {
                return gdk::DragAction::empty();
            }
            set_gap(&row, Some(!gap_after(&row, y)));
            gdk::DragAction::MOVE
        }
    );
    let on_enter = update_gap.clone();
    drop.connect_enter(move |_, _, y| on_enter(y));
    drop.connect_motion(move |_, _, y| update_gap(y));
    drop.connect_leave(glib::clone!(
        #[weak]
        row,
        move |_| set_gap(&row, None)
    ));
    drop.connect_drop(glib::clone!(
        #[weak]
        row,
        #[upgrade_or]
        false,
        move |_, _, _, y| {
            let place_after = after(&row, y);
            set_gap(&row, None);
            let Some((from, index)) = dragged_index(&row).zip(index()) else {
                return false;
            };
            let mut to = if place_after { index + 1 } else { index };
            if from < to {
                to -= 1;
            }
            if from != to {
                on_move(from, to);
            }
            true
        }
    ));
    row.add_controller(drop);
}

/// Opens a gap above (`Some(true)`) or below the row, or closes it.
fn set_gap(row: &gtk::Widget, gap: Option<bool>) {
    row.remove_css_class("drop-before");
    row.remove_css_class("drop-after");
    match gap {
        Some(true) => row.add_css_class("drop-before"),
        Some(false) => row.add_css_class("drop-after"),
        None => {}
    }
}

thread_local! {
    /// The sheet held by `hold_sheet`, so it's let go also when the row
    /// that held it has left the window (a moved queue row is rebuilt).
    static HELD_SHEET: RefCell<glib::WeakRef<adw::BottomSheet>> = RefCell::default();
}

/// While a row is pressed or dragged inside the player sheet, the sheet
/// mustn't take the drag as "swipe down to close".
pub fn hold_sheet(widget: &impl IsA<gtk::Widget>, hold: bool) {
    if !hold {
        release_sheet();
        return;
    }
    if let Some(sheet) = widget
        .ancestor(adw::BottomSheet::static_type())
        .and_downcast::<adw::BottomSheet>()
    {
        sheet.set_can_close(false);
        HELD_SHEET.with_borrow_mut(|held| held.set(Some(&sheet)));
    }
}

/// Lets go of a held sheet. Every press in the window does this first
/// (window.rs): a release that went elsewhere (a menu) doesn't leave the
/// sheet unable to close.
pub fn release_sheet() {
    if let Some(sheet) = HELD_SHEET.with_borrow_mut(|held| {
        let sheet = held.upgrade();
        held.set(None);
        sheet
    }) {
        sheet.set_can_close(true);
    }
}

/// Holds the sheet from the press on a row of `list` until the release
/// (or the end of a drag, see `attach`).
pub fn guard_sheet(list: &gtk::ListBox) {
    let legacy = gtk::EventControllerLegacy::new();
    legacy.set_propagation_phase(gtk::PropagationPhase::Capture);
    legacy.connect_event(|controller, event| {
        let widget = controller.widget();
        match event.event_type() {
            gdk::EventType::ButtonPress | gdk::EventType::TouchBegin => {
                if let Some(widget) = &widget {
                    hold_sheet(widget, true);
                }
            }
            gdk::EventType::ButtonRelease
            | gdk::EventType::TouchEnd
            | gdk::EventType::TouchCancel => {
                if let Some(widget) = &widget {
                    hold_sheet(widget, false);
                }
            }
            _ => {}
        }
        glib::Propagation::Proceed
    });
    list.add_controller(legacy);
}

/// Alt+Up/Down: the row one place up or down, then focused again (the
/// list is rebuilt).
fn keyboard(row: &gtk::ListBoxRow, index: Index, on_move: Rc<dyn Fn(u32, u32)>) {
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        row,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, modifiers| {
            if !modifiers.contains(gdk::ModifierType::ALT_MASK) {
                return glib::Propagation::Proceed;
            }
            let last = row
                .parent()
                .and_downcast::<gtk::ListBox>()
                .map_or(0, |list| {
                    let mut count = 0;
                    while list.row_at_index(count).is_some() {
                        count += 1;
                    }
                    count.max(1) - 1
                });
            let Some(index) = index() else {
                return glib::Propagation::Proceed;
            };
            let to = match key {
                gdk::Key::Up if index > 0 => index - 1,
                gdk::Key::Down if (index as i32) < last => index + 1,
                gdk::Key::Up | gdk::Key::Down => return glib::Propagation::Stop,
                _ => return glib::Propagation::Proceed,
            };
            let list = row.parent().and_downcast::<gtk::ListBox>();
            // Not past the queue's current song.
            let fixed = list
                .as_ref()
                .and_then(|l| l.row_at_index(to as i32))
                .is_some_and(|r| r.has_css_class("now-playing"));
            if fixed {
                return glib::Propagation::Stop;
            }
            on_move(index, to);
            if let Some(list) = list {
                glib::idle_add_local_once(move || {
                    if let Some(moved) = list.row_at_index(to as i32) {
                        moved.grab_focus();
                    }
                });
            }
            glib::Propagation::Stop
        }
    ));
    row.add_controller(keys);
}

/// Alt+Up/Down in a list view, whose focus is on its own row widgets:
/// `focused()` gives the focused row's index and the number of rows (or
/// `None`: not a row that moves); `focus(index)` focuses a row again once
/// the list has changed.
pub fn attach_list_keys(
    list: &gtk::ListView,
    focused: impl Fn() -> Option<(u32, u32)> + 'static,
    on_move: impl Fn(u32, u32) + 'static,
    focus: impl Fn(u32) + 'static,
) {
    let focus = Rc::new(focus);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, modifiers| {
        if !modifiers.contains(gdk::ModifierType::ALT_MASK)
            || !matches!(key, gdk::Key::Up | gdk::Key::Down)
        {
            return glib::Propagation::Proceed;
        }
        let Some((index, count)) = focused() else {
            return glib::Propagation::Proceed;
        };
        let to = match key {
            gdk::Key::Up if index > 0 => index - 1,
            gdk::Key::Down if index + 1 < count => index + 1,
            _ => return glib::Propagation::Stop,
        };
        on_move(index, to);
        let focus = focus.clone();
        glib::idle_add_local_once(move || focus(to));
        glib::Propagation::Stop
    });
    list.add_controller(keys);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A song that ends while another is dragged leaves the queue: the
    /// drop moved the song behind the dragged one.
    #[test]
    fn the_dragged_rows_place_is_the_one_at_the_drop() {
        crate::gtk_test::run(|| {
            let list = gtk::ListBox::new();
            let rows: Vec<gtk::ListBoxRow> = (0..5).map(|_| gtk::ListBoxRow::new()).collect();
            for row in &rows {
                list.append(row);
            }
            let dragged = rows[3].downgrade();
            pick_up(
                rows[3].upcast_ref(),
                Rc::new(move || u32::try_from(dragged.upgrade()?.index()).ok()),
            );
            assert_eq!(dragged_index(rows[4].upcast_ref()), Some(3));
            list.remove(&rows[0]);
            assert_eq!(dragged_index(rows[4].upcast_ref()), Some(2));

            // In another list the place means nothing.
            let other = gtk::ListBoxRow::new();
            gtk::ListBox::new().append(&other);
            assert_eq!(dragged_index(other.upcast_ref()), None);

            // The dragged song itself left: nothing to move.
            list.remove(&rows[3]);
            assert_eq!(dragged_index(rows[4].upcast_ref()), None);
            DRAGGED.set(None);
        });
    }

    /// A queue row moved by a drag is rebuilt: the row that held the sheet
    /// has left the window when the drag ends, and the sheet must still be
    /// let go (it couldn't close on a click beside it until a restart).
    #[test]
    fn a_sheet_held_by_a_row_that_left_is_let_go() {
        crate::gtk_test::run(|| {
            let sheet = adw::BottomSheet::new();
            let list = gtk::ListBox::new();
            let row = gtk::ListBoxRow::new();
            list.append(&row);
            sheet.set_sheet(Some(&list));

            hold_sheet(&row, true);
            assert!(!sheet.can_close());
            list.remove(&row);
            hold_sheet(&row, false);
            assert!(sheet.can_close());

            // A release that never came: the next press lets go.
            let other = gtk::ListBoxRow::new();
            list.append(&other);
            hold_sheet(&other, true);
            release_sheet();
            assert!(sheet.can_close());
        });
    }
}
