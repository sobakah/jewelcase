//! "Folders to Pull" (Preferences → Integrations → NAS): the folders of the
//! NAS's music folder, one level a page and read when it's opened. The ones
//! without a tick aren't pulled (CONCEPT.md §6.5); a dash: only some of
//! what's in it, as on Jewelcase Mobile.

use adw::prelude::*;
use gettextrs::gettext;
use gtk::glib;

use crate::application::JewelcaseApplication;

pub fn present(parent: &impl IsA<gtk::Widget>) {
    let navigation = adw::NavigationView::new();
    navigation.add(&page(&navigation, ""));
    adw::Dialog::builder()
        .title(gettext("Folders to Pull"))
        .content_width(480)
        .content_height(560)
        .child(&navigation)
        .build()
        .present(Some(parent));
}

/// A page with the folders in `folder` (the empty one: the music folder).
fn page(navigation: &adw::NavigationView, folder: &str) -> adw::NavigationPage {
    let stack = gtk::Stack::new();
    stack.add_child(&adw::Spinner::new());
    let view = adw::ToolbarView::builder().content(&stack).build();
    view.add_top_bar(&adw::HeaderBar::new());
    let title = match folder.rsplit('/').next() {
        None | Some("") => gettext("Folders to Pull"),
        Some(name) => name.to_owned(),
    };
    let page = adw::NavigationPage::builder()
        .title(title)
        .child(&view)
        .build();
    let folder = folder.to_owned();
    glib::spawn_future_local(glib::clone!(
        #[weak]
        navigation,
        #[weak]
        stack,
        async move {
            let nas = JewelcaseApplication::get().nas();
            let content: gtk::Widget = match nas.folders(folder.clone()).await {
                Ok(names) => {
                    let names = with_left_out(names, &folder, &nas.left_out());
                    if names.is_empty() {
                        adw::StatusPage::builder()
                            .icon_name("folder-music-symbolic")
                            .title(gettext("No Folders"))
                            .build()
                            .upcast()
                    } else {
                        list(&navigation, &folder, &names)
                    }
                }
                Err(why) => adw::StatusPage::builder()
                    .icon_name("network-error-symbolic")
                    .title(gettext("The Folders Can’t Be Read"))
                    .description(glib::markup_escape_text(&why))
                    .build()
                    .upcast(),
            };
            stack.add_child(&content);
            stack.set_visible_child(&content);
        }
    ));
    page
}

fn list(navigation: &adw::NavigationView, folder: &str, names: &[String]) -> gtk::Widget {
    let group = adw::PreferencesGroup::new();
    if folder.is_empty() {
        group.set_description(Some(&gettext(
            "Folders without a tick aren’t copied. What’s already on this computer stays.",
        )));
    }
    let nas = JewelcaseApplication::get().nas();
    for name in names {
        let path = join(folder, name);
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .activatable(true)
            .build();
        row.set_title(name);
        let check = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .active(!nas.left_out().contains(&path))
            .build();
        super::set_accessible_label(&check, name);
        row.add_prefix(&check);
        let arrow = gtk::Image::from_icon_name("go-next-symbolic");
        row.add_suffix(&arrow);
        let show = glib::clone!(
            #[weak]
            row,
            #[weak]
            check,
            #[weak]
            arrow,
            #[strong]
            path,
            move || {
                // A folder left out as a whole has nothing to choose in it.
                row.set_activatable(check.is_active());
                arrow.set_visible(check.is_active());
                let left_out = JewelcaseApplication::get().nas().left_out();
                check.set_inconsistent(left_out.iter().any(|p| is_in(p, &path)));
            }
        );
        show();
        check.connect_toggled(glib::clone!(
            #[strong]
            path,
            #[strong]
            show,
            move |check| {
                let nas = JewelcaseApplication::get().nas();
                nas.set_left_out(&toggled(nas.left_out(), &path, !check.is_active()));
                show();
            }
        ));
        row.connect_activated(glib::clone!(
            #[weak]
            navigation,
            move |_| {
                let below = self::page(&navigation, &path);
                // Folders in it may have been ticked meanwhile.
                below.connect_hidden(glib::clone!(
                    #[strong]
                    show,
                    move |_| show()
                ));
                navigation.push(&below);
            }
        ));
        group.add(&row);
    }
    let page = adw::PreferencesPage::new();
    page.add(&group);
    page.upcast()
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

/// `path` is somewhere below `folder`.
fn is_in(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// `names` with the folders left out of `folder` that the NAS doesn't have
/// at the moment: else they couldn't be taken in again.
fn with_left_out(mut names: Vec<String>, folder: &str, left_out: &[String]) -> Vec<String> {
    for path in left_out {
        let (above, name) = path.rsplit_once('/').unwrap_or(("", path));
        if above == folder && !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// The folders left out once `path` is (`out`) or no longer: a folder
/// stands for all in it.
fn toggled(mut left_out: Vec<String>, path: &str, out: bool) -> Vec<String> {
    left_out.retain(|p| p != path && !(out && is_in(p, path)));
    if out {
        left_out.push(path.to_owned());
        left_out.sort();
    }
    left_out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn a_folder_left_out_stands_for_those_in_it() {
        let before = owned(&["Queen/Live", "Queenie"]);
        let after = toggled(before.clone(), "Queen", true);
        assert_eq!(after, owned(&["Queen", "Queenie"]));
        assert_eq!(toggled(after, "Queen", false), owned(&["Queenie"]));
        assert_eq!(toggled(before, "Queenie", false), owned(&["Queen/Live"]));
    }

    #[test]
    fn folders_missing_on_the_nas_can_be_taken_in_again() {
        let left_out = owned(&["Gone", "Queen/Live"]);
        assert_eq!(
            with_left_out(owned(&["Pop"]), "", &left_out),
            owned(&["Pop", "Gone"])
        );
        assert_eq!(
            with_left_out(owned(&["Live"]), "Queen", &left_out),
            owned(&["Live"])
        );
    }
}
