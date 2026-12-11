//! Preferences → Online → *Kept on This Computer* (CONCEPT.md §9.10): what
//! Jewelcase keeps from online sources, folded under its total; unfolded,
//! each kind with how much and *Clear*. Below it, *Clear Older Data…* for
//! every kind at once. Nothing here is the user's own: saved albums,
//! followed artists, chosen pictures and the library's covers stay.
//! Above it, how long Spotify's data is kept (`spotify-keep-days`): what's
//! older goes when Jewelcase starts and every few hours.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use adw::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::{gio, glib};
use jewelcase_core::db::{CacheAmount, CacheKind};

use crate::application::JewelcaseApplication;

/// The cover cache's kind of Spotify's pictures (`cover_key('s', …)`).
const SPOTIFY_PICTURES: [char; 1] = ['s'];

/// How long Spotify's data can be kept, in days (0: for good), as
/// Preferences offers it.
const KEEP_DAYS: [i32; 4] = [7, 30, 90, 0];

fn keep_label(days: i32) -> String {
    match days {
        7 => gettext("A Week"),
        30 => gettext("A Month"),
        90 => gettext("Three Months"),
        _ => gettext("For Good"),
    }
}

/// The choice that shows `days`: its own, else the next longer one.
fn keep_choice(days: i32) -> u32 {
    let index = if days <= 0 {
        KEEP_DAYS.len() - 1
    } else {
        KEEP_DAYS
            .iter()
            .position(|&choice| choice >= days)
            .unwrap_or(KEEP_DAYS.len() - 1)
    };
    index as u32
}

/// How often Spotify's older data is looked for while Jewelcase runs.
const EXPIRE_EVERY_S: u32 = 6 * 3600;
/// After the start: not while the window's first frames are made.
const EXPIRE_AFTER_START_S: u32 = 30;

/// Removes what Spotify told longer ago than `spotify-keep-days` allows,
/// soon after the start, every few hours and when the setting changes.
pub fn start_expiry() {
    let settings = JewelcaseApplication::get().player().settings().clone();
    settings.connect_changed(Some("spotify-keep-days"), |_, _| expire_spotify());
    glib::timeout_add_seconds_local_once(EXPIRE_AFTER_START_S, expire_spotify);
    glib::timeout_add_seconds_local(EXPIRE_EVERY_S, || {
        expire_spotify();
        glib::ControlFlow::Continue
    });
}

fn expire_spotify() {
    let app = JewelcaseApplication::get();
    let days = app.player().settings().int("spotify-keep-days");
    if days <= 0 {
        return;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let before = now - i64::from(days) * 24 * 3600;
    match app.library().db().map(|mut db| db.expire_spotify(before)) {
        Some(Ok(0)) | None => {}
        Some(Ok(gone)) => {
            tracing::info!("Removed {gone} answers from Spotify kept longer than {days} days");
            app.spotify().forget_kept();
        }
        Some(Err(err)) => tracing::warn!("Cannot remove Spotify's older answers: {err}"),
    }
    glib::spawn_future_local(async move {
        let before = UNIX_EPOCH + Duration::from_secs(before.max(0) as u64);
        let removed = gio::spawn_blocking(move || {
            crate::config::cover_cache().remove_kinds(&SPOTIFY_PICTURES, Some(before))
        })
        .await
        .unwrap_or(0);
        if removed > 0 {
            tracing::info!("Removed {removed} pictures from Spotify kept longer than {days} days");
            crate::covers::clear();
            JewelcaseApplication::get().spotify().reload_pictures();
        }
    });
}

/// One kind: Spotify's pictures (files), or answers in the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Pictures,
    Answers(CacheKind),
}

/// *Clear Older Data*: what was kept longer ago than this goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Age {
    Week,
    Month,
    ThreeMonths,
    Year,
}

impl Age {
    const ALL: [Age; 4] = [Age::Week, Age::Month, Age::ThreeMonths, Age::Year];

    fn days(self) -> u64 {
        match self {
            Age::Week => 7,
            Age::Month => 30,
            Age::ThreeMonths => 90,
            Age::Year => 365,
        }
    }

    fn label(self) -> String {
        match self {
            Age::Week => gettext("Older Than a Week"),
            Age::Month => gettext("Older Than a Month"),
            Age::ThreeMonths => gettext("Older Than Three Months"),
            Age::Year => gettext("Older Than a Year"),
        }
    }

    /// The time this long ago, in Unix seconds.
    fn cutoff(self) -> i64 {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        now - (self.days() * 24 * 3600) as i64
    }
}

impl Item {
    fn all() -> impl Iterator<Item = Item> {
        std::iter::once(Item::Pictures).chain(CacheKind::ALL.into_iter().map(Item::Answers))
    }

    fn title(self) -> String {
        match self {
            Item::Pictures => gettext("Pictures From Spotify"),
            Item::Answers(CacheKind::Spotify) => gettext("Spotify"),
            Item::Answers(CacheKind::Deezer) => gettext("Popular Songs From Deezer"),
            Item::Answers(CacheKind::Lyrics) => gettext("Lyrics From LRCLIB"),
            Item::Answers(CacheKind::Romanizations) => gettext("Romanized Lyrics"),
            Item::Answers(CacheKind::Biographies) => gettext("Biographies of Spotify Artists"),
        }
    }

    /// What it holds, before the amount.
    fn what(self) -> String {
        match self {
            Item::Pictures => gettext("Covers and artist pictures"),
            Item::Answers(CacheKind::Spotify) => {
                gettext("Artists’ releases, albums’ songs, songs’ links and artists found by name")
            }
            Item::Answers(CacheKind::Deezer) => {
                gettext("Artists’ top songs and the Spotify songs they were found as")
            }
            Item::Answers(CacheKind::Lyrics) => {
                gettext("For Spotify songs, also the songs LRCLIB doesn’t have")
            }
            Item::Answers(CacheKind::Romanizations) => gettext("Made by lyrembed for display"),
            Item::Answers(CacheKind::Biographies) => {
                gettext("From Wikipedia, and whether they sing in Cantonese")
            }
        }
    }

    /// The confirmation's body.
    fn consequence(self) -> String {
        match self {
            Item::Pictures => gettext(
                "They’re downloaded again when they’re shown. Your album covers and the pictures you chose stay.",
            ),
            Item::Answers(CacheKind::Spotify) => gettext(
                "Spotify is asked again when they’re needed. Artists’ releases count against the allowance Spotify gives your account for artist requests each day. Your saved albums and followed artists stay.",
            ),
            Item::Answers(CacheKind::Deezer) => {
                gettext("Deezer and Spotify are asked again when an artist page shows them.")
            }
            Item::Answers(CacheKind::Lyrics) => {
                gettext("LRCLIB is asked again when a Spotify song’s lyrics are shown.")
            }
            Item::Answers(CacheKind::Romanizations) => {
                gettext("lyrembed romanizes the lyrics again when they’re shown.")
            }
            Item::Answers(CacheKind::Biographies) => {
                gettext("Wikipedia is asked again when a Spotify artist’s page opens.")
            }
        }
    }
}

/// "12 pictures · 3.4 MB", "250 kept · 1.2 MB", "Nothing kept".
fn amount_text(item: Item, amount: CacheAmount) -> String {
    if amount.entries == 0 {
        return gettext("Nothing kept");
    }
    let count = amount.entries as u32;
    let entries = match item {
        Item::Pictures => ngettext("{} picture", "{} pictures", count),
        Item::Answers(_) => ngettext("{} kept", "{} kept", count),
    }
    .replace("{}", &amount.entries.to_string());
    format!("{entries} · {}", glib::format_size(amount.bytes))
}

/// "3.4 MB in all", "Nothing kept".
fn total_text(amount: CacheAmount) -> String {
    if amount.entries == 0 {
        gettext("Nothing kept")
    } else {
        // Translators: {} is a size, e.g. "3.4 MB".
        gettext("{} in all").replace("{}", &glib::format_size(amount.bytes))
    }
}

/// How much of each kind is kept: all, or with `before` (Unix seconds)
/// what was kept before then. Read once for all kinds, in a worker with its
/// own connection: the tables are counted and summed whole.
async fn measure(before: Option<i64>) -> Vec<(Item, CacheAmount)> {
    gio::spawn_blocking(move || {
        let db = jewelcase_core::db::Database::open(&crate::config::database_path())
            .map_err(|err| tracing::warn!("Cannot measure what's kept: {err}"))
            .ok();
        Item::all()
            .map(|item| {
                let amount = match item {
                    Item::Pictures => {
                        let before =
                            before.map(|secs| UNIX_EPOCH + Duration::from_secs(secs.max(0) as u64));
                        let (count, bytes) =
                            crate::config::cover_cache().usage(&SPOTIFY_PICTURES, before);
                        CacheAmount {
                            entries: count as u64,
                            bytes,
                        }
                    }
                    Item::Answers(kind) => db
                        .as_ref()
                        .and_then(|db| db.cache_amount(kind, before).ok())
                        .unwrap_or_default(),
                };
                (item, amount)
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

fn sum(amounts: &[(Item, CacheAmount)]) -> CacheAmount {
    amounts
        .iter()
        .fold(CacheAmount::default(), |total, (_, amount)| total + *amount)
}

/// Clears it (all, or what was kept before `before`); `false` if that failed.
async fn clear(item: Item, before: Option<i64>) -> bool {
    match item {
        Item::Pictures => {
            gio::spawn_blocking(move || {
                let before =
                    before.map(|secs| UNIX_EPOCH + Duration::from_secs(secs.max(0) as u64));
                crate::config::cover_cache().remove_kinds(&SPOTIFY_PICTURES, before);
            })
            .await
            .ok();
            crate::covers::clear();
            JewelcaseApplication::get().spotify().reload_pictures();
            true
        }
        Item::Answers(kind) => {
            let app = JewelcaseApplication::get();
            let result = app
                .library()
                .db()
                .map(|mut db| db.clear_cache(kind, before));
            if kind == CacheKind::Spotify {
                app.spotify().forget_kept();
            }
            match result {
                Some(Ok(())) => true,
                Some(Err(err)) => {
                    tracing::warn!("Cannot clear {kind:?}: {err}");
                    false
                }
                None => false,
            }
        }
    }
}

/// The section's widgets, refreshed after a clear. Held by its buttons'
/// handlers; it holds the widgets weakly, so nothing keeps itself alive.
struct Section {
    dialog: glib::WeakRef<adw::PreferencesDialog>,
    total: glib::WeakRef<adw::ExpanderRow>,
    kinds: Vec<(
        Item,
        glib::WeakRef<adw::ActionRow>,
        glib::WeakRef<gtk::Button>,
    )>,
}

impl Section {
    fn refresh(self: &Rc<Self>) {
        let section = Rc::clone(self);
        glib::spawn_future_local(async move {
            let amounts = measure(None).await;
            if let Some(row) = section.total.upgrade() {
                row.set_subtitle(&total_text(sum(&amounts)));
            }
            for (item, row, button) in &section.kinds {
                let amount = amounts
                    .iter()
                    .find(|(kind, _)| kind == item)
                    .map(|(_, amount)| *amount)
                    .unwrap_or_default();
                if let (Some(row), Some(button)) = (row.upgrade(), button.upgrade()) {
                    row.set_subtitle(&format!("{}\n{}", item.what(), amount_text(*item, amount)));
                    button.set_sensitive(amount.entries > 0);
                }
            }
        });
    }

    fn toast(&self, text: &str) {
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.add_toast(adw::Toast::new(text));
        }
    }
}

/// Fills the group: the total with each kind folded under it, and
/// *Clear Older Data…*.
pub fn fill(dialog: &adw::PreferencesDialog, group: &adw::PreferencesGroup) {
    let labels: Vec<String> = KEEP_DAYS.iter().map(|&days| keep_label(days)).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let keep = adw::ComboRow::builder()
        .title(gettext("_Keep Spotify’s Data"))
        .subtitle(gettext(
            "Its answers and pictures; Spotify’s developer terms allow keeping them only for a while. What’s older is asked for again when it’s needed.",
        ))
        .use_underline(true)
        .model(&gtk::StringList::new(&labels))
        .build();
    let settings = JewelcaseApplication::get().player().settings().clone();
    keep.set_selected(keep_choice(settings.int("spotify-keep-days")));
    keep.connect_selected_notify(move |row| {
        if let Some(&days) = KEEP_DAYS.get(row.selected() as usize)
            && keep_choice(settings.int("spotify-keep-days")) != row.selected()
        {
            settings.set_int("spotify-keep-days", days).ok();
        }
    });
    group.add(&keep);
    let total = adw::ExpanderRow::builder()
        .title(gettext("Kept on This Computer"))
        .build();
    group.add(&total);
    let mut kinds = Vec::new();
    for item in Item::all() {
        let row = adw::ActionRow::builder()
            .title(item.title())
            .subtitle(item.what())
            .build();
        let button = gtk::Button::builder()
            .label(gettext("_Clear"))
            .use_underline(true)
            .valign(gtk::Align::Center)
            .sensitive(false)
            .build();
        crate::widgets::set_accessible_label(
            &button,
            // Translators: {} is what is cleared, e.g. "Lyrics From LRCLIB".
            &gettext("Clear {}").replace("{}", &item.title()),
        );
        row.add_suffix(&button);
        total.add_row(&row);
        kinds.push((item, row, button));
    }
    let older = adw::ButtonRow::builder()
        .title(gettext("Clear _Older Data…"))
        .use_underline(true)
        .build();
    group.add(&older);

    let section = Rc::new(Section {
        dialog: dialog.downgrade(),
        total: total.downgrade(),
        kinds: kinds
            .iter()
            .map(
                |(item, row, button): &(Item, adw::ActionRow, gtk::Button)| {
                    (*item, row.downgrade(), button.downgrade())
                },
            )
            .collect(),
    });
    for (item, _, button) in &kinds {
        let item = *item;
        let section = Rc::clone(&section);
        button.connect_clicked(move |_| ask(&section, item));
    }
    {
        let section = Rc::clone(&section);
        older.connect_activated(move |_| ask_older(&section));
    }
    section.refresh();
}

fn ask(section: &Rc<Section>, item: Item) {
    let alert = adw::AlertDialog::new(
        // Translators: {} is what is cleared, e.g. "Lyrics From LRCLIB".
        Some(&gettext("Clear {}?").replace("{}", &item.title())),
        Some(&item.consequence()),
    );
    alert.add_responses(&[
        ("cancel", &gettext("_Cancel")),
        ("clear", &gettext("_Clear")),
    ]);
    alert.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");
    let held = Rc::clone(section);
    alert.connect_response(Some("clear"), move |_, _| {
        let section = Rc::clone(&held);
        glib::spawn_future_local(async move {
            let done = clear(item, None).await;
            section.toast(&if done {
                // Translators: {} is what was cleared.
                gettext("{} cleared").replace("{}", &item.title())
            } else {
                gettext("It couldn’t be cleared")
            });
            section.refresh();
        });
    });
    alert.present(section.dialog.upgrade().as_ref());
}

/// *Clear Older Data…*: an age for every kind at once, each choice with
/// how much it would clear.
fn ask_older(section: &Rc<Section>) {
    let alert = adw::AlertDialog::new(
        Some(&gettext("Clear Older Data")),
        Some(&gettext(
            "It’s asked for or made again when it’s needed. Your saved albums, followed artists and the pictures you chose stay.",
        )),
    );
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let chosen = Rc::new(RefCell::new(Age::Month));
    let amounts: Rc<RefCell<Vec<(Age, CacheAmount)>>> = Rc::default();
    let mut first: Option<gtk::CheckButton> = None;
    let mut rows = Vec::new();
    for age in Age::ALL {
        let check = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .build();
        if let Some(first) = &first {
            check.set_group(Some(first));
        } else {
            first = Some(check.clone());
        }
        check.set_active(age == Age::Month);
        let row = adw::ActionRow::builder()
            .title(age.label())
            .activatable_widget(&check)
            .build();
        row.add_prefix(&check);
        list.append(&row);
        rows.push((age, row, check));
    }
    alert.set_extra_child(Some(&list));
    alert.add_responses(&[
        ("cancel", &gettext("_Cancel")),
        ("clear", &gettext("_Clear")),
    ]);
    alert.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
    alert.set_response_enabled("clear", false);
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");

    let enable = {
        // Weak: the alert holds the check buttons, which hold this.
        let alert = alert.downgrade();
        let chosen = Rc::clone(&chosen);
        let amounts = Rc::clone(&amounts);
        move || {
            let Some(alert) = alert.upgrade() else { return };
            let age = *chosen.borrow();
            let any = amounts
                .borrow()
                .iter()
                .any(|(a, amount)| *a == age && amount.entries > 0);
            alert.set_response_enabled("clear", any);
        }
    };
    let enable = Rc::new(enable);
    for (age, _, check) in &rows {
        let age = *age;
        let chosen = Rc::clone(&chosen);
        let enable = Rc::clone(&enable);
        check.connect_toggled(move |check| {
            if check.is_active() {
                *chosen.borrow_mut() = age;
                enable();
            }
        });
    }
    glib::spawn_future_local({
        let amounts = Rc::clone(&amounts);
        let enable = Rc::clone(&enable);
        let rows: Vec<(Age, adw::ActionRow)> = rows
            .iter()
            .map(|(age, row, _)| (*age, row.clone()))
            .collect();
        async move {
            for (age, row) in rows {
                let amount = sum(&measure(Some(age.cutoff())).await);
                row.set_subtitle(&if amount.entries == 0 {
                    gettext("Nothing kept")
                } else {
                    glib::format_size(amount.bytes).to_string()
                });
                amounts.borrow_mut().push((age, amount));
                enable();
            }
        }
    });

    let held = Rc::clone(section);
    alert.connect_response(Some("clear"), move |_, _| {
        let section = Rc::clone(&held);
        let before = chosen.borrow().cutoff();
        glib::spawn_future_local(async move {
            let mut done = true;
            for item in Item::all() {
                done &= clear(item, Some(before)).await;
            }
            section.toast(&if done {
                gettext("Older data cleared")
            } else {
                gettext("It couldn’t be cleared")
            });
            section.refresh();
        });
    });
    alert.present(section.dialog.upgrade().as_ref());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_a_row() {
        let items: Vec<Item> = Item::all().collect();
        assert_eq!(items.len(), 1 + CacheKind::ALL.len());
        assert_eq!(items[0], Item::Pictures);
    }

    #[test]
    fn every_keep_time_shows_as_a_choice() {
        for (index, &days) in KEEP_DAYS.iter().enumerate() {
            assert_eq!(keep_choice(days) as usize, index);
        }
        // Set elsewhere: the next longer choice.
        assert_eq!(KEEP_DAYS[keep_choice(14) as usize], 30);
        assert_eq!(KEEP_DAYS[keep_choice(200) as usize], 0);
        assert_eq!(KEEP_DAYS[keep_choice(-1) as usize], 0);
    }

    #[test]
    fn the_ages_count_back_from_now() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let week = Age::Week.cutoff();
        assert!((now - week - 7 * 24 * 3600).abs() <= 1);
        assert!(Age::Year.cutoff() < Age::ThreeMonths.cutoff());
        assert!(Age::ThreeMonths.cutoff() < Age::Month.cutoff());
    }
}
