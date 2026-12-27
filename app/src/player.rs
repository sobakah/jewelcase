//! Playback for the whole app: the queue, the GStreamer engine and the
//! `player.*` actions (CONCEPT.md §6, §7).

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::Duration;

use adw::prelude::*;
use gettextrs::gettext;
use gtk::glib::subclass::Signal;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use jewelcase_core::library::artists::track_artist_names;
use jewelcase_core::library::covers::CoverSize;
use jewelcase_core::playback::{self, PlayerEvent};
use jewelcase_core::queue::{Origin, Queue, RepeatMode};
use jewelcase_core::similar::{self, Criteria, SongFeatures};
use jewelcase_core::spread::SpreadKey;

use crate::config::APP_ID;
use crate::covers;
use crate::library::Library;
use crate::objects::{QueueEntry, TrackObject};
use crate::spotify::{RemoteCommand, only_on_spotify_hint, only_on_spotify_skipped};

/// How often the position is updated while playing (lyrics follow it).
const TICK: Duration = Duration::from_millis(150);
/// The queue is saved this long after its last change (§6.2).
const SAVE_DELAY: Duration = Duration::from_secs(2);
/// A song counts as played (for the history) after half of it, or this long.
const HISTORY_MIN_MS: u64 = 30_000;

/// After this many songs fail in a row, playback stops.
const FAILURES_TO_STOP: u32 = 3;

/// Songs that couldn't be played, in a row.
#[derive(Debug, Default)]
pub struct Failures {
    count: u32,
    /// The queue entry of the first one.
    first: Option<u64>,
}

impl Failures {
    /// The entry `uid` can't be played. After too many in a row the first
    /// one's entry, to stop there: it isn't the songs (the music folder's
    /// drive is gone, streaming fails), and the whole queue would be
    /// raced through.
    fn failed(&mut self, uid: u64) -> Option<u64> {
        self.count += 1;
        let first = *self.first.get_or_insert(uid);
        (self.count >= FAILURES_TO_STOP).then(|| {
            *self = Self::default();
            first
        })
    }

    /// A song really plays.
    fn played(&mut self) {
        *self = Self::default();
    }
}

/// A smart crossfade lasts at least this long (abrupt endings).
const SMART_FADE_MIN_MS: u64 = 800;
/// Silence skipped at the start of the next song is at most this long.
const SMART_LEAD_IN_MAX_MS: u64 = 10_000;

/// A crossfade in progress.
pub struct Fade {
    /// The engine fading out.
    old: usize,
    started: std::time::Instant,
    length_ms: u64,
    /// The step timer, until it ends itself.
    timer: Option<glib::SourceId>,
}

/// Songs handed to a Spotify device when something is started remotely.
pub const REMOTE_HAND_OVER: usize = 20;

/// "Previous" restarts the track instead when it has played this long.
const RESTART_THRESHOLD_MS: u64 = 3000;

/// Takes the controls' commands in remote mode.
type RemoteHandler = std::rc::Rc<dyn Fn(RemoteCommand)>;

/// Upcoming songs the queue view shows (the rest is counted below them).
const QUEUE_SHOWN: usize = 200;

/// The splices that turn the queue view's entries `shown` into `wanted`,
/// in order: at which place, how many go, and which of `wanted` come in.
/// The first entry (now playing) is built anew when it changes, as its row
/// differs; the rest are kept where they're the same, so moving on to the
/// next song changes two rows at the top and one at the end.
fn queue_splices<K: PartialEq>(
    shown: &[K],
    wanted: &[K],
) -> Vec<(usize, usize, std::ops::Range<usize>)> {
    if shown.is_empty() || wanted.is_empty() {
        return vec![(0, shown.len(), 0..wanted.len())];
    }
    let mut splices = Vec::new();
    // The rest of `shown`, after what the first wanted entry replaces.
    let rest = if shown[0] == wanted[0] {
        1
    } else {
        // Songs played since (or skipped) go with the old first one.
        let until = shown.iter().position(|k| *k == wanted[0]).unwrap_or(0);
        splices.push((0, until + 1, 0..1));
        until + 1
    };
    let (old, new) = (&shown[rest..], &wanted[1..]);
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (removed, added) = (
        old.len() - prefix - suffix,
        1 + prefix..1 + new.len() - suffix,
    );
    if removed > 0 || !added.is_empty() {
        splices.push((1 + prefix, removed, added));
    }
    splices
}

/// Where a list starts (`start`, a place in `ids`) once its streamed songs
/// (negative IDs) are left out; `None` when that's one of them or no other
/// song is there.
fn start_in_library(ids: &[i64], start: Option<usize>) -> Option<Option<usize>> {
    let Some(start) = start else {
        return ids.iter().any(|id| *id > 0).then_some(None);
    };
    let before = ids.iter().take(start).filter(|id| **id > 0).count();
    ids.get(start).filter(|id| **id > 0).map(|_| Some(before))
}

/// Whether Spotify's songs go into the queue: while they play, and while
/// streaming still connects (after the start, or when Soloist restarts).
fn joins_queue(plays: bool, stream_status: &str) -> bool {
    plays || stream_status == "connecting"
}

/// The streamed songs (negative IDs) among `songs` whose cover is known but
/// not `there`, in their order.
fn without_cover<'a>(
    songs: impl Iterator<Item = (i64, Option<&'a str>)>,
    there: impl Fn(&str) -> bool,
) -> Vec<i64> {
    songs
        .filter(|(id, key)| *id < 0 && key.is_some_and(|key| !there(key)))
        .map(|(id, _)| id)
        .collect()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Stopped,
    Paused,
    Playing,
}

mod imp {
    use super::*;

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::Player)]
    pub struct Player {
        #[property(get, nullable)]
        pub current_track: RefCell<Option<TrackObject>>,
        #[property(get)]
        pub playing: Cell<bool>,
        /// Milliseconds.
        #[property(get)]
        pub position: Cell<u64>,
        /// Milliseconds.
        #[property(get)]
        pub duration: Cell<u64>,
        /// The duration came from GStreamer, not the library: it may be
        /// estimated anew.
        pub duration_learned: Cell<bool>,
        #[property(get)]
        pub shuffle: Cell<bool>,
        /// "off", "all" or "one".
        #[property(get)]
        pub repeat: RefCell<String>,
        /// The Spotify device being controlled (remote mode, §9.3).
        #[property(get, nullable)]
        pub remote_device: RefCell<Option<String>>,
        /// Remote mode for Soloist playing on this computer (started from
        /// the Spotify app or a followed playlist), not another device.
        #[property(get)]
        pub remote_receiver: Cell<bool>,
        /// Where transport commands go in remote mode.
        pub remote: RefCell<Option<RemoteHandler>>,
        /// The current song plays from the Spotify stream (§9.4).
        pub streaming: Cell<bool>,
        pub failures: RefCell<Failures>,
        /// The local position, kept while remote.
        pub local_position: Cell<u64>,
        /// The queue entry that was current when remote mode began, and its
        /// song: if another one is current when it ends, that one gets loaded.
        pub local_song: RefCell<Option<(u64, TrackObject)>>,
        /// Upcoming songs the queue view doesn't show (see QUEUE_SHOWN).
        pub queue_more: Cell<usize>,
        /// Remote position and when it was reported, to move it along.
        pub remote_clock: Cell<Option<(std::time::Instant, u64)>>,
        pub remote_tick: RefCell<Option<glib::SourceId>>,
        /// What the remote device plays next, for the queue view.
        pub remote_queue: OnceCell<gio::ListStore>,

        /// Two GStreamer engines: one plays, the other takes over for a
        /// crossfade.
        pub engines: OnceCell<Vec<playback::Player>>,
        pub active: Cell<usize>,
        /// Visualizers on screen; the spectrum is measured only then.
        pub spectrum_users: Cell<u32>,
        /// A crossfade in progress: the engine fading out, and when.
        pub fade: RefCell<Option<Fade>>,
        /// Whether ReplayGain was on, to notice it being switched.
        pub replaygain_on: Cell<bool>,
        /// Where songs' music starts and ends (smart crossfade), by track.
        pub edges: RefCell<HashMap<i64, Option<jewelcase_core::analysis::Edges>>>,
        pub library: OnceCell<Library>,
        pub settings: OnceCell<gio::Settings>,
        pub actions: gio::SimpleActionGroup,
        pub queue: RefCell<Queue>,
        /// Queue entries from the current one on, for the queue view.
        pub queue_model: OnceCell<gio::ListStore>,
        pub tracks: RefCell<HashMap<i64, TrackObject>>,
        /// The current song is shown without its cover, which isn't
        /// downloaded yet (its cache key).
        pub cover_awaited: RefCell<Option<String>>,
        /// The library's similarity data, loaded when first needed.
        pub similarity: RefCell<Option<std::rc::Rc<Vec<SongFeatures>>>>,
        /// Related artists for "same artist" (ListenBrainz, §7).
        pub related: RefCell<Option<std::rc::Rc<similar::RelatedArtists>>>,
        pub state: Cell<State>,
        /// Queue item handed to GStreamer for gapless playback.
        pub pending_next: Cell<Option<u64>>,
        /// "Next From: …" for queues not started from an album (an artist,
        /// a playlist). Not saved with the queue.
        pub context_name: RefCell<Option<String>>,
        pub tick: RefCell<Option<glib::SourceId>>,
        pub save: RefCell<Option<glib::SourceId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Player {
        const NAME: &'static str = "JewelcasePlayer";
        type Type = super::Player;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Player {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    // The queue's items or order changed.
                    Signal::builder("queue-changed").build(),
                    // A song was added to the play history.
                    Signal::builder("history-changed").build(),
                    // Covers of streamed songs were downloaded.
                    Signal::builder("covers-arrived").build(),
                    // The position jumped (seek or new track); for MPRIS.
                    Signal::builder("seeked").build(),
                    // A message for the user (toast).
                    Signal::builder("message")
                        .param_types([String::static_type()])
                        .build(),
                ]
            })
        }

        fn constructed(&self) {
            self.parent_constructed();
            self.repeat.replace(RepeatMode::Off.as_str().to_owned());
            self.queue_model
                .set(gio::ListStore::new::<QueueEntry>())
                .expect("set once");
            self.remote_queue
                .set(gio::ListStore::new::<QueueEntry>())
                .expect("set once");
        }
    }
}

glib::wrapper! {
    pub struct Player(ObjectSubclass<imp::Player>);
}

impl Player {
    pub fn new(library: &Library) -> Self {
        let player: Self = glib::Object::new();
        let imp = player.imp();
        imp.library.set(library.clone()).expect("set once");

        let settings = gio::Settings::new(APP_ID);
        imp.replaygain_on
            .set(settings.string("replaygain") != "off");
        // Crossfade on or off changes how the next song is handed over.
        settings.connect_changed(
            Some("crossfade"),
            glib::clone!(
                #[weak]
                player,
                move |_, _| player.update_next()
            ),
        );
        settings.connect_changed(
            Some("replaygain"),
            glib::clone!(
                #[weak]
                player,
                move |_, _| player.replaygain_switched()
            ),
        );
        // Songs ↔ albums while shuffled: shuffle again the new way.
        settings.connect_changed(
            Some("shuffle-albums"),
            glib::clone!(
                #[weak]
                player,
                move |_, _| {
                    if player.imp().queue.borrow().is_shuffled() {
                        player.shuffle_queue(false);
                        player.shuffle_queue(true);
                    }
                }
            ),
        );
        // Mixing switched or changed: redo the queue's suggestions.
        for key in [
            "mix-similar",
            "mix-every",
            "mix-genre",
            "mix-bpm",
            "mix-artist",
            "mix-sound",
            "mix-bpm-tolerance",
        ] {
            settings.connect_changed(
                Some(key),
                glib::clone!(
                    #[weak]
                    player,
                    move |_, _| player.remix()
                ),
            );
        }
        imp.settings.set(settings).expect("set once");

        let mut engines = Vec::new();
        for index in 0..2 {
            match playback::Player::new() {
                Ok((engine, events)) => {
                    engine.set_volume(player.settings().double("volume"));
                    engines.push(engine);
                    glib::spawn_future_local(glib::clone!(
                        #[weak]
                        player,
                        async move {
                            while let Ok(event) = events.recv().await {
                                player.engine_event(index, event);
                            }
                        }
                    ));
                }
                Err(err) => {
                    tracing::error!("Playback is unavailable: {err}");
                    break;
                }
            }
        }
        if !engines.is_empty() {
            imp.engines.set(engines).ok().expect("set once");
        }
        player.setup_actions();
        player.apply_replaygain();
        player
    }

    pub fn settings(&self) -> &gio::Settings {
        self.imp().settings.get().expect("set in new()")
    }

    fn library(&self) -> &Library {
        self.imp().library.get().expect("set in new()")
    }

    /// The engine that plays now.
    fn engine(&self) -> Option<&playback::Player> {
        self.engine_at(self.imp().active.get())
    }

    fn engine_at(&self, index: usize) -> Option<&playback::Player> {
        self.imp().engines.get()?.get(index)
    }

    fn all_engines(&self) -> &[playback::Player] {
        self.imp().engines.get().map_or(&[], Vec::as_slice)
    }

    /// An engine's event: its own bookkeeping, then the player's — only for
    /// the engine that plays (one fading out has ended already).
    fn engine_event(&self, index: usize, event: playback::EngineEvent) {
        if let Some(event) = self.engine_at(index).and_then(|e| e.take_event(event))
            && index == self.imp().active.get()
        {
            self.handle_event(event);
        }
    }

    pub fn actions(&self) -> &gio::SimpleActionGroup {
        &self.imp().actions
    }

    /// The current track and what follows, for the queue view.
    pub fn queue_model(&self) -> &gio::ListStore {
        self.imp().queue_model.get().expect("set in constructed()")
    }

    pub fn has_previous(&self) -> bool {
        self.is_remote() || self.imp().queue.borrow().current().is_some()
    }

    pub fn has_next(&self) -> bool {
        self.is_remote() || self.imp().queue.borrow().peek_next(false).is_some()
    }

    fn setup_actions(&self) {
        let actions = &self.imp().actions;
        let entries = [
            gio::ActionEntry::builder("play-pause")
                .activate(glib::clone!(
                    #[weak(rename_to = player)]
                    self,
                    move |_: &gio::SimpleActionGroup, _, _| player.play_pause()
                ))
                .build(),
            gio::ActionEntry::builder("next")
                .activate(glib::clone!(
                    #[weak(rename_to = player)]
                    self,
                    move |_: &gio::SimpleActionGroup, _, _| player.next()
                ))
                .build(),
            gio::ActionEntry::builder("previous")
                .activate(glib::clone!(
                    #[weak(rename_to = player)]
                    self,
                    move |_: &gio::SimpleActionGroup, _, _| player.previous()
                ))
                .build(),
            gio::ActionEntry::builder("shuffle")
                .state(false.to_variant())
                .change_state(glib::clone!(
                    #[weak(rename_to = player)]
                    self,
                    move |_: &gio::SimpleActionGroup, _, value| {
                        if let Some(on) = value.and_then(|v| v.get::<bool>()) {
                            player.set_shuffle(on);
                        }
                    }
                ))
                .build(),
            gio::ActionEntry::builder("repeat")
                .activate(glib::clone!(
                    #[weak(rename_to = player)]
                    self,
                    move |_: &gio::SimpleActionGroup, _, _| player.cycle_repeat()
                ))
                .build(),
            gio::ActionEntry::builder("clear-queue")
                .activate(glib::clone!(
                    #[weak(rename_to = player)]
                    self,
                    move |_: &gio::SimpleActionGroup, _, _| player.clear_upcoming()
                ))
                .build(),
        ];
        actions.add_action_entries(entries);
        self.update_actions();
    }

    fn set_action_enabled(&self, name: &str, enabled: bool) {
        if let Some(action) = self
            .imp()
            .actions
            .lookup_action(name)
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(enabled);
        }
    }

    fn update_actions(&self) {
        let (has_current, has_next, has_upcoming) = {
            let queue = self.imp().queue.borrow();
            let current = queue.current_index();
            (
                current.is_some(),
                queue.peek_next(false).is_some(),
                current.is_some_and(|c| c + 1 < queue.items().len()),
            )
        };
        if self.is_remote() {
            for name in ["play-pause", "next", "previous"] {
                self.set_action_enabled(name, true);
            }
            self.set_action_enabled("clear-queue", has_upcoming);
            return;
        }
        let has_engine = self.engine().is_some();
        self.set_action_enabled("play-pause", has_engine && has_current);
        self.set_action_enabled("next", has_engine && has_next);
        self.set_action_enabled("previous", has_engine && has_current);
        self.set_action_enabled("clear-queue", has_upcoming);
    }

    // Starting playback ------------------------------------------------------

    /// Plays an album from `start` (a track index), shuffled or in order.
    pub fn play_album(&self, album_id: i64, start: Option<usize>, shuffle: bool) {
        let tracks = self.library().album_tracks(album_id);
        if tracks.is_empty() {
            return;
        }
        let ids: Vec<i64> = tracks.iter().map(TrackObject::id).collect();
        self.cache_tracks(tracks);
        self.imp().context_name.replace(None);
        self.imp().queue.borrow_mut().play_context_by(
            &ids,
            start,
            Some(album_id),
            shuffle,
            |id| self.spread_key(id),
            &mut rand::rng(),
        );
        self.load_current(true, 0);
        self.mix_upcoming();
        self.queue_changed();
    }

    /// Spotify's songs play now: streamed here, or on a device.
    pub fn spotify_plays(&self) -> bool {
        self.is_remote() || self.spotify().can_stream()
    }

    /// Spotify's songs can go into the queue: they play now, or probably
    /// will by the time it's their turn.
    pub fn queues_spotify(&self) -> bool {
        joins_queue(self.spotify_plays(), &self.spotify().stream_status())
    }

    /// The songs of a list that can play now, and where it starts: Spotify's
    /// are left out while they don't play, as in a playlist, instead of
    /// stopping the music when their turn comes. `None` when nothing is
    /// left or the song to start with is one of them. Says so. `all`: they
    /// stay.
    fn keep_playable(
        &self,
        tracks: Vec<TrackObject>,
        start: Option<usize>,
        all: bool,
    ) -> Option<(Vec<TrackObject>, Option<usize>)> {
        if tracks.is_empty() {
            return None;
        }
        if all {
            return Some((tracks, start));
        }
        let ids: Vec<i64> = tracks.iter().map(TrackObject::id).collect();
        let Some(start) = start_in_library(&ids, start) else {
            self.emit_by_name::<()>("message", &[&only_on_spotify_hint()]);
            return None;
        };
        let count = tracks.len();
        let kept: Vec<_> = tracks.into_iter().filter(|t| !t.is_stand_in()).collect();
        if kept.len() < count {
            let text = only_on_spotify_skipped(count - kept.len());
            self.emit_by_name::<()>("message", &[&text]);
        }
        Some((kept, start))
    }

    /// Plays a list of tracks (an artist's albums), in order or shuffled.
    /// `name` is the context for "Next From: …" (an artist or playlist);
    /// `start` the track to begin with.
    pub fn play_tracks(
        &self,
        tracks: Vec<TrackObject>,
        start: Option<usize>,
        shuffle: bool,
        name: Option<String>,
    ) {
        let Some((tracks, start)) = self.keep_playable(tracks, start, self.spotify_plays()) else {
            return;
        };
        let ids: Vec<i64> = tracks.iter().map(TrackObject::id).collect();
        self.cache_tracks(tracks);
        self.imp().context_name.replace(name);
        let start = start.or((!shuffle).then_some(0));
        self.imp().queue.borrow_mut().play_context_by(
            &ids,
            start,
            None,
            shuffle,
            |id| self.spread_key(id),
            &mut rand::rng(),
        );
        self.load_current(true, 0);
        self.mix_upcoming();
        self.queue_changed();
    }

    /// Plays `first`, a list's first song, while the others are still
    /// looked for. Returns the list for `extend_list`; `None` when `first`
    /// can't play.
    pub fn play_open_list(&self, first: TrackObject, name: String) -> Option<u64> {
        let before = self.imp().queue.borrow().run();
        self.play_tracks(vec![first], None, false, Some(name));
        let list = self.imp().queue.borrow().run();
        (list != before).then_some(list)
    }

    /// Changes when the user picks another song (`Queue::choices`).
    pub fn choices(&self) -> u64 {
        self.imp().queue.borrow().choices()
    }

    /// Adds a song found meanwhile to the end of the `list`. False when it
    /// no longer plays (another one was started, or the queue cleared).
    pub fn extend_list(&self, list: u64, track: TrackObject) -> bool {
        let id = track.id();
        self.cache_tracks(vec![track]);
        if !self.imp().queue.borrow_mut().append_to_context(list, id) {
            return false;
        }
        // A device got the songs known at the start.
        self.forward(RemoteCommand::Queue(vec![id]));
        self.queue_changed();
        true
    }

    /// All songs of the `list` are in: similar ones are mixed in now.
    pub fn finish_list(&self, list: u64) {
        if self.imp().queue.borrow().run() == list {
            self.remix();
        }
    }

    /// Inserts tracks after the current one.
    pub fn play_next(&self, tracks: Vec<TrackObject>) {
        let Some((tracks, _)) = self.keep_playable(tracks, None, self.queues_spotify()) else {
            return;
        };
        let ids: Vec<i64> = tracks.iter().map(TrackObject::id).collect();
        // Spotify's queue only takes songs at its end, which plays next.
        if self.forward(RemoteCommand::Queue(ids.clone())) {
            return;
        }
        let was_empty = self.imp().queue.borrow().current().is_none();
        self.cache_tracks(tracks);
        self.imp().queue.borrow_mut().play_next(&ids);
        self.after_adding(was_empty);
    }

    /// Adds tracks to the end of "Next up".
    pub fn add_to_queue(&self, tracks: Vec<TrackObject>) {
        let Some((tracks, _)) = self.keep_playable(tracks, None, self.queues_spotify()) else {
            return;
        };
        let ids: Vec<i64> = tracks.iter().map(TrackObject::id).collect();
        if self.forward(RemoteCommand::Queue(ids.clone())) {
            return;
        }
        let was_empty = self.imp().queue.borrow().current().is_none();
        self.cache_tracks(tracks);
        self.imp().queue.borrow_mut().add(&ids);
        self.after_adding(was_empty);
    }

    fn after_adding(&self, was_empty: bool) {
        if was_empty {
            // Nothing was queued: show the first added track, paused.
            self.load_current(false, 0);
        }
        self.queue_changed();
        self.emit_by_name::<()>("message", &[&gettext("Added to the queue")]);
    }

    /// Plays the queue entry at `offset` in the queue model (0 = current).
    pub fn jump_to_upcoming(&self, offset: usize) {
        let index = self.imp().queue.borrow().current_index().unwrap_or(0) + offset;
        if self.imp().queue.borrow_mut().jump(index).is_some() {
            self.load_current(true, 0);
            self.queue_changed();
        }
    }

    /// Moves an upcoming entry (drag & drop); offsets as in the queue model.
    pub fn move_upcoming(&self, from: usize, to: usize) {
        let current = self.imp().queue.borrow().current_index().unwrap_or(0);
        let moved = self
            .imp()
            .queue
            .borrow_mut()
            .move_item(current + from, current + to);
        if moved {
            self.queue_changed();
        }
    }

    /// The album the queue was started from, for "Next From: …".
    pub fn context_title(&self) -> Option<String> {
        if let Some(name) = self.imp().context_name.borrow().clone() {
            return Some(name);
        }
        let album = self.imp().queue.borrow().context_album()?;
        self.library()
            .db()?
            .album(album)
            .ok()
            .flatten()
            .map(|a| a.title)
    }

    /// The current song and all that follow (more than the queue view's
    /// rows), for "Save as Playlist".
    pub fn current_and_upcoming_ids(&self) -> Vec<i64> {
        let queue = self.imp().queue.borrow();
        queue.from_current().iter().map(|i| i.track_id).collect()
    }

    /// The last `limit` played songs, oldest first.
    pub fn history(&self, limit: usize) -> Vec<TrackObject> {
        let library = self.library();
        let ids = library
            .db()
            .and_then(|db| db.history(limit).ok())
            .unwrap_or_default();
        let tracks = library.tracks(&ids);
        ids.iter()
            .filter_map(|id| tracks.get(id).cloned().map(TrackObject::new))
            .collect()
    }

    /// Empties "Recently Played".
    pub fn clear_history(&self) {
        let cleared = self.library().db().map(|mut db| db.clear_history());
        match cleared {
            Some(Ok(())) => self.emit_by_name::<()>("history-changed", &[]),
            Some(Err(err)) => tracing::warn!("Cannot clear the play history: {err}"),
            None => {}
        }
    }

    /// A song that played until `played` ms (from the library, streamed or
    /// a device's): into Recently Played and, unless turned off, the
    /// listening statistics, if that was long enough to count (§6.2).
    fn record_history(&self, track: &TrackObject, played: u64) {
        if played == 0 || played < (track.duration_ms() / 2).min(HISTORY_MIN_MS) {
            return;
        }
        let Some(track_id) = self.spotify().durable_id(track) else {
            return;
        };
        let Some(mut db) = self.library().db() else {
            return;
        };
        let now = crate::metadata::now();
        let played = match track.duration_ms() {
            0 => played,
            duration => played.min(duration),
        };
        if self.settings().boolean("listening-stats")
            && let Err(err) = db.log_play(track_id, now, played)
        {
            tracing::warn!("Cannot log the play for the statistics: {err}");
        }
        match db.add_history(track_id, now) {
            Ok(()) => {
                drop(db);
                self.emit_by_name::<()>("history-changed", &[]);
            }
            Err(err) => tracing::warn!("Cannot record the play history: {err}"),
        }
    }

    /// Plays `track` right away; the rest of the queue stays.
    pub fn play_now(&self, track: TrackObject) {
        let id = track.id();
        let Some((tracks, _)) = self.keep_playable(vec![track], Some(0), self.spotify_plays())
        else {
            return;
        };
        self.cache_tracks(tracks);
        let had_current = self.imp().queue.borrow().current().is_some();
        self.imp().queue.borrow_mut().play_next(&[id]);
        if had_current {
            self.imp().queue.borrow_mut().advance(false);
        } else {
            self.imp().queue.borrow_mut().count_choice();
        }
        self.load_current(true, 0);
        self.queue_changed();
    }

    /// Removes the queue entry at `offset` in the queue model (> 0).
    pub fn remove_upcoming(&self, offset: usize) {
        let index = self.imp().queue.borrow().current_index().unwrap_or(0) + offset;
        if self.imp().queue.borrow_mut().remove(index) {
            self.queue_changed();
        }
    }

    fn clear_upcoming(&self) {
        self.imp().queue.borrow_mut().clear_upcoming();
        self.queue_changed();
    }

    fn cache_tracks(&self, tracks: Vec<TrackObject>) {
        let mut cache = self.imp().tracks.borrow_mut();
        for track in tracks {
            cache.insert(track.id(), track);
        }
    }

    /// A song's artist (the credit's first, lower case) and album, to
    /// spread a shuffle out (`jewelcase_core::spread`).
    fn spread_key(&self, id: i64) -> SpreadKey {
        let Some(track) = self.track(id) else {
            return SpreadKey::default();
        };
        let artist = track.artist().and_then(|credit| {
            track_artist_names(&credit)
                .into_iter()
                .next()
                .map(|a| a.to_lowercase())
        });
        SpreadKey {
            artist,
            album: track.track().album_id,
        }
    }

    fn track(&self, id: i64) -> Option<TrackObject> {
        if let Some(track) = self.imp().tracks.borrow().get(&id) {
            return Some(track.clone());
        }
        let track = self
            .library()
            .tracks(&[id])
            .remove(&id)
            .map(TrackObject::new)?;
        self.imp().tracks.borrow_mut().insert(id, track.clone());
        Some(track)
    }

    // Transport --------------------------------------------------------------

    pub fn play_pause(&self) {
        if self.forward(RemoteCommand::PlayPause) {
            return;
        }
        self.finish_crossfade();
        if self.imp().streaming.get() {
            let spotify = self.spotify();
            match self.imp().state.get() {
                State::Playing => {
                    spotify.stream_pause();
                    self.set_state(State::Paused);
                }
                State::Paused => {
                    spotify.stream_play();
                    self.set_state(State::Playing);
                }
                State::Stopped => self.load_current(true, self.position()),
            }
            return;
        }
        let Some(engine) = self.engine() else { return };
        match self.imp().state.get() {
            State::Playing => {
                engine.pause();
                self.set_state(State::Paused);
            }
            State::Paused => {
                engine.play();
                self.set_state(State::Playing);
            }
            State::Stopped => self.load_current(true, self.position()),
        }
    }

    /// Media keys and MPRIS: in remote mode for the device (whose state is
    /// `playing`; the local state stays paused meanwhile).
    pub fn play(&self) {
        if self.is_remote() {
            if !self.playing() {
                self.forward(RemoteCommand::PlayPause);
            }
        } else if self.imp().state.get() != State::Playing {
            self.play_pause();
        }
    }

    pub fn pause(&self) {
        if self.is_remote() {
            if self.playing() {
                self.forward(RemoteCommand::Pause);
            }
        } else if self.imp().state.get() == State::Playing {
            self.play_pause();
        }
    }

    pub fn stop(&self) {
        if self.is_remote() {
            self.forward(RemoteCommand::Pause);
            return;
        }
        self.finish_crossfade();
        if let Some(engine) = self.engine() {
            engine.stop();
        }
        if self.imp().streaming.get() {
            self.spotify().stream_stop();
        }
        self.set_state(State::Stopped);
        self.give_up_position();
    }

    /// The current song goes back to its start: what was heard of it
    /// counts now, as leaving it later finds it at the start.
    fn give_up_position(&self) {
        if let Some(track) = self.current_track() {
            self.record_history(&track, self.position());
        }
        self.set_position(0);
    }

    pub fn next(&self) {
        if self.forward(RemoteCommand::Next) {
            self.imp().queue.borrow_mut().count_choice();
            return;
        }
        self.finish_crossfade();
        let advanced = self.imp().queue.borrow_mut().advance(false).is_some();
        if advanced {
            self.load_current(self.imp().state.get() == State::Playing, 0);
            self.queue_changed();
        }
    }

    pub fn previous(&self) {
        if self.forward(RemoteCommand::Previous) {
            self.imp().queue.borrow_mut().count_choice();
            return;
        }
        self.finish_crossfade();
        if self.position() > RESTART_THRESHOLD_MS {
            self.seek(0);
            return;
        }
        let moved = self.imp().queue.borrow_mut().go_previous().is_some();
        if moved {
            self.load_current(self.imp().state.get() == State::Playing, 0);
            self.queue_changed();
        } else {
            self.seek(0);
        }
    }

    pub fn seek(&self, ms: u64) {
        // 0: the length isn't known yet (GStreamer reports it later).
        let duration = self.duration();
        let ms = if duration > 0 { ms.min(duration) } else { ms };
        if self.forward(RemoteCommand::Seek(ms)) {
            self.imp()
                .remote_clock
                .set(Some((std::time::Instant::now(), ms)));
            self.set_position(ms);
            self.emit_by_name::<()>("seeked", &[]);
            return;
        }
        self.finish_crossfade();
        if self.imp().streaming.get() {
            if self.imp().state.get() != State::Stopped {
                self.spotify().stream_seek(ms);
            }
        } else if let Some(engine) = self.engine()
            && self.imp().state.get() != State::Stopped
        {
            engine.seek(ms);
        }
        self.set_position(ms);
        self.emit_by_name::<()>("seeked", &[]);
        self.schedule_save();
    }

    pub fn set_shuffle(&self, shuffle: bool) {
        if !self.forward(RemoteCommand::Shuffle(shuffle)) {
            self.shuffle_queue(shuffle);
        }
    }

    /// Shuffles the queue here, also while a device plays.
    fn shuffle_queue(&self, shuffle: bool) {
        // "Shuffle albums" (§7): albums in random order, each in order.
        let albums = self.settings().boolean("shuffle-albums");
        let album_of = |id: i64| self.track(id).and_then(|t| t.track().album_id);
        self.imp().queue.borrow_mut().set_shuffle_by(
            shuffle,
            albums.then_some(album_of),
            Some(|id| self.spread_key(id)),
            &mut rand::rng(),
        );
        // Suggestions go where the new order puts album songs.
        self.mix_upcoming();
        self.queue_changed();
        self.apply_replaygain();
    }

    pub fn set_repeat(&self, repeat: RepeatMode) {
        if self.forward(RemoteCommand::Repeat(repeat)) {
            return;
        }
        self.imp().queue.borrow_mut().set_repeat(repeat);
        self.queue_changed();
    }

    fn cycle_repeat(&self) {
        let repeat = if self.is_remote() {
            RepeatMode::from_str_lossy(&self.repeat()).cycle()
        } else {
            self.imp().queue.borrow().repeat().cycle()
        };
        self.set_repeat(repeat);
    }

    /// The chosen volume (the engines may be mid-crossfade).
    pub fn volume(&self) -> f64 {
        self.settings().double("volume")
    }

    pub fn set_volume(&self, volume: f64) {
        // From anywhere (MPRIS clients too): out-of-range values don't
        // reach GStreamer.
        let volume = volume.clamp(0.0, 1.0);
        if self.forward(RemoteCommand::Volume(volume)) {
            return;
        }
        // Mid-crossfade, the fade picks the new volume up.
        if self.imp().fade.borrow().is_none() {
            for engine in self.all_engines() {
                engine.set_volume(volume);
            }
        }
        if self.imp().streaming.get() {
            self.spotify().stream_volume(volume);
        }
        let _ = self.settings().set_double("volume", volume);
    }

    // Remote mode (§9.3) ------------------------------------------------

    pub fn is_remote(&self) -> bool {
        self.imp().remote.borrow().is_some()
    }

    /// Bars for the visualizer (CONCEPT.md §4.3), low to high, 0 to 1:
    /// the spectrum of the local song as it's heard now. None while
    /// paused, for Spotify songs (Soloist plays them itself) and between
    /// frames.
    pub fn spectrum_bars(&self, count: usize) -> Option<Vec<f32>> {
        if !self.imp().playing.get() || self.plays_from_spotify() {
            return None;
        }
        let frame = self.engine()?.spectrum_now()?;
        Some(playback::spectrum_bars(&frame, count))
    }

    /// A visualizer appeared (`true`) or went away.
    pub fn use_spectrum(&self, on: bool) {
        let imp = self.imp();
        let users = if on {
            imp.spectrum_users.get() + 1
        } else {
            imp.spectrum_users.get().saturating_sub(1)
        };
        imp.spectrum_users.set(users);
        for engine in self.all_engines() {
            engine.set_spectrum(users > 0);
        }
    }

    /// The length Spotify reports for the song streaming now, if the
    /// library knew none (`set_stream_duration`): the progress bar and
    /// seeking need it.
    pub fn learn_stream_duration(&self, track_id: i64, ms: u64) {
        let imp = self.imp();
        if ms == 0
            || imp.duration.get() != 0
            || !self.current_track().is_some_and(|t| t.id() == track_id)
        {
            return;
        }
        imp.duration.set(ms);
        imp.duration_learned.set(true);
        self.notify_duration();
    }

    /// The song plays from Spotify: streamed, or on a Spotify device.
    pub fn plays_from_spotify(&self) -> bool {
        self.is_remote() || self.current_track().is_some_and(|t| t.is_stand_in())
    }

    /// Sends a command to the remote device; false when playing here.
    fn forward(&self, command: RemoteCommand) -> bool {
        // Not borrowed while it runs: a handler may end remote mode.
        let handler = self.imp().remote.borrow().clone();
        match handler {
            Some(handler) => {
                handler(command);
                true
            }
            None => false,
        }
    }

    /// Hands the controls to a Spotify device. Local playback pauses.
    pub fn enter_remote(&self, device: &str, handler: impl Fn(RemoteCommand) + 'static) {
        let imp = self.imp();
        if !self.is_remote() {
            // A fade's other song stops too, not only the active engine.
            self.finish_crossfade();
            if imp.state.get() == State::Playing {
                if imp.streaming.get() {
                    // A streamed song stops here too, not only once Spotify
                    // Connect moves playback (not for the receiver: Soloist
                    // plays someone else's music then).
                    let spotify = self.spotify();
                    if !spotify.soloist_receiving() {
                        spotify.stream_pause();
                        self.set_state(State::Paused);
                    }
                } else if let Some(engine) = self.engine() {
                    engine.pause();
                    self.set_state(State::Paused);
                }
            }
            imp.local_position.set(self.position());
            let uid = imp.queue.borrow().current().map(|item| item.uid);
            imp.local_song.replace(uid.zip(self.current_track()));
            self.save();
        }
        imp.remote.replace(Some(std::rc::Rc::new(handler)));
        self.set_remote_device(Some(device));
        self.update_actions();
    }

    pub fn set_remote_receiver(&self, receiver: bool) {
        if self.imp().remote_receiver.replace(receiver) != receiver {
            self.notify_remote_receiver();
        }
    }

    pub fn set_remote_device(&self, device: Option<&str>) {
        let imp = self.imp();
        if imp.remote_device.borrow().as_deref() != device {
            imp.remote_device.replace(device.map(str::to_owned));
            self.notify_remote_device();
        }
    }

    /// Shows what the remote device plays.
    pub fn show_remote(
        &self,
        track: Option<TrackObject>,
        playing: bool,
        position: u64,
        shuffle: bool,
        repeat: RepeatMode,
    ) {
        let imp = self.imp();
        if !self.is_remote() {
            return;
        }
        let changed = imp.current_track.borrow().as_ref().map(TrackObject::id)
            != track.as_ref().map(TrackObject::id);
        // The same song again, now with its cover (downloaded meanwhile).
        let new_cover = !changed
            && imp
                .current_track
                .borrow()
                .as_ref()
                .and_then(|t| t.cover_key().map(str::to_owned))
                != track
                    .as_ref()
                    .and_then(|t| t.cover_key().map(str::to_owned));
        let duration = track.as_ref().map_or(0, TrackObject::duration_ms);
        imp.current_track.replace(track);
        imp.duration_learned.set(false);
        if imp.duration.replace(duration) != duration {
            self.notify_duration();
        }
        if changed || new_cover {
            self.notify_current_track();
        }
        imp.remote_clock
            .set(playing.then(|| (std::time::Instant::now(), position)));
        self.set_position(position);
        if changed {
            self.emit_by_name::<()>("seeked", &[]);
        }
        if imp.playing.replace(playing) != playing {
            self.notify_playing();
        }
        self.show_shuffle_repeat(shuffle, repeat);
        // Move the position along between reports (lyrics follow it).
        if playing && imp.remote_tick.borrow().is_none() {
            let source = glib::timeout_add_local(
                TICK,
                glib::clone!(
                    #[weak(rename_to = player)]
                    self,
                    #[upgrade_or]
                    glib::ControlFlow::Break,
                    move || {
                        if let Some((at, ms)) = player.imp().remote_clock.get() {
                            let now = ms + at.elapsed().as_millis() as u64;
                            player.set_position(now.min(player.duration()));
                        }
                        glib::ControlFlow::Continue
                    }
                ),
            );
            imp.remote_tick.replace(Some(source));
        } else if !playing && let Some(source) = imp.remote_tick.take() {
            source.remove();
        }
    }

    /// Shows shuffle and repeat (the queue's, or the remote device's).
    fn show_shuffle_repeat(&self, shuffle: bool, repeat: RepeatMode) {
        let imp = self.imp();
        if imp.shuffle.replace(shuffle) != shuffle {
            self.notify_shuffle();
        }
        if let Some(action) = imp
            .actions
            .lookup_action("shuffle")
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_state(&shuffle.to_variant());
        }
        if *imp.repeat.borrow() != repeat.as_str() {
            imp.repeat.replace(repeat.as_str().to_owned());
            self.notify_repeat();
        }
    }

    /// The device's current song and queue (remote mode).
    pub fn remote_queue(&self) -> &gio::ListStore {
        self.imp().remote_queue.get().expect("set in constructed()")
    }

    pub fn set_remote_queue(&self, tracks: Vec<TrackObject>) {
        let entries: Vec<QueueEntry> = tracks
            .into_iter()
            .enumerate()
            .map(|(offset, track)| {
                QueueEntry::new(offset, track, jewelcase_core::queue::Origin::Context)
            })
            .collect();
        let model = self.remote_queue();
        model.splice(0, model.n_items(), &entries);
    }

    /// Back to playing here, paused where the local queue was; or the
    /// device's song goes on here, from that position (`goes_on`).
    pub fn leave_remote(&self, goes_on: Option<(TrackObject, u64)>) {
        let imp = self.imp();
        if imp.remote.take().is_none() {
            return;
        }
        if let Some(source) = imp.remote_tick.take() {
            source.remove();
        }
        imp.remote_clock.set(None);
        self.remote_queue().remove_all();
        self.set_remote_receiver(false);
        self.set_remote_device(None);
        let goes_on = goes_on.map(|(track, ms)| {
            imp.queue.borrow_mut().go_to(track.id());
            self.cache_tracks(vec![track]);
            ms
        });
        let current = imp.queue.borrow().current().copied();
        let (local_uid, local_track) = imp.local_song.take().unzip();
        let moved_on = current.map(|item| item.uid) != local_uid;
        if let Some(ms) = goes_on {
            if moved_on && let Some(track) = local_track {
                self.record_history(&track, imp.local_position.get());
            }
            // Still the same play of the device's song: counted once, when
            // it's over here.
            self.set_position(0);
            self.load_current(true, ms);
            self.queue_changed();
            return;
        }
        // Something else was started meanwhile (it played on the device):
        // the engine still holds the old song, so the new one is loaded.
        if moved_on {
            if imp.playing.replace(false) {
                self.notify_playing();
            }
            self.load_current(false, 0);
            self.queue_changed();
            return;
        }
        let track = current.and_then(|item| self.track(item.track_id));
        let duration = track.as_ref().map_or(0, TrackObject::duration_ms);
        imp.current_track.replace(track);
        imp.duration.replace(duration);
        imp.duration_learned.set(false);
        self.notify_duration();
        self.notify_current_track();
        self.set_position(imp.local_position.get());
        self.emit_by_name::<()>("seeked", &[]);
        self.set_state(if imp.state.get() == State::Stopped {
            State::Stopped
        } else {
            State::Paused
        });
        if imp.playing.replace(false) {
            self.notify_playing();
        }
        self.queue_changed();
    }

    /// Plays the queue's current song here (after remote mode ended).
    pub fn play_current(&self) {
        self.load_current(true, 0);
    }

    /// The current track and up to `limit` after it (remote hand-over).
    pub fn upcoming_track_ids(&self, limit: usize) -> Vec<i64> {
        let queue = self.imp().queue.borrow();
        let start = queue.current_index().unwrap_or(0);
        queue
            .items()
            .iter()
            .skip(start)
            .take(limit)
            .map(|i| i.track_id)
            .collect()
    }

    // Internals --------------------------------------------------------------

    /// Loads the queue's current track into GStreamer.
    fn load_current(&self, play: bool, start_ms: u64) {
        // Remote mode: what was started plays on the device; the local
        // queue only feeds it.
        if self.is_remote() {
            if play {
                self.leave_local_song();
                let ids = self.upcoming_track_ids(REMOTE_HAND_OVER);
                self.forward(RemoteCommand::Play(ids));
            }
            return;
        }
        let imp = self.imp();
        self.finish_crossfade();
        imp.pending_next.set(None);
        let current = imp.queue.borrow().current().copied();
        let track = current.and_then(|item| self.track(item.track_id));
        self.set_current_track_from(track.clone(), start_ms == 0);

        let Some(track) = track else {
            self.stop();
            return;
        };
        // A Spotify song that isn't in the library: streamed (§9.4).
        if track.is_stand_in() {
            self.load_stream(&track, play, start_ms);
            return;
        }
        if imp.streaming.replace(false) {
            self.spotify().stream_stop();
        }
        let Some(engine) = self.engine() else { return };
        let Some(uri) = playback::file_uri(&track.track().record.path) else {
            return;
        };
        self.apply_replaygain();
        engine.load(&uri, start_ms, play);
        self.set_position(start_ms);
        self.set_state(if play { State::Playing } else { State::Paused });
        self.emit_by_name::<()>("seeked", &[]);
        self.update_next();
    }

    /// The local queue moved on while a device plays: the song that waited
    /// here is over, and its position isn't the new one's.
    fn leave_local_song(&self) {
        let imp = self.imp();
        let uid = imp.queue.borrow().current().map(|item| item.uid);
        let waits = |(local, _): &(u64, TrackObject)| Some(*local) == uid;
        if imp.local_song.borrow().as_ref().is_none_or(waits) {
            return;
        }
        if let Some((_, track)) = imp.local_song.take() {
            self.record_history(&track, imp.local_position.replace(0));
        }
    }

    // Crossfade -------------------------------------------------------

    /// Seconds of crossfade (Preferences); 0 is off.
    fn crossfade_ms(&self) -> u64 {
        u64::try_from(self.settings().int("crossfade")).unwrap_or(0) * 1000
    }

    /// The change to `next` fades: both songs are files, crossfade is on,
    /// not Repeat One, and (unless chosen) not the next song of an album
    /// playing in order.
    fn crossfades_into(&self, next: &TrackObject) -> bool {
        let length = self.crossfade_ms();
        if length == 0 || next.is_stand_in() || self.imp().streaming.get() || self.is_remote() {
            return false;
        }
        let Some(current) = self.current_track() else {
            return false;
        };
        if current.is_stand_in() || self.repeat() == RepeatMode::One.as_str() {
            return false;
        }
        // Too short to fade both ends.
        if current.duration_ms() < length * 2 + 1000 || next.duration_ms() < length * 2 + 1000 {
            return false;
        }
        let same_album =
            current.track().album_id.is_some() && current.track().album_id == next.track().album_id;
        !(same_album
            && !self.imp().queue.borrow().is_shuffled()
            && !self.settings().boolean("crossfade-albums"))
    }

    /// Where a song's music starts and ends, from the analysis.
    fn song_edges(&self, track_id: i64) -> Option<jewelcase_core::analysis::Edges> {
        if track_id < 0 {
            return None;
        }
        if let Some(edges) = self.imp().edges.borrow().get(&track_id) {
            return *edges;
        }
        let edges = self
            .library()
            .db()
            .and_then(|db| db.song_edges(track_id).ok().flatten());
        self.imp().edges.borrow_mut().insert(track_id, edges);
        edges
    }

    /// When the fade starts and how long it takes. Smart: from where the
    /// song gets quiet to where it's over (at most the setting, at least
    /// a short overlap for abrupt endings); else the last seconds.
    fn crossfade_plan(&self, track_id: i64, duration: u64) -> (u64, u64) {
        let longest = self.crossfade_ms();
        let smart = self.settings().boolean("crossfade-smart");
        // An end at the analysis' 20-minute cut (stored before such songs
        // lost their edges) isn't the song's end.
        if smart
            && let Some(edges) = self.song_edges(track_id)
            && edges.end_ms < 20 * 60 * 1000 - 1000
        {
            let end = edges.end_ms.min(duration);
            let length = end
                .saturating_sub(edges.outro_ms)
                .clamp(SMART_FADE_MIN_MS.min(longest), longest);
            return (end.saturating_sub(length), length);
        }
        (duration.saturating_sub(longest), longest)
    }

    /// While playing: near the end, the next song starts on the other
    /// engine and the two fade into each other.
    fn maybe_crossfade(&self, position: u64) {
        let imp = self.imp();
        if self.crossfade_ms() == 0
            || imp.fade.borrow().is_some()
            || imp.state.get() != State::Playing
        {
            return;
        }
        let duration = self.duration();
        let Some(current) = self.current_track() else {
            return;
        };
        let (start, length) = self.crossfade_plan(current.id(), duration);
        if duration == 0 || position < start {
            return;
        }
        let next = {
            let queue = imp.queue.borrow();
            queue.peek_next(true).map(|i| queue.items()[i])
        };
        let Some(next) = next else { return };
        let Some(track) = self.track(next.track_id) else {
            return;
        };
        if !self.crossfades_into(&track) {
            return;
        }
        let Some(uri) = playback::file_uri(&track.track().record.path) else {
            return;
        };
        let old = imp.active.get();
        let new = 1 - old;
        let Some(engine) = self.engine_at(new) else {
            return;
        };
        // Smart: the next song starts after its silence.
        let lead_in = if self.settings().boolean("crossfade-smart") {
            self.song_edges(track.id())
                .map_or(0, |e| e.lead_in_ms.min(SMART_LEAD_IN_MAX_MS))
        } else {
            0
        };
        tracing::debug!(
            "Crossfade into “{}” ({length} ms, from {lead_in} ms)",
            track.title()
        );
        // The next song is now the current one.
        imp.queue.borrow_mut().advance(true);
        imp.pending_next.set(None);
        if let Some(previous) = self.engine_at(old) {
            previous.set_next(None);
        }
        imp.active.set(new);
        engine.set_volume(0.0);
        engine.set_album_gain(self.album_gain());
        self.apply_measured_gain(engine, track.id());
        engine.load(&uri, lead_in, true);
        self.set_current_track_from(Some(track), true);
        self.set_position(lead_in);
        self.emit_by_name::<()>("seeked", &[]);
        let timer = glib::timeout_add_local(
            Duration::from_millis(40),
            glib::clone!(
                #[weak(rename_to = player)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || player.crossfade_step()
            ),
        );
        imp.fade.replace(Some(Fade {
            old,
            started: std::time::Instant::now(),
            length_ms: length,
            timer: Some(timer),
        }));
        self.queue_changed();
    }

    /// One step of the fade: equal power, so the middle doesn't dip.
    fn crossfade_step(&self) -> glib::ControlFlow {
        let imp = self.imp();
        let (old, progress) = {
            let fade = imp.fade.borrow();
            let Some(fade) = fade.as_ref() else {
                return glib::ControlFlow::Break;
            };
            (
                fade.old,
                fade.started.elapsed().as_millis() as f64 / fade.length_ms.max(1) as f64,
            )
        };
        if progress >= 1.0 {
            // The timer ends itself: don't remove it again.
            if let Some(fade) = imp.fade.borrow_mut().as_mut() {
                fade.timer = None;
            }
            self.finish_crossfade();
            return glib::ControlFlow::Break;
        }
        let volume = self.volume();
        let angle = progress * std::f64::consts::FRAC_PI_2;
        if let Some(engine) = self.engine() {
            engine.set_volume(volume * angle.sin());
        }
        if let Some(engine) = self.engine_at(old) {
            engine.set_volume(volume * angle.cos());
        }
        glib::ControlFlow::Continue
    }

    /// Ends a crossfade now (it finished, or the user did something): the
    /// old song stops, the new one plays at full volume.
    fn finish_crossfade(&self) {
        let Some(fade) = self.imp().fade.take() else {
            return;
        };
        if let Some(timer) = fade.timer {
            timer.remove();
        }
        let volume = self.volume();
        if let Some(engine) = self.engine_at(fade.old) {
            engine.stop();
            engine.set_volume(volume);
        }
        if let Some(engine) = self.engine() {
            engine.set_volume(volume);
        }
    }

    // Streaming (§9.4) --------------------------------------------------

    fn spotify(&self) -> crate::spotify::Spotify {
        crate::application::JewelcaseApplication::get().spotify()
    }

    fn stream_uri(&self, track: &TrackObject) -> Option<String> {
        self.library().db()?.stream_uri(track.id()).ok().flatten()
    }

    fn load_stream(&self, track: &TrackObject, play: bool, start_ms: u64) {
        let imp = self.imp();
        // Not playing yet (a restored queue): it waits for "play", by when
        // streaming has connected; play_pause() then loads it.
        if !play {
            if imp.streaming.replace(false) {
                self.spotify().stream_stop();
            }
            if let Some(engine) = self.engine() {
                engine.stop();
            }
            self.set_position(start_ms);
            self.set_state(State::Stopped);
            self.emit_by_name::<()>("seeked", &[]);
            return;
        }
        let spotify = self.spotify();
        let uri = self.stream_uri(track);
        let (Some(uri), true) = (uri, spotify.can_stream()) else {
            let text = if spotify.stream_status() == "connecting" {
                only_on_spotify_hint()
            } else {
                // Translators: {} is a song title.
                gettext("“{}” is only on Spotify; turn on streaming in Preferences to play it")
                    .replace("{}", &track.title())
            };
            self.emit_by_name::<()>("message", &[&text]);
            // Whatever played before stops: a file, or a streamed song.
            if let Some(engine) = self.engine() {
                engine.stop();
            }
            if imp.streaming.replace(false) {
                spotify.stream_stop();
            }
            self.set_state(State::Stopped);
            return;
        };
        if let Some(engine) = self.engine() {
            engine.stop();
        }
        imp.streaming.set(true);
        spotify.stream_volume(self.volume());
        spotify.stream_load(&uri, start_ms);
        self.set_position(start_ms);
        self.set_state(State::Playing);
        self.emit_by_name::<()>("seeked", &[]);
        self.update_next();
    }

    /// What the stream reports about the current song.
    pub fn stream_note(&self, note: crate::spotify::StreamNote) {
        use crate::spotify::StreamNote;
        let imp = self.imp();
        if !imp.streaming.get() {
            return;
        }
        match note {
            StreamNote::Playing => {
                imp.failures.borrow_mut().played();
                if imp.state.get() != State::Playing {
                    self.set_state(State::Playing);
                }
            }
            StreamNote::Paused => {
                if imp.state.get() == State::Playing {
                    self.set_state(State::Paused);
                }
            }
            StreamNote::Ended => {
                imp.failures.borrow_mut().played();
                self.handle_event(PlayerEvent::EndOfStream);
            }
            StreamNote::Unavailable => {
                self.handle_event(PlayerEvent::Error("Spotify can't play this song".into()))
            }
        }
    }

    /// Covers of streamed songs were downloaded: the player and the queue
    /// show them.
    pub fn covers_arrived(&self) {
        self.emit_by_name::<()>("covers-arrived", &[]);
        // The current song's, and more than the downloads take at once.
        self.want_covers();
    }

    /// Downloads the covers of the streamed songs the queue shows that
    /// aren't there (any more), wherever the songs came from.
    pub fn want_covers(&self) {
        if self.is_remote() {
            return;
        }
        let model = self.queue_model();
        let songs: Vec<TrackObject> = (0..model.n_items())
            .filter_map(|i| model.item(i).and_downcast::<QueueEntry>())
            .map(|e| e.entry().track.clone())
            .collect();
        let there = |key: &str| covers::has(key, CoverSize::Grid);
        let missing = without_cover(songs.iter().map(|t| (t.id(), t.cover_key())), there);
        let current = songs.first();
        let key = current.and_then(|t| t.cover_key()).map(str::to_owned);
        let awaited = key.clone().filter(|key| !there(key));
        let before = self.imp().cover_awaited.replace(awaited.clone());
        // Only for its own cover: the lyrics and more follow the song.
        if awaited.is_none() && before.is_some() && before == key {
            self.notify_current_track();
        }
        if !missing.is_empty() {
            self.spotify().want_stream_covers(&missing);
        }
        // Played on the phone or another device first: its picture isn't
        // known. One question for a song that plays, and it's kept.
        if let Some(song) = current.filter(|t| t.is_stand_in() && t.cover_key().is_none()) {
            self.find_picture(song.id());
        }
    }

    /// Asks Spotify for the picture of the current song.
    fn find_picture(&self, id: i64) {
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = player)]
            self,
            async move {
                player.spotify().load_stream_covers(vec![id]).await;
                let found = player.library().tracks(&[id]).remove(&id);
                let Some(track) = found
                    .map(TrackObject::new)
                    .filter(|t| t.cover_key().is_some())
                else {
                    return;
                };
                player.cache_tracks(vec![track.clone()]);
                if player.is_remote() || player.current_track().is_none_or(|t| t.id() != id) {
                    return;
                }
                player.imp().current_track.replace(Some(track));
                player.notify_current_track();
                player.queue_changed();
            }
        ));
    }

    /// Streaming was turned off: a streamed song stops.
    pub fn stream_gone(&self) {
        if self.imp().streaming.replace(false) {
            self.set_state(State::Stopped);
            // In remote mode a device's song is shown; the one that
            // streamed here waits at `local_position`.
            if !self.is_remote() {
                self.give_up_position();
            }
        }
    }

    /// Where playback is, from GStreamer or the stream.
    fn engine_position(&self) -> Option<u64> {
        if self.imp().streaming.get() {
            Some(self.spotify().stream_position())
        } else {
            self.engine().and_then(playback::Player::position_ms)
        }
    }

    // Smart shuffle (§7) ------------------------------------------------

    /// Forgets the similarity data (new analysis results, a rescan).
    pub fn reload_similarity(&self) {
        self.imp().similarity.replace(None);
        self.imp().related.replace(None);
        self.imp().edges.borrow_mut().clear();
    }

    /// The library was read again: songs are looked up anew (changed tags,
    /// covers, albums), the current one too. Those that are gone leave the
    /// queue; the current one stays, as it may be playing.
    pub fn library_reloaded(&self) {
        let imp = self.imp();
        let (ids, current) = {
            let queue = imp.queue.borrow();
            let ids: Vec<i64> = queue.items().iter().map(|i| i.track_id).collect();
            (ids, queue.current().copied())
        };
        let current = current.and_then(|item| self.track(item.track_id));
        let found = self.library().db().and_then(|db| db.tracks(&ids).ok());
        imp.tracks.borrow_mut().clear();
        self.cache_tracks(current.into_iter().collect());
        let mut removed = false;
        if let Some(found) = found {
            removed = imp.queue.borrow_mut().retain(|id| found.contains_key(&id));
            self.cache_tracks(found.into_values().map(TrackObject::new).collect());
        }
        if self.is_remote() {
            if removed {
                self.queue_changed();
            }
            return;
        }
        let current = imp.queue.borrow().current().copied();
        if let Some(track) = current.and_then(|item| self.track(item.track_id)) {
            imp.current_track.replace(Some(track));
            self.notify_current_track();
        }
        self.queue_changed();
    }

    /// New related artists came in: used from the next suggestion on.
    pub fn similarity_changed(&self) {
        self.imp().related.replace(None);
    }

    fn related_artists(&self) -> std::rc::Rc<similar::RelatedArtists> {
        if let Some(related) = self.imp().related.borrow().as_ref() {
            return related.clone();
        }
        // Asked for in the background, when there are artists to ask about.
        self.library().lookup_related_artists();
        let related = std::rc::Rc::new(
            self.library()
                .db()
                .and_then(|db| db.related_artists().ok())
                .unwrap_or_default(),
        );
        self.imp().related.replace(Some(related.clone()));
        related
    }

    fn similarity(&self) -> std::rc::Rc<Vec<SongFeatures>> {
        if let Some(data) = self.imp().similarity.borrow().as_ref() {
            return data.clone();
        }
        let data = std::rc::Rc::new(
            self.library()
                .db()
                .and_then(|db| db.similarity_features().ok())
                .unwrap_or_default(),
        );
        self.imp().similarity.replace(Some(data.clone()));
        data
    }

    /// Songs not to suggest: queued ones and those played lately.
    fn mix_exclusions(&self) -> HashSet<i64> {
        let mut exclude: HashSet<i64> = {
            let queue = self.imp().queue.borrow();
            queue.items().iter().map(|i| i.track_id).collect()
        };
        let hours = i64::from(self.settings().int("mix-skip-recent-hours"));
        if hours > 0
            && let Some(played) = self
                .library()
                .db()
                .and_then(|db| db.played_since(crate::metadata::now() - hours * 3600).ok())
        {
            exclude.extend(played);
        }
        exclude
    }

    /// A song like `seed_id`, not in `exclude`.
    fn suggest_with(&self, seed_id: i64, exclude: &HashSet<i64>) -> Option<i64> {
        let settings = self.settings();
        let pool = self.similarity();
        let seed = pool.iter().find(|f| f.track_id == seed_id)?;
        let criteria = Criteria {
            genre: settings.boolean("mix-genre"),
            bpm: settings.boolean("mix-bpm"),
            artist: settings.boolean("mix-artist"),
            sound: settings.boolean("mix-sound"),
            bpm_tolerance: f64::from(settings.int("mix-bpm-tolerance")) / 100.0,
        };
        let related = if criteria.artist {
            self.related_artists()
        } else {
            std::rc::Rc::default()
        };
        similar::suggest(seed, &pool, exclude, &criteria, &related, &mut rand::rng())
    }

    /// A song like `seed_id` that isn't queued or recently played.
    fn suggest_after(&self, seed_id: i64) -> Option<i64> {
        self.suggest_with(seed_id, &self.mix_exclusions())
    }

    /// Mixes suggestions into the upcoming queue, one after every few
    /// album songs (or takes them out when mixing is off). The caller
    /// updates the queue (queue_changed).
    fn mix_upcoming(&self) {
        let imp = self.imp();
        imp.queue.borrow_mut().remove_upcoming_suggestions();
        let settings = self.settings();
        if !settings.boolean("mix-similar") {
            return;
        }
        let every = settings.int("mix-every").max(1) as usize;
        let mut exclude = self.mix_exclusions();
        let added = imp.queue.borrow_mut().mix_throughout(every, |seed| {
            let id = self.suggest_with(seed, &exclude)?;
            exclude.insert(id);
            Some(id)
        });
        tracing::debug!("Mixed {added} suggestions into the queue");
    }

    /// Mix settings changed: redo the suggestions in the queue.
    fn remix(&self) {
        self.mix_upcoming();
        self.queue_changed();
    }

    /// "Keep playing similar music when the queue ends": nothing after the
    /// current song? Add a suggestion, so gapless playback has a next one.
    /// True if one was added (and the queue updated).
    fn keep_playing(&self) -> bool {
        let imp = self.imp();
        if !self.settings().boolean("keep-playing-similar") {
            return false;
        }
        let current = {
            let queue = imp.queue.borrow();
            if queue.peek_next(true).is_some() {
                return false;
            }
            queue.current().map(|i| i.track_id)
        };
        let Some(current) = current else { return false };
        let Some(id) = self.suggest_after(current) else {
            return false;
        };
        tracing::debug!("Keep playing: track {id} after {current}");
        imp.queue.borrow_mut().append_suggestion(id);
        self.queue_changed();
        true
    }

    /// Hands the following track to GStreamer for gapless playback.
    fn update_next(&self) {
        let Some(engine) = self.engine() else { return };
        // A suggestion was added: queue_changed() already handed it over.
        if self.keep_playing() {
            return;
        }
        let next = {
            let queue = self.imp().queue.borrow();
            queue.peek_next(true).map(|i| queue.items()[i])
        };
        let next = next.and_then(|item| self.track(item.track_id).map(|t| (t, item.uid)));
        // While a song streams, the stream learns what follows: a Spotify
        // song (taken early) or none (a local one).
        if self.imp().streaming.get() {
            let next_uri = next
                .as_ref()
                .filter(|(track, _)| track.is_stand_in())
                .and_then(|(track, _)| self.stream_uri(track));
            self.spotify().stream_next(next_uri.as_deref());
        }
        // A streamed song next: local playback ends with EOS and the song
        // is loaded then.
        if let Some((track, _)) = &next
            && track.is_stand_in()
        {
            engine.set_next(None);
            return;
        }
        // A crossfade takes over this change instead of gapless playback.
        if let Some((track, _)) = &next
            && self.crossfades_into(track)
        {
            engine.set_next(None);
            return;
        }
        let next = next.and_then(|(track, uid)| {
            let gain = self.fallback_gain(track.id());
            Some((
                playback::file_uri(&track.track().record.path)?,
                uid,
                Some(gain),
            ))
        });
        engine.set_next(next);
    }

    fn handle_event(&self, event: PlayerEvent) {
        let imp = self.imp();
        match event {
            PlayerEvent::NextQueued(uid) => imp.pending_next.set(Some(uid)),
            PlayerEvent::StreamStarted => {
                if let Some(uid) = imp.pending_next.take() {
                    imp.failures.borrow_mut().played();
                    let found = imp.queue.borrow_mut().start_handed_over(uid);
                    if !found {
                        // The song GStreamer took was removed meanwhile:
                        // the queue's next one plays instead.
                        let next = imp.queue.borrow_mut().advance(true).is_some();
                        if next {
                            self.load_current(true, 0);
                        } else {
                            self.stop();
                        }
                        self.queue_changed();
                        return;
                    }
                    let current = imp.queue.borrow().current().copied();
                    // The gapless song's own measured gain (within an
                    // album in order it's the album's: no change).
                    if let (Some(engine), Some(item)) = (self.engine(), current) {
                        self.apply_measured_gain(engine, item.track_id);
                    }
                    self.set_current_track_from(current.and_then(|i| self.track(i.track_id)), true);
                    self.set_position(0);
                    self.emit_by_name::<()>("seeked", &[]);
                    self.update_next();
                    self.queue_changed();
                }
            }
            PlayerEvent::EndOfStream => {
                // No gapless hand-over happened (see playback.rs): play the
                // next track now, if there is one.
                let next = imp.queue.borrow_mut().advance(true).is_some();
                if next {
                    self.load_current(true, 0);
                    self.queue_changed();
                    return;
                }
                // The queue ran out: rewind to its start, ready to play again.
                if let Some(engine) = self.engine() {
                    engine.stop();
                }
                self.set_state(State::Stopped);
                imp.queue.borrow_mut().jump(0);
                let current = imp.queue.borrow().current().copied();
                self.set_current_track_from(current.and_then(|i| self.track(i.track_id)), true);
                self.set_position(0);
                self.queue_changed();
            }
            PlayerEvent::Error(message) => {
                tracing::warn!("Playback error: {message}");
                let was_playing = imp.state.get() == State::Playing;
                // A gapless next song that fails: that one is meant, not
                // the one that just played.
                if let Some(uid) = imp.pending_next.take() {
                    imp.queue.borrow_mut().start_handed_over(uid);
                }
                let failed = imp.queue.borrow().current().copied();
                let first = failed.and_then(|item| imp.failures.borrow_mut().failed(item.uid));
                if let Some(first) = first {
                    self.stop_after_failures(first);
                    return;
                }
                let title = failed
                    .and_then(|item| self.track(item.track_id))
                    .or_else(|| self.current_track())
                    .map(|t| t.title())
                    .unwrap_or_default();
                // Translators: {} is a song title.
                let text = gettext("“{}” can't be played").replace("{}", &title);
                self.emit_by_name::<()>("message", &[&text]);
                let advanced = imp.queue.borrow_mut().advance(false).is_some();
                if advanced && imp.queue.borrow().current_index() != Some(0) {
                    // Plays on only if it was playing.
                    self.load_current(was_playing, 0);
                    self.queue_changed();
                } else {
                    self.stop();
                    self.show_queues_song();
                }
            }
            PlayerEvent::AsyncDone => {
                // Its first samples are decoded: this one plays.
                imp.failures.borrow_mut().played();
                self.learn_duration();
            }
            PlayerEvent::DurationChanged => self.learn_duration(),
        }
    }

    /// Several songs in a row failed: stops at the first one's entry
    /// (`uid`), so Play tries again from there.
    fn stop_after_failures(&self, uid: u64) {
        let imp = self.imp();
        let text = if imp.streaming.get() {
            gettext("Spotify streaming can't play songs right now; Jewelcase stopped")
        } else {
            gettext("Several songs in a row can't be played; Jewelcase stopped")
        };
        self.stop();
        {
            let mut queue = imp.queue.borrow_mut();
            let index = queue.items().iter().position(|i| i.uid == uid);
            if let Some(index) = index {
                queue.jump(index);
            }
        }
        self.show_queues_song();
        self.emit_by_name::<()>("message", &[&text]);
    }

    /// After a stop: shows the song the queue stands on, which Play starts.
    fn show_queues_song(&self) {
        let current = self.imp().queue.borrow().current().copied();
        self.set_current_track_from(current.and_then(|i| self.track(i.track_id)), true);
        self.queue_changed();
    }

    /// A local song the library has no length for (its file doesn't
    /// say): the length GStreamer finds while it plays, so the progress
    /// bar and seeking work.
    fn learn_duration(&self) {
        let imp = self.imp();
        let known = imp.duration.get() != 0 && !imp.duration_learned.get();
        if known || self.plays_from_spotify() {
            return;
        }
        let Some(ms) = self.engine().and_then(playback::Player::duration_ms) else {
            return;
        };
        if ms > 0 && imp.duration.replace(ms) != ms {
            imp.duration_learned.set(true);
            self.notify_duration();
        }
    }

    /// Album gain while an album plays in order, track gain in shuffle
    /// (or as chosen).
    fn album_gain(&self) -> bool {
        match self.settings().string("replaygain").as_str() {
            "album" => true,
            "track" => false,
            // "auto": an album played in order; playlists, artists and
            // shuffle even out each song.
            _ => {
                let queue = self.imp().queue.borrow();
                queue.context_album().is_some() && !queue.is_shuffled()
            }
        }
    }

    /// ReplayGain's filter is attached when a song loads (and songs that
    /// follow gaplessly keep it), so turning it on or off reloads the
    /// current song where it is; other mode changes apply at once.
    fn replaygain_switched(&self) {
        let enabled = self.settings().string("replaygain") != "off";
        let imp = self.imp();
        let was = imp.replaygain_on.replace(enabled);
        self.apply_replaygain();
        let state = imp.state.get();
        if was == enabled || state == State::Stopped || self.is_remote() || imp.streaming.get() {
            return;
        }
        let Some(position) = self.engine().and_then(|engine| engine.position_ms()) else {
            return;
        };
        self.load_current(state == State::Playing, position);
    }

    fn apply_replaygain(&self) {
        let mode = self.settings().string("replaygain");
        let album = self.album_gain();
        for engine in self.all_engines() {
            engine.set_replaygain(mode != "off");
            engine.set_album_gain(album);
        }
        if let (Some(engine), Some(track)) = (self.engine(), self.current_track()) {
            self.apply_measured_gain(engine, track.id());
        }
    }

    /// A song without ReplayGain tags gets the gain its measured loudness
    /// calls for (the analysis, §7), so it's as loud as tagged songs and
    /// Spotify; unmeasured ones play as they are.
    fn apply_measured_gain(&self, engine: &playback::Player, track_id: i64) {
        engine.set_fallback_gain(self.fallback_gain(track_id));
    }

    /// The gain for a song without ReplayGain tags: its measured one, or
    /// minus the pre-amp to play it as it is.
    fn fallback_gain(&self, track_id: i64) -> f64 {
        let measured = (track_id > 0)
            .then(|| self.library().db())
            .flatten()
            .and_then(|db| db.measured_gain(track_id, self.album_gain()).ok().flatten());
        if let Some(gain) = measured {
            tracing::debug!("Measured gain for track {track_id}: {gain:.1} dB");
        }
        measured.unwrap_or(-playback::PREAMP_DB)
    }

    /// `from_start`: the song starts over from its beginning, so the same
    /// song again (Repeat One, played twice) counts as a new play.
    fn set_current_track_from(&self, track: Option<TrackObject>, from_start: bool) {
        let imp = self.imp();
        let changed = imp.current_track.borrow().as_ref().map(TrackObject::id)
            != track.as_ref().map(TrackObject::id);
        let duration = track.as_ref().map_or(0, TrackObject::duration_ms);
        let previous = imp.current_track.replace(track);
        // Leaving a song that really played (or starting it over): it
        // goes into the history and the statistics.
        if (changed || from_start)
            && let Some(previous) = previous
        {
            self.record_history(&previous, imp.position.get());
        }
        imp.duration_learned.set(false);
        if imp.duration.replace(duration) != duration {
            self.notify_duration();
        }
        if changed {
            self.notify_current_track();
        }
    }

    fn set_state(&self, state: State) {
        let imp = self.imp();
        imp.state.set(state);
        let playing = state == State::Playing;
        if imp.playing.replace(playing) != playing {
            self.notify_playing();
        }
        if playing && imp.tick.borrow().is_none() {
            let source = glib::timeout_add_local(
                TICK,
                glib::clone!(
                    #[weak(rename_to = player)]
                    self,
                    #[upgrade_or]
                    glib::ControlFlow::Break,
                    move || {
                        if let Some(ms) = player.engine_position() {
                            player.learn_duration();
                            player.set_position(ms);
                            player.maybe_crossfade(ms);
                        }
                        glib::ControlFlow::Continue
                    }
                ),
            );
            imp.tick.replace(Some(source));
        } else if !playing && let Some(source) = imp.tick.take() {
            source.remove();
        }
        self.update_actions();
        self.schedule_save();
    }

    fn set_position(&self, ms: u64) {
        if self.imp().position.replace(ms) != ms {
            self.notify_position();
        }
    }

    /// Songs after the current one beyond what the queue view shows.
    pub fn queue_more(&self) -> usize {
        self.imp().queue_more.get()
    }

    fn queue_changed(&self) {
        let imp = self.imp();
        let (shuffle, repeat, upcoming, more) = {
            let queue = imp.queue.borrow();
            let rest = queue.from_current();
            // The current song and the next ones: rows for thousands of
            // songs (an artist's Play All) would be built on every change.
            let items: Vec<_> = rest
                .iter()
                .take(QUEUE_SHOWN + 1)
                .map(|i| (i.track_id, i.origin))
                .collect();
            let more = rest.len() - items.len();
            (queue.is_shuffled(), queue.repeat().as_str(), items, more)
        };
        imp.queue_more.set(more);
        let wanted: Vec<(TrackObject, Origin)> = upcoming
            .iter()
            .filter_map(|&(id, origin)| Some((self.track(id)?, origin)))
            .collect();
        // Only the rows that change: the queue view builds a row for each
        // entry, and rebuilding all of them took 65 ms at every song change
        // (115 songs), also with the queue out of sight. Rows are told apart
        // by their song object: a library reload makes new ones (new tags),
        // so their rows are made anew.
        let model = self.queue_model();
        let shown: Vec<(TrackObject, Origin)> = (0..model.n_items())
            .filter_map(|i| model.item(i).and_downcast::<QueueEntry>())
            .map(|e| (e.entry().track.clone(), e.entry().origin))
            .collect();
        let splices = queue_splices(&shown, &wanted);
        // The new rows' covers, read ahead in parallel.
        covers::preload(
            splices
                .iter()
                .flat_map(|(_, _, added)| wanted[added.clone()].iter())
                .filter_map(|(track, _)| track.cover_key()),
        );
        for (at, removed, added) in splices {
            let objects: Vec<QueueEntry> = added
                .map(|offset| {
                    let (track, origin) = &wanted[offset];
                    QueueEntry::new(offset, track.clone(), *origin)
                })
                .collect();
            model.splice(at as u32, removed as u32, &objects);
        }
        self.want_covers();

        // In remote mode, shuffle and repeat show the device's.
        if !self.is_remote() {
            // set_state(), not change_action_state() (inside): the latter
            // would call back into set_shuffle().
            self.show_shuffle_repeat(shuffle, RepeatMode::from_str_lossy(repeat));
        }
        self.update_next();
        self.update_actions();
        self.emit_by_name::<()>("queue-changed", &[]);
        self.schedule_save();
    }

    // Persistence (§6.2) -----------------------------------------------------

    /// Restores the saved queue, paused at the saved position.
    pub fn restore(&self) {
        if !self.settings().boolean("restore-queue") {
            return;
        }
        let library = self.library().clone();
        let snapshot = match library.db().map(|db| db.load_queue()) {
            Some(Ok(Some(snapshot))) => snapshot,
            Some(Ok(None)) | None => return,
            Some(Err(err)) => {
                tracing::warn!("Cannot load the saved queue: {err}");
                return;
            }
        };
        let ids: Vec<i64> = snapshot.items.iter().map(|i| i.track_id).collect();
        let tracks = library.tracks(&ids);
        // Streamed songs have no file; they wait for streaming.
        let (queue, skipped) = Queue::restore(&snapshot, |id| {
            tracks
                .get(&id)
                .is_some_and(|t| t.record.id < 0 || t.record.path.is_file())
        });
        self.cache_tracks(tracks.into_values().map(TrackObject::new).collect());
        self.imp().queue.replace(queue);
        if skipped > 0 {
            // Translators: {} is a number of songs.
            let text = gettext("{} songs in the queue are no longer in the library")
                .replace("{}", &skipped.to_string());
            self.emit_by_name::<()>("message", &[&text]);
        }
        // The saved position belongs to the saved song: if that one is
        // gone and another took its place, from the start.
        let saved = snapshot
            .current
            .and_then(|c| snapshot.items.get(c))
            .map(|i| i.track_id);
        let current = self.imp().queue.borrow().current().map(|i| i.track_id);
        let position = if current.is_some() && current == saved {
            snapshot.position_ms
        } else {
            0
        };
        if current.is_some() {
            self.load_current(false, position);
        }
        self.queue_changed();
    }

    fn schedule_save(&self) {
        let imp = self.imp();
        if imp.save.borrow().is_some() {
            return;
        }
        let source = glib::timeout_add_local_once(
            SAVE_DELAY,
            glib::clone!(
                #[weak(rename_to = player)]
                self,
                move || {
                    player.imp().save.replace(None);
                    player.save();
                }
            ),
        );
        imp.save.replace(Some(source));
    }

    /// Writes the queue to the database now.
    pub fn save(&self) {
        if let Some(source) = self.imp().save.take() {
            source.remove();
        }
        // In remote mode the position shown is the device's; the queue's
        // is where local playback paused.
        let position = if self.is_remote() {
            self.imp().local_position.get()
        } else if self.imp().state.get() != State::Stopped {
            self.engine_position().unwrap_or_else(|| self.position())
        } else {
            self.position()
        };
        let snapshot = self.imp().queue.borrow().snapshot(position);
        if let Some(mut db) = self.library().db()
            && let Err(err) = db.save_queue(&snapshot)
        {
            tracing::warn!("Cannot save the queue: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Failures, joins_queue, queue_splices, start_in_library, without_cover};

    /// Without streaming, an artist's popular songs stopped the music at
    /// the first one that's only on Spotify; a playlist leaves them out.
    #[test]
    fn a_list_goes_on_without_songs_that_cant_play() {
        let ids = [-1, 5, -2, 6];
        assert_eq!(start_in_library(&ids, Some(3)), Some(Some(1)));
        assert_eq!(start_in_library(&ids, Some(1)), Some(Some(0)));
        assert_eq!(start_in_library(&ids, Some(2)), None, "not another song");
        assert_eq!(start_in_library(&ids, None), Some(None));
        assert_eq!(start_in_library(&[-1, -2], None), None);
    }

    /// Right after the start they were left out of the queue, with the
    /// advice to turn streaming on.
    #[test]
    fn spotifys_songs_are_queued_while_streaming_connects() {
        assert!(joins_queue(false, "connecting"));
        assert!(joins_queue(true, "off"), "on a device");
        for status in ["off", "error", "pairing", "needs-key"] {
            assert!(!joins_queue(false, status), "{status}");
        }
    }

    /// A song found on Spotify for an artist's popular songs: only
    /// playlists fetched the covers of what they played, so it had none.
    #[test]
    fn covers_are_wanted_for_streamed_songs_from_anywhere() {
        let songs = [
            (-3, Some("s-new")),
            (7, Some("e-library")),
            (-1, Some("s-there")),
            (-2, None),
            (-4, Some("s-next")),
        ];
        let wanted = without_cover(songs.into_iter(), |key| key == "s-there");
        assert_eq!(wanted, [-3, -4], "the current song first");
    }

    /// The music folder's drive is gone: playback stops after three songs,
    /// at the first of them, instead of going through the whole queue.
    #[test]
    fn songs_failing_in_a_row_stop_at_the_first() {
        let mut failures = Failures::default();
        assert_eq!(failures.failed(4), None);
        assert_eq!(failures.failed(5), None);
        assert_eq!(failures.failed(6), Some(4));
        // Played again: counted anew.
        assert_eq!(failures.failed(4), None);
        // A song in between that plays: they're single broken files.
        failures.played();
        assert_eq!(failures.failed(6), None);
        assert_eq!(failures.failed(7), None);
        assert_eq!(failures.failed(8), Some(6));
    }

    fn apply(shown: &[char], wanted: &[char]) -> (Vec<char>, usize) {
        let mut list = shown.to_vec();
        let mut changed = 0;
        for (at, removed, added) in queue_splices(shown, wanted) {
            changed += removed + added.len();
            list.splice(at..at + removed, wanted[added].iter().copied());
        }
        (list, changed)
    }

    /// The queue view changes only the rows that differ, and always ends
    /// with the wanted entries.
    #[test]
    fn the_queue_view_changes_only_what_changed() {
        let s = |text: &str| text.chars().collect::<Vec<_>>();
        let cases = [
            // Next song: the old and new first rows go, one comes in at the
            // top (now playing) and one at the end.
            ("ABCDE", "BCDEF", 4),
            // Two songs on (a skip), the end of a short queue.
            ("ABCDE", "CDE", 4),
            // Added to Next Up.
            ("ABCDE", "ABXCDE", 1),
            // Removed, moved.
            ("ABCDE", "ABDE", 1),
            ("ABCDE", "ADBCE", 6),
            // Shuffled: all anew.
            ("ABCDE", "EDCBA", 10),
            // Played from elsewhere, cleared, started.
            ("ABCDE", "XYZ", 8),
            ("ABCDE", "", 5),
            ("", "ABC", 3),
            ("ABCDE", "ABCDE", 0),
            // The library read again: each song's a new object.
            ("ABC", "abc", 6),
            // The same song twice.
            ("AAB", "AB", 1),
        ];
        for (shown, wanted, changes) in cases {
            let (list, changed) = apply(&s(shown), &s(wanted));
            assert_eq!(list, s(wanted), "{shown} → {wanted}");
            assert_eq!(changed, changes, "{shown} → {wanted}");
        }
    }
}
