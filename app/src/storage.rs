//! Preferences → Online → *Kept on This Computer* (CONCEPT.md §9.10): what
//! Jewelcase keeps from online sources, by kind, each cleared on its own.
//! Nothing here is the user's own: saved albums, followed artists, chosen
//! pictures and the library's covers stay.

use adw::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::{gio, glib};
use jewelcase_core::db::CacheKind;

use crate::application::JewelcaseApplication;

/// The cover cache's kind of Spotify's pictures (`cover_key('s', …)`).
const SPOTIFY_PICTURES: [char; 1] = ['s'];

/// One row: Spotify's pictures (files), or answers in the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Pictures,
    Answers(CacheKind),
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

    /// What it holds, before the count.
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
            Item::Answers(CacheKind::Biographies) => gettext("From Wikipedia"),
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

/// "12 pictures · 3.4 MB", "250 kept", "Nothing kept".
fn amount(item: Item, count: u64, bytes: u64) -> String {
    if count == 0 {
        return gettext("Nothing kept");
    }
    match item {
        Item::Pictures => format!(
            "{} · {}",
            ngettext("{} picture", "{} pictures", count as u32).replace("{}", &count.to_string()),
            glib::format_size(bytes)
        ),
        Item::Answers(_) => {
            ngettext("{} kept", "{} kept", count as u32).replace("{}", &count.to_string())
        }
    }
}

/// How much is kept: (count, bytes; bytes only for pictures).
async fn measure(item: Item) -> (u64, u64) {
    match item {
        Item::Pictures => gio::spawn_blocking(|| {
            let (count, bytes) = crate::config::cover_cache().usage(&SPOTIFY_PICTURES);
            (count as u64, bytes)
        })
        .await
        .unwrap_or((0, 0)),
        Item::Answers(kind) => {
            let library = JewelcaseApplication::get().library();
            let count = library
                .db()
                .and_then(|db| db.cache_entries(kind).ok())
                .unwrap_or(0);
            (count, 0)
        }
    }
}

/// Clears it; `false` if that failed.
async fn clear(item: Item) -> bool {
    match item {
        Item::Pictures => {
            gio::spawn_blocking(|| {
                crate::config::cover_cache().remove_kinds(&SPOTIFY_PICTURES);
            })
            .await
            .ok();
            crate::covers::clear();
            true
        }
        Item::Answers(kind) => {
            let app = JewelcaseApplication::get();
            let result = app.library().db().map(|mut db| db.clear_cache(kind));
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

/// Fills the group with a row for each kind.
pub fn fill(dialog: &adw::PreferencesDialog, group: &adw::PreferencesGroup) {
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
        group.add(&row);
        refresh(&row, &button, item);
        button.connect_clicked(glib::clone!(
            #[weak]
            dialog,
            #[weak]
            row,
            move |button| ask(&dialog, &row, button, item)
        ));
    }
}

fn refresh(row: &adw::ActionRow, button: &gtk::Button, item: Item) {
    glib::spawn_future_local(glib::clone!(
        #[weak]
        row,
        #[weak]
        button,
        async move {
            let (count, bytes) = measure(item).await;
            row.set_subtitle(&format!("{}\n{}", item.what(), amount(item, count, bytes)));
            button.set_sensitive(count > 0);
        }
    ));
}

fn ask(dialog: &adw::PreferencesDialog, row: &adw::ActionRow, button: &gtk::Button, item: Item) {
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
    alert.connect_response(
        Some("clear"),
        glib::clone!(
            #[weak]
            dialog,
            #[weak]
            row,
            #[weak]
            button,
            move |_, _| {
                button.set_sensitive(false);
                glib::spawn_future_local(async move {
                    let done = clear(item).await;
                    dialog.add_toast(adw::Toast::new(&if done {
                        // Translators: {} is what was cleared.
                        gettext("{} cleared").replace("{}", &item.title())
                    } else {
                        gettext("It couldn’t be cleared")
                    }));
                    refresh(&row, &button, item);
                });
            }
        ),
    );
    alert.present(Some(dialog));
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
}
