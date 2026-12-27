//! "Add to Playlist…" and the name dialog for new or renamed playlists.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use adw::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::glib;

use crate::application::JewelcaseApplication;
use crate::objects::PlaylistObject;

/// Asks for a playlist name; `None` if cancelled or empty.
pub async fn ask_name(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    initial: &str,
    confirm: &str,
) -> Option<String> {
    ask_name_with_option(parent, heading, initial, confirm, None)
        .await
        .map(|(name, _)| name)
}

/// Like `ask_name`, with a check box (`option`: its label and default).
pub async fn ask_name_with_option(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    initial: &str,
    confirm: &str,
    option: Option<(&str, bool)>,
) -> Option<(String, bool)> {
    let entry = gtk::Entry::builder()
        .text(initial)
        .activates_default(true)
        .build();
    let check = option.map(|(label, active)| {
        gtk::CheckButton::builder()
            .label(label)
            .active(active)
            .build()
    });
    let extra = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .build();
    extra.append(&entry);
    if let Some(check) = &check {
        extra.append(check);
    }
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .extra_child(&extra)
        .close_response("cancel")
        .default_response("ok")
        .build();
    dialog.add_responses(&[("cancel", &gettext("_Cancel")), ("ok", confirm)]);
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    let update = glib::clone!(
        #[weak]
        dialog,
        move |entry: &gtk::Entry| {
            dialog.set_response_enabled("ok", !entry.text().trim().is_empty());
        }
    );
    update(&entry);
    entry.connect_changed(update);
    entry.grab_focus();
    let response = dialog.choose_future(Some(parent)).await;
    let name = entry.text().trim().to_owned();
    let checked = check.is_some_and(|c| c.is_active());
    (response == "ok" && !name.is_empty()).then_some((name, checked))
}

/// Saves `tracks` as a new playlist `name`; if one with that name exists,
/// asks whether to add them to it instead (or create another anyway).
pub async fn create_or_add(parent: &impl IsA<gtk::Widget>, name: &str, tracks: &[i64]) {
    let library = JewelcaseApplication::get().library();
    let existing = {
        let store = library.playlists();
        (0..store.n_items())
            .filter_map(|i| store.item(i).and_downcast::<PlaylistObject>())
            // A new playlist of that name isn't Liked Songs.
            .filter(|p| !p.playlist().is_liked_songs())
            .find(|p| p.playlist().name.trim().to_lowercase() == name.trim().to_lowercase())
    };
    let Some(existing) = existing else {
        library.create_playlist(name, tracks);
        return;
    };
    let dialog = adw::AlertDialog::builder()
        // Translators: {} is a playlist name.
        .heading(gettext("“{}” Already Exists").replace("{}", &existing.playlist().name))
        .body(gettext(
            "Add the songs to that playlist, or create another playlist with the same name?",
        ))
        .close_response("cancel")
        .default_response("add")
        .build();
    dialog.add_responses(&[
        ("cancel", &gettext("_Cancel")),
        ("new", &gettext("Create _New")),
        ("add", &gettext("_Add to Playlist")),
    ]);
    dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
    match dialog.choose_future(Some(parent)).await.as_str() {
        "add" => library.add_to_playlist(existing.id(), tracks, true),
        "new" => {
            library.create_playlist(name, tracks);
        }
        _ => {}
    }
}

/// The setting that keeps the list's order (see `sorting::compare_picker`).
const SORT_KEY: &str = "playlist-picker-sort";

/// Lets the user pick a playlist (or create one) for `tracks`: a popover
/// at `parent` (the button or row it was chosen from), closed by a click
/// beside it like Jewelcase's other menus (a dialog stayed open).
pub fn show(parent: &impl IsA<gtk::Widget>, tracks: Vec<i64>) {
    if tracks.is_empty() {
        return;
    }
    // New Playlist's questions: over the window (the popover is closed by
    // then, and a row it pointed at may be gone).
    let Some(window) = parent.root().and_upcast::<gtk::Widget>() else {
        return;
    };
    let library = JewelcaseApplication::get().library();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .css_classes(["boxed-list"])
        .build();
    let new_row = adw::ActionRow::builder()
        .title(gettext("New Playlist…"))
        .activatable(true)
        .build();
    new_row.add_prefix(&gtk::Image::from_icon_name("list-add-symbolic"));
    list.append(&new_row);
    // The songs' entries in each playlist (as themselves, or as their
    // Spotify versions), and which songs those are.
    let mut entries: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut has: HashMap<i64, HashSet<i64>> = HashMap::new();
    if let Some(db) = library.db() {
        for track in &tracks {
            for (playlist, entry) in db.song_entries(*track, None).unwrap_or_default() {
                entries.entry(playlist).or_default().push(entry);
                has.entry(playlist).or_default().insert(*track);
            }
        }
    }
    let playlists: Vec<PlaylistObject> = {
        let store = library.playlists();
        (0..store.n_items())
            .filter_map(|i| store.item(i).and_downcast::<PlaylistObject>())
            .collect()
    };
    // Each playlist's row, made once; the sort only orders them.
    let mut rows: Vec<(i64, adw::ActionRow)> = Vec::new();
    // What they're sorted by: has some of the songs, is Liked Songs, name,
    // last change.
    let mut keys: Vec<(bool, bool, String, i64)> = Vec::new();
    for playlist in &playlists {
        let info = playlist.playlist();
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .activatable(true)
            .build();
        row.set_title(&info.name);
        let count = crate::format::song_count(info.item_count);
        let had = has.get(&playlist.id());
        let n = had.map_or(0, HashSet::len);
        let subtitle = if n == 0 {
            count
        } else if missing_from(had, &tracks).is_empty() {
            let (note, tooltip) = if tracks.len() == 1 {
                (
                    gettext("Has this song"),
                    gettext("Remove the Song From This Playlist"),
                )
            } else {
                (
                    gettext("Has all of these songs"),
                    gettext("Remove the Songs From This Playlist"),
                )
            };
            row.add_suffix(
                &gtk::Image::builder()
                    .icon_name("object-select-symbolic")
                    .css_classes(["accent"])
                    .build(),
            );
            row.set_tooltip_text(Some(&tooltip));
            format!("{note} · {count}")
        } else {
            // Translators: {} is a number of songs, e.g. "Has 3 of these songs".
            let note = ngettext("Has {} of these songs", "Has {} of these songs", n as u32)
                .replace("{}", &n.to_string());
            row.set_tooltip_text(Some(&gettext("Add the Songs It Doesn't Have Yet")));
            format!("{note} · {count}")
        };
        row.set_subtitle(&subtitle);
        keys.push((
            n > 0,
            info.is_liked_songs(),
            info.name.clone(),
            info.modified,
        ));
        rows.push((playlist.id(), row));
    }
    let rows = Rc::new(rows);

    // The playlists that have some of the songs first (choosing one that
    // has them all removes them), each group in the chosen order.
    let arrange = {
        let list = list.clone();
        let rows = rows.clone();
        move |sort: &str| {
            let key = |i: usize| crate::sorting::PickerKey {
                has: keys[i].0,
                liked: keys[i].1,
                name: &keys[i].2,
                changed: keys[i].3,
            };
            let mut order: Vec<usize> = (0..rows.len()).collect();
            order.sort_by(|&a, &b| crate::sorting::compare_picker(sort, &key(a), &key(b)));
            for (_, row) in rows.iter() {
                if row.parent().is_some() {
                    list.remove(row);
                }
            }
            for i in order {
                list.append(&rows[i].1);
            }
        }
    };
    let settings = gtk::gio::Settings::new(crate::config::APP_ID);
    let sort = settings.string(SORT_KEY);
    arrange(&sort);
    // The sort menu, as the playlist panel's: by what, and reversed.
    let actions = sort_actions(&sort, move |sort| {
        // Remembered for the next time.
        let _ = settings.set_string(SORT_KEY, sort);
        arrange(sort);
    });
    let sort_menu = gtk::gio::Menu::new();
    let by_section = gtk::gio::Menu::new();
    for (label, target) in [
        (gettext("Last _Changed"), "changed"),
        (gettext("_Name"), "name"),
    ] {
        let item = gtk::gio::MenuItem::new(Some(&label), None);
        item.set_action_and_target_value(Some("picker.by"), Some(&target.to_variant()));
        by_section.append_item(&item);
    }
    sort_menu.append_section(None, &by_section);
    let reverse_section = gtk::gio::Menu::new();
    reverse_section.append(Some(&gettext("_Reverse Order")), Some("picker.reversed"));
    sort_menu.append_section(None, &reverse_section);
    let sort_button = gtk::MenuButton::builder()
        .icon_name("view-sort-descending-symbolic")
        .tooltip_text(gettext("Sort"))
        .menu_model(&sort_menu)
        .css_classes(["flat", "circular"])
        .build();

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    content.insert_action_group("picker", Some(&actions));
    let title = gtk::CenterBox::new();
    title.set_center_widget(Some(
        &gtk::Label::builder()
            .label(gettext("Add to Playlist"))
            .css_classes(["heading"])
            .build(),
    ));
    title.set_end_widget(Some(&sort_button));
    content.append(&title);
    content.append(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(420)
            .min_content_width(320)
            .child(&list)
            .build(),
    );
    let popover = gtk::Popover::builder().child(&content).build();
    hang_on(&popover, parent.upcast_ref());

    list.connect_row_activated(glib::clone!(
        #[weak]
        popover,
        move |_, row| {
            // Before the playlist changes: its panel may drop the row the
            // popover hangs on.
            popover.popdown();
            let library = JewelcaseApplication::get().library();
            match row.index() {
                0 => {
                    let tracks = tracks.clone();
                    let window = window.clone();
                    glib::spawn_future_local(async move {
                        let name =
                            ask_name(&window, &gettext("New Playlist"), "", &gettext("_Create"))
                                .await;
                        if let Some(name) = name {
                            create_or_add(&window, &name, &tracks).await;
                        }
                    });
                }
                _ => {
                    if let Some(id) = rows
                        .iter()
                        .find(|(_, r)| r.upcast_ref::<gtk::ListBoxRow>() == row)
                        .map(|(id, _)| *id)
                    {
                        let missing = missing_from(has.get(&id), &tracks);
                        if missing.is_empty() {
                            // All there: chosen again, they're removed.
                            let items = entries.get(&id).cloned().unwrap_or_default();
                            library.remove_playlist_items(id, &items);
                        } else {
                            // Only those it doesn't have yet.
                            library.add_to_playlist(id, &missing, true);
                        }
                    }
                }
            }
        }
    ));
    popover.popup();
}

/// Those of `tracks` that a playlist with the songs `had` doesn't have
/// yet; one that is among `tracks` twice counts for both.
fn missing_from(had: Option<&HashSet<i64>>, tracks: &[i64]) -> Vec<i64> {
    tracks
        .iter()
        .copied()
        .filter(|track| had.is_none_or(|had| !had.contains(track)))
        .collect()
}

/// The sort menu's actions, "by" and "reversed", showing `sort` (a value
/// of the setting); `changed` gets the new one. The actions don't hold
/// each other: a cycle would keep the picker's whole list with them.
fn sort_actions(sort: &str, changed: impl Fn(&str) + 'static) -> gtk::gio::SimpleActionGroup {
    let (by, reversed) = match sort.strip_suffix("-reversed") {
        Some(by) => (by.to_owned(), true),
        None => (sort.to_owned(), false),
    };
    let by_action =
        gtk::gio::SimpleAction::new_stateful("by", Some(glib::VariantTy::STRING), &by.to_variant());
    let reversed_action =
        gtk::gio::SimpleAction::new_stateful("reversed", None, &reversed.to_variant());
    let sort = Rc::new(RefCell::new((by, reversed)));
    let changed = Rc::new(move |(by, reversed): &(String, bool)| {
        changed(&format!("{by}{}", if *reversed { "-reversed" } else { "" }));
    });
    by_action.connect_activate(glib::clone!(
        #[strong]
        sort,
        #[strong]
        changed,
        move |action, target| {
            if let Some(by) = target.and_then(|t| t.get::<String>()) {
                action.set_state(&by.to_variant());
                sort.borrow_mut().0 = by;
                changed(&sort.borrow());
            }
        }
    ));
    reversed_action.connect_activate(move |action, _| {
        let reversed = !sort.borrow().1;
        action.set_state(&reversed.to_variant());
        sort.borrow_mut().1 = reversed;
        changed(&sort.borrow());
    });
    let actions = gtk::gio::SimpleActionGroup::new();
    actions.add_action(&by_action);
    actions.add_action(&reversed_action);
    actions
}

/// Hangs `popover` on `parent` until it's closed, or until `parent` leaves
/// the window: a song's row goes when its playlist or the queue changes,
/// and a popover still on it would be left with a parent that is freed.
fn hang_on(popover: &gtk::Popover, parent: &gtk::Widget) {
    popover.set_parent(parent);
    let gone = Rc::new(Cell::new(Some(parent.connect_root_notify(glib::clone!(
        #[weak]
        popover,
        move |parent| {
            if parent.root().is_none() && popover.parent().is_some() {
                popover.unparent();
            }
        }
    )))));
    popover.connect_closed(glib::clone!(
        #[weak]
        parent,
        move |popover| {
            // Not while it's still closing. The parent is watched until
            // then: a chosen playlist's own row goes right after closing.
            let (popover, parent, gone) = (popover.clone(), parent.downgrade(), gone.clone());
            glib::idle_add_local_once(move || {
                if let (Some(gone), Some(parent)) = (gone.take(), parent.upgrade()) {
                    parent.disconnect(gone);
                }
                if popover.parent().is_some() {
                    popover.unparent();
                }
            });
        }
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A playlist with all the songs has them all also when one is chosen
    /// twice: it said "Has 2 of these songs", and "Added" for none.
    #[test]
    fn a_song_chosen_twice_isnt_missing() {
        let had = HashSet::from([1, 2]);
        assert!(missing_from(Some(&had), &[1, 2, 1]).is_empty());
        assert_eq!(missing_from(Some(&had), &[1, 3, 2, 3]), [3, 3]);
        assert_eq!(missing_from(None, &[1, 1]), [1, 1]);
    }

    /// Each picker opened stayed in memory, with a row per playlist: its
    /// sort actions held each other.
    #[test]
    fn the_sort_actions_are_freed_with_their_picker() {
        let sorts = Rc::new(RefCell::new(Vec::new()));
        let actions = sort_actions("name-reversed", {
            let sorts = sorts.clone();
            move |sort: &str| sorts.borrow_mut().push(sort.to_owned())
        });
        actions.activate_action("by", Some(&"changed".to_variant()));
        actions.activate_action("reversed", None);
        actions.activate_action("by", Some(&"name".to_variant()));
        assert_eq!(*sorts.borrow(), ["changed-reversed", "changed", "name"]);
        assert_eq!(actions.action_state("by"), Some("name".to_variant()));
        drop(actions);
        assert_eq!(Rc::strong_count(&sorts), 1);
    }

    /// A song's row that goes while the picker hangs on it takes the
    /// picker along (it stayed, on a parent that was freed).
    #[test]
    fn the_picker_goes_with_its_row() {
        crate::gtk_test::run(|| {
            let window = gtk::Window::new();
            let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
            window.set_child(Some(&rows));
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            let button = gtk::Button::new();
            row.append(&button);
            rows.append(&row);
            let popover = gtk::Popover::new();
            hang_on(&popover, button.upcast_ref());
            let left = popover.downgrade();
            drop(popover);
            assert!(left.upgrade().is_some());
            rows.remove(&row);
            assert!(left.upgrade().is_none());
        });
    }

    /// Adding a song to the playlist it's shown in closes the picker and
    /// changes the row at once, before the picker has left it.
    #[test]
    fn a_picker_just_closed_goes_with_its_row_too() {
        crate::gtk_test::run(|| {
            let window = gtk::Window::new();
            let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
            window.set_child(Some(&rows));
            let button = gtk::Button::new();
            rows.append(&button);
            let popover = gtk::Popover::new();
            hang_on(&popover, button.upcast_ref());
            popover.emit_by_name::<()>("closed", &[]);
            assert!(popover.parent().is_some());
            rows.remove(&button);
            assert!(popover.parent().is_none());
            let left = popover.downgrade();
            drop(popover);
            while glib::MainContext::default().iteration(false) {}
            assert!(left.upgrade().is_none());
        });
    }
}
