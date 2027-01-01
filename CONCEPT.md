# Jewelcase: design

How Jewelcase works and why it's built this way, for people who change the code. What users see is in [README.md](README.md), what changed when in [CHANGELOG.md](CHANGELOG.md).

Comments in the code cite the sections here by number: keep the numbers.

## 1. Aims

A local-first player for people who listen to albums, follow artists and make playlists.

- **Covers first.** They are the way around the library and the look of the player. Lyrics, the queue and details open when wanted.
- **Local tags are the truth.** Online data only adds what tags can't hold: portraits, links, biographies.
- **Nothing reinvented.** Every part uses an established library or protocol.

Not planned: editing tags in the player, scrobbling, podcasts, a list of all songs as a main view, a port of the companion tools to GTK, other systems than Linux.

## 2. Building blocks

| Part | Choice | Why |
|---|---|---|
| Language, interface | Rust, gtk4-rs, libadwaita, Blueprint | GNOME's look; checked memory use |
| Build | Meson driving Cargo | handles schemas, resources and translations |
| Playback | GStreamer, `playbin3` | gapless, ReplayGain and Fedora's codecs |
| Tags | lofty | reads the lyrics and MusicBrainz fields of every format scanned |
| Database | SQLite (rusqlite), FTS5 for search | one file, no server |
| Pictures | glycin | decodes untrusted covers in a sandbox |
| File watching | notify (inotify) | watches folders recursively |
| HTTP | ureq on worker threads | no second async runtime beside GLib's |
| Song analysis | bliss-audio, GStreamer's `bpmdetect` | Spotify's audio features are closed to new apps |
| Keyring, media keys | oo7, mpris-server | |

`core` and the other crates know nothing of GTK; `app` wraps their types in GObjects for the lists. The crates are listed in [CLAUDE.md](CLAUDE.md).

Blocking work (scanning, requests, decoding) runs on worker threads with their own database connection. Results come back over channels or futures.

## 3. Library

### 3.1 Scanning

- The music folders are scanned on worker threads, at start and every half hour. A file watcher reports changes in between.
- A moved or renamed file keeps its ID, and with it its history, playlists and matches (`find_moves`). A file that comes back under a new ID gets its plays and playlist entries linked again by title and artist.
- Songs of a folder that can't be read (a drive that isn't mounted) stay in the library.
- **Symlinks are skipped**, and a folder inside another library folder is refused. Otherwise a linked cloud copy would show every album twice.
- **Jewelcase never changes a music file.** The one writer in the music folder is the pull from a NAS (§6.5).

### 3.2 Database

The schema is in `core/src/db/*.sql`. These points matter in the code:

- A song from Spotify that can be streamed has a row in `stream_track` and is used everywhere under its **negative** ID. The queue, playlists and the history need no second kind of entry. Songs only looked at are forgotten at the next start, before the queue is restored; an ID in use must be stored by then.
- The grids read `album` and `artist`, which are rebuilt after a scan that changed something. Nothing else may be stored there unless the rebuild keeps it.

### 3.3 Album artists

An artist gets an entry only as an album artist. Guests and track artists never do.

1. The name comes from the album artist tag, else from the artist of more than half of the album's songs, else it's "Various Artists".
2. **Joint credits are never split by guessing**, or "Simon & Garfunkel" would break.
   1. With `ALBUMARTISTS` in the tags, each value is an artist.
   2. Without it, the credit is one artist, as tagged.
   3. If a part of the credit is exactly another album artist, the album also shows on that artist's page under *Collaborations*. A plain "x" doesn't separate names, because of "TOMORROW X TOGETHER".
3. Names that differ only in case, or that lyrembed lists as aliases ("TXT"), are one artist. The most frequent spelling is shown. Different MusicBrainz IDs keep artists of the same name apart.
4. "Various Artists" and compilations get no artist entry.

### 3.4 Albums, editions and types

- An album is its MusicBrainz release, else title, album artist and folder.
- **An edition isn't part of the title.** It comes from `RELEASECOMMENT` or a known ending of the title ("(Deluxe)", "(Remastered)", "(… ver.)") and shows only as a subtitle in the album panel.
- Editions with the same songs (title, and length within 2 s) are merged into one album. With different songs they stay separate.
- The type is `RELEASETYPE`, else iTunes' ending " - Single" or " - EP", else by count and length: up to 3 songs under 30 minutes are a single, up to 6 an EP. A soundtrack genre makes any of them a soundtrack as well.

### 3.5 What tags contain in practice

A survey of the reference library shaped these rules: every file has an album artist, none has `ALBUMARTISTS` or a BPM. ISRCs are in iTunes' `xid ` atom. Genres are too coarse to say what is similar. Most lyrics are embedded and synced.

Some rips have R128 gain tags that are 10 dB too high, so ReplayGain tags win over R128.

## 4. Interface

The library and the player are two layers of an `AdwBottomSheet`: the mini player at the bottom slides up into the full player.

### 4.1 Library window

**Grids.** Albums, artists and playlists are list views of rows of tiles (`SectionedGrid`), since GTK's grid view has no sections and a grid in a box builds every tile at once. Covers keep the size set in Preferences; only the number of columns changes. Each view can be a list instead.

**Side panels.** Albums and playlists open in a panel beside their grid, not on a page of their own. Only artists get a page, which is itself such a panel.

- All panels move alike, in one widget (`SlideView`), and are closed by the grip on their edge, a click beside them, or Esc.
- The content takes its final width once, when the movement starts. The tiles glide to their new places.
- **What was opened last stays in sight longest.** As the window narrows, the grid gives up its room first, then the panels get narrower, then a panel goes over what's under it. No panel closes for want of room.
- Widths are worked out in the panel view's own layout (`set_width_rule`), not by breakpoints, which lag a frame behind.

**Nothing is cut off**, down to a window 360 px wide. libadwaita clips a window whose content asks for more width than it has, so every widget adapts in its own layout.

**Backdrop.** The cover, blurred and tinted, lies behind the top of a panel with a disc's sheen over it. The sheen moves with the cover when the panel scrolls.

**Songs.** A song unfolds in place to show its details. Ctrl+click and Shift+click choose several; a bar under the header acts on them.

**Playlists** can be sorted by their own order, title, artist, album, date added or length. A sort changes the view and what *Play* plays, never the stored order. Songs can be dragged only in the playlist's own order. Playlists are read from and written to M3U8 and XSPF files.

**Search** shows the library's results first, then Spotify's. Spotify is asked 450 ms after typing stops, each query once a session.

### 4.2 Artist page

- Albums, EPs and singles, soundtracks and collaborations have a section each.
- **Appears On** lists the artist's songs on other artists' albums, always shown, after their own releases. A member of a group finds their solo songs there.
- **Popular** shows the songs you played most. Deezer's top songs can stand beside them; one that isn't in the library is looked for on Spotify only when clicked, so a page costs no requests. Five songs show, up to 20 with *Show More*. A click keeps the queue; with `popular-click` = `all` the songs shown become the queue, and Deezer's after the clicked one are found one by one while it plays. Once Spotify can't be asked, only those found before follow. While Spotify's songs can't play, lists leave them out, as playlists do (`Player::keep_playable`).
- **On Spotify** lists the releases you don't have (§9.8).
- Links and the biography come from §8. A Spotify artist's come from the Wikidata item that has their Spotify ID, which is exact.

### 4.3 Player

- The cover's main colour becomes the accent, only inside the player, adjusted until its contrast meets WCAG AA (`theme.rs`).
- The lyrics and the queue open beside the cover, or in its place when the window is narrow.
- The player fetches the covers of the streamed songs in the queue itself (`Player::want_covers`), wherever they were started.
- A cover comes from the file, else from `cover.*`, `folder.*` or `front.*` in its folder. Thumbnails are kept in three sizes; a picture is never stored larger than it is. Pictures the user chose exist nowhere else, so they are kept with the data, not in the cache.
- The visualizer reads a `spectrum` element at the end of the audio filters. Its bars wait until the sound is heard. It stays still for Spotify songs, which Soloist plays itself.

## 5. Lyrics

Sources, best first:

1. `Song.lrc` beside the file, as that is the easiest to correct.
2. Synced lyrics in the tags, also LRC text in a field meant for plain lyrics, which is how lyrembed writes them.
3. Plain lyrics in the tags or `Song.txt`.

Spotify songs can get theirs from LRCLIB, only while the lyrics are on screen. It's off by default: Spotify's developer policy forbids showing another service's lyrics with its content.

**A romanized line** belongs to its original when both have the same time (within 50 ms), or comes from a second file (`Song.ja-Latn.lrc`) or tag. The line in the other script is the original. A line can be without its partner.

**Instrumental** songs say so: by the language tag `zxx`, or a note such as "(Inst.)" in the title.

### 5.1 Automatic romanization

Lyrics without a romanization get one for display, made by lyrembed (§10.1). Jewelcase has no engine of its own, as two would disagree about the same song. The files aren't changed. Without lyrembed, lyrics show as they are.

- The lyrics show at once, and the romanization follows. It's kept by the text, the language hint and lyrembed's version.
- **The hint** only settles Chinese characters that the text itself leaves open. It comes from the file's language tag, or a Cantopop genre.
- **Cantonese** needs the hint, as most Cantopop is written in standard Chinese. For a Spotify song, Wikidata is asked whether its artist sings Cantopop. This happens only for Chinese lyrics, and only if the lyrembed in use can romanize Cantonese.
- **The user's choice** (*Mandarin* or *Cantonese*, in the corner of the lyrics) beats every hint and is kept for the song. It isn't a kept answer, so clearing those leaves it.

## 6. Queue, statistics, sync

### 6.1 Model

The queue is a list of its own. The album or playlist it was started from is its context. Each entry is from the context, added by the user, or mixed in by smart shuffle. The order before shuffling is kept to go back to.

### 6.2 Behaviour

- *Play Next* goes right after the current song, *Add to Queue* after the other songs you added. Both play before the rest of the context.
- Every row has the same ⋮ menu, and there's no right-click menu besides.
- The queue is saved two seconds after a change and comes back paused.
- A song counts as played after half its length or 30 seconds.

### 6.3 Listening statistics

- **The log** (`play_log`) is never trimmed. It copies title, artist, album and genre, so the statistics outlive removed songs.
- Songs count by title and artist, so a song played from a file and from Spotify is one. Every artist of a song counts.
- **Artists are kept as a list** (`artists` in `play_log`, `stream_track`, `playlist_item` and `track`), as Spotify and files with several ARTIST values give them: joined with commas, "Tyler, The Creator" can't be told apart any more. The joined text is only for showing. A file with one ARTIST value has no list. Its text is split when the statistics are shown, except for names of the library's artists and those listed for other songs ("Earth, Wind & Fire").
- **Plays of Spotify songs from before the lists** were split once, with the names known then. A list read from Spotify later takes the place of that. Until then the song itself has no list, and the sync file leaves it out, so a guess is never taken for Spotify's list.
- **Links to songs** are restored after each scan and sync (`relink_plays`), as a song that was scanned in again has a new ID. The phone's plays of Spotify songs are linked by their URI.
- **Pictures** (`Pictures` in `widgets/statistics.rs`) come from what's on disk and fill in as they're downloaded. A song tries its own cover, its album's, then Spotify's picture of the album. Spotify is asked once for a song known without a picture, and, with online lookups on, for an artist it hasn't met.

### 6.4 Sync with Jewelcase Mobile

Both write a file into a folder that both can reach, and read the other's. There's no server and no pairing. The format and the rules for merging are in Jewelcase Mobile's `docs/SYNC.md`.

- Shared are the choices of which file plays a Spotify song, ISRCs, LRCLIB's lyrics, plays and the user's own playlists. Spotify's playlists aren't: both read them from Spotify.
- A song is named by its path below the music folder, else its ISRC, else title, artist and length.
- **A device is synced with only once it's switched on.** Devices pass on what they merged, all but plays, so one is kept apart only by turning it off on each.
- A phone connected over USB (MTP) is such a folder too, when it holds a sync file.
- **Nothing is renamed on a phone.** gvfs keeps the old name pointing at a renamed file, so the usual "write, then rename" deleted both while reporting success. There the file is deleted and made anew.

### 6.5 Pull from a NAS

Copies the NAS's music folder into a local one, for when the NAS is out of reach. The code is the `nas` crate.

- **Source:** the mounted share while it has files, else WebDAV. **Target:** the first music folder that is on this computer, not on a network share.
- **The plan is made before anything is written.** A file is up to date when the record (`nas-pulled.json`) has the NAS's size and date (to the second, as WebDAV gives no more), whatever was changed here since. So lyrics embedded here stay until the NAS's file changes.
- **A file here without a record** counts as pulled if it has the same size and isn't older.
- **Each file goes into a hidden part file**, is resumed after a stop, checked for its size and renamed into place. The next pull removes a part file it no longer needs. A file in its place that isn't the pull's own unchanged copy (by size, date and change time, which no program can set back) goes to the trash first. FAT stores no change time: once the drive was unplugged, its copies take that detour too, rather than an edited one being lost. Without a trash, it isn't replaced. Symlinked folders are left alone, as they lead out of the music folder.
- **On FAT and exFAT**, characters they refuse become `_`, and folders that differ only in case are one (`names.rs`, the rule of Jewelcase Mobile's `PhoneNames.kt`). The plan is made with the names here, and the record keeps the NAS's name of each such file, so it's known again.
- **An empty folder here** that files were pulled into looks like a mount point without its disk: nothing is copied before the user agrees.
- **Only recorded copies are ever removed**, and only after asking. A folder on the NAS that can't be read isn't gone, and an answer about another folder, or of no files at all, is refused.
- **Two files in a row without an answer end the pull**, as does a refused login.
- **Folders left out** (`nas-left-out`) aren't asked for. What was pulled from them before stays, neither updated nor offered for removal.
- There must be room for everything plus 1 GB, else nothing is copied.

## 7. Shuffle, repeat and transitions

**Shuffle** spreads songs so that it feels random (`spread.rs`): an artist's songs are placed evenly over the list, and within an artist the albums. A plain random order puts an artist's songs next to each other too often. *Shuffle albums* does the same with whole albums. Jewelcase Mobile has the same algorithm: change both.

**Mixing in similar songs** scores library songs by genre, tempo, artist and sound, and picks one of the best at random. "Same artist" also counts related artists from ListenBrainz, less. Spotify's recommendations are closed to new apps.

**Song analysis** runs once per file content, so moved files aren't analyzed again. One decoding pass gives the sound (bliss), the tempo, the loudness, and where the music starts, gets quiet and ends. Analysis in the background waits while on battery.

**Loudness.** ReplayGain is raised by 4 dB to the level Spotify plays at, so files and Spotify songs sound equally loud. Songs without tags get the gain measured by the analysis.

**Crossfade** uses two GStreamer engines. *Smart* fades from where a song gets quiet to where it's over, and skips silence at the next one's start. An album in order stays gapless unless the user chooses otherwise. Spotify songs don't fade, as another program plays them.

## 8. Artist information

Off until the user allows it at the first start. An artist is looked up when shown, and again after a month.

**Portrait**, first found wins:

1. the user's choice;
2. `artist.*` or `folder.*` in the artist's folder;
3. Spotify, while connected: by ID, else by name if only one artist has it;
4. Deezer: by name, and of several the one whose albums match the library's;
5. Wikimedia Commons, through Wikidata;
6. initials.

MusicBrainz identifies the artist by the IDs in the tags, else by name and albums. An unclear match isn't taken: the page offers *Identify…*.

If a source can't be asked (offline, too many requests), what was known stays, and it's asked again after a day.

## 9. Spotify

### 9.1 What Spotify allows

The user registers an app of their own with Spotify. It stays in Development Mode, as the wider mode is only for large organizations. This means:

- The owner needs Premium.
- A search gives 10 results, an artist's releases 10 a request. Most requests for several things at once are gone.
- Recommendations, audio features, related artists and top tracks are closed.
- Songs of playlists that the user only follows aren't given out (403). Jewelcase lists such playlists when asked to, and Soloist can play them as a whole.
- Spotify data may be kept only for a while (§9.10).

**The allowance for artist requests is per account**, not per app, and counts over 24 hours. About 95 requests in three hours blocked two apps of one account until the same second, a day after the first one. So an artist page reads only the first ten releases, and *Show All* the rest. Blocks are remembered across restarts.

### 9.3 Login and devices

- Login is OAuth with PKCE in the browser. The port is fixed (8974), as the address must be registered exactly. Tokens are in the keyring, or without one in a file only the user can read.
- *Play On…* moves playback to a Spotify device. The player then shows and steers that device, and the queue is the device's: songs can only be added at its end.

### 9.4 Streaming

**Spotify Soloist** is the default: Spotify's official client without a window, steered over a local WebSocket. It may not be shipped with Jewelcase, and a build expires after 90 days.

- Jewelcase uses a Soloist that already runs (soloistd's), else starts one with the user's API key. Spotify gives one key per account.
- **Jewelcase's queue decides what plays.** When Soloist goes on by itself at the end of a song, Jewelcase takes over with its own next song.
- If that next song is from Spotify, it's handed to Soloist's queue five seconds into the current one, so it follows without a gap and the Spotify app's *Next* leads to it. Soloist's queue can't be emptied, so it holds one song at a time.
- **Soloist slips:** it can move on by itself to a song handed over right after a start (hence the five seconds), and at a seek after a skip within its queue. Jewelcase notices and starts its song again at that place. Its own *Next* therefore always starts the song directly.
- A song chosen in the Spotify app is the user's choice: Jewelcase lets go and shows it like a device's.

**librespot** is the alternative, unofficial and against Spotify's terms. It's behind a Cargo feature that's off in the released packages. It plays through Jewelcase's own pipeline. Spotify refuses its audio keys on some accounts (librespot issue #1649).

### 9.5 Playlists and matching

A playlist entry can have a library song, a Spotify URI or both. **The library song plays if there is one**, unless the user chose *Always Play from Spotify*.

**Matching**, in this order:

1. **ISRC.** All of a file's count, as a recording often has several. For files without one, MusicBrainz is asked once per album. The answer is kept in the database, never written to the file.
2. **Title, artist and length** (within 3 s). Names go through lyrembed's aliases. Notes such as "Live", "Remix" or "Japanese ver." must agree.

A sure match is taken. A likely one is offered (*Play "…" from your library?*). Matches are made again when the library changes, so a newly imported CD takes over its songs.

**Reading.** A playlist is read again only when Spotify's `snapshot_id` changed. Liked Songs have none: their first 50 are read each time, the rest only if those differ.

### 9.6 Editing Spotify playlists

- A change shows at once, waits 4 seconds for others, and goes out together with them. Offline, it waits in the database.
- **Liked Songs** take and give up songs like other playlists, over the same outbox but through Spotify's library (`/me/library`). They have no places and hold a song once, newest first, and none that isn't on Spotify.
- **If the playlist was changed elsewhere,** Spotify's version is read first and the changes are placed by the song they followed, not by position.
- An addition whose answer got lost is checked before it's sent again. A failed search never counts as "not on Spotify".
- Library songs that Spotify doesn't have stay in the playlist as *Only in Jewelcase*.
- **A song Spotify has removed** can come without a URI. It's kept as an entry of its own (`GONE`), as Spotify counts its place. It can't be removed here: Spotify removes by URI.
- Changing the order and the name of a Spotify playlist is deliberately a step further away than for local ones, so it doesn't happen by accident.

### 9.8 Saved albums, followed artists, new releases

- Spotify's albums and artists have sections of their own at the end of the grids. They are never mixed with the library's.
- **The same release** is one with the same barcode; or with an artist, the title and about as many songs in common; or with an artist, the year, the number of songs and a word of the title in common, for titles in another script.
- **New releases come from Deezer**, once a day. Spotify has no request for them, and asking for every followed artist would use up the allowance. An artist is found on Deezer by a barcode, else by name.
- A release is looked for on Spotify only when it's opened.

### 9.9 Other streaming services

Looked at in November 2026 and left: Spotify stays the only one.

| Service | Why not |
|---|---|
| YouTube Music | no official access; unofficial access breaks often |
| TIDAL | its players are for Web, iOS and Android only; the most realistic second service, unofficially |
| Qobuz | only for partners |
| Apple Music, Amazon Music | DRM, or closed |
| Deezer | no playback for new apps |
| Subsonic, Jellyfin | open, but only play music already owned |

A second service would first need an interface that Spotify's code moves behind. Cheap preparation: a migration that touches playlists or streams names new columns for a service and URI, not for Spotify.

### 9.10 Kept answers

Answers that don't change soon are kept, so they aren't asked for again.

| What | Kept |
|---|---|
| An artist's releases | a week |
| An artist's name, picture and genres | until Spotify's data goes |
| A Spotify album's songs | 90 days |
| A song's album and artists, an artist found by name | for good; not found: a month |
| A library song found on Spotify | for good; not found: a month |
| A Deezer song found on Spotify | for good |
| Deezer's top songs | a day |
| LRCLIB's lyrics | for good; not found: a month |
| Romanizations | for good |
| Spotify artists' biographies | a month; not found: a week |
| Whether an artist sings in Cantonese | half a year; not found: a month |

**Spotify's data goes after a month** (`spotify-keep-days`), whatever the table says: Spotify's developer terms allow keeping it only for a while. Pictures from Spotify count too. The user can choose another time or *For Good*.

Each kind has a row in Preferences → Online → *Kept on This Computer* (`storage.rs`). Jewelcase Mobile has the same list: keep both in line.

## 10. Companion tools

lyrembed and cdport are separate Python programs that change music files. Jewelcase starts them and reads the files again when they have changed. Their pages open in the browser.

### 10.0 How they're reached

1. **D-Bus**, whenever the tool's `GetInfo` answers. The bus starts the tool, so this works from a Flatpak, and a run goes on when Jewelcase closes.
2. **As a program**, else: looked for in `PATH`, then in `~/.local/bin`, which apps started from the menu often don't have in their `PATH`. It's stopped with SIGINT, never killed, so cdport can finish its log.

Features are detected by asking the tool, not by its version. Jewelcase never installs a tool; Preferences shows the steps.

### 10.1 lyrembed

- It finds lyrics for an album, opens its page to check them, romanizes (§5.1) and gives the list of artist aliases (§3.3).
- Jewelcase pauses when lyrembed's page opens, as that page plays the song too.
- **On a server:** albums in the server's music folder are worked on there, all others here. Romanization asks the lyrembed here first, as it needs no network. The file watcher doesn't see a server's writes, so the library is read again when the run ends.
- Certificates to trust can be added in Preferences, as a Flatpak doesn't see those added to the system.

### 10.2 cdport

- *Import CD…* opens cdport's page. A banner offers it when a CD is inserted, and to go on with unfinished imports.
- Imports go to Jewelcase's music folder, so the new album shows up by itself.

### 10.3 Tag editing

cdport's editor is the default and edits one album folder at a time. Ear Tag, Kid3, Picard or a command of the user's can be chosen instead, not in the Flatpak, which can't start them. Jewelcase doesn't wait for an editor; it notices the changed files.

## 11. Desktop

- MPRIS gives media keys and GNOME's media controls.
- Every symbolic icon used is bundled, as other icon themes lack some. A test finds missing ones.
- Light or dark follows the desktop. Outside GNOME and KDE, a dark GTK theme counts too (`style.rs`).
- **App icon:** a chosen disc is written to `~/.local/share/icons`, which the theme reads before the system's. GNOME Shell reloads icons only when the theme folder's time changes, so Jewelcase moves that forward. Only a file that Jewelcase wrote is replaced.

## 12. Packages and paths

- **RPM** for Fedora 45, built from `jewelcase.spec`. The crates are vendored, so it builds offline.
- **Flatpak** for image-based systems: [build-aux/flatpak/README.md](build-aux/flatpak/README.md).

| What | Where |
|---|---|
| App ID, settings, D-Bus name | `io.github.sobakah.Jewelcase` (`….Devel` in development builds, with data and settings of its own) |
| Database, portraits, chosen pictures | `~/.local/share/<app ID>/` |
| Cover thumbnails | `~/.cache/<app ID>/` |

## 13. Updates and distribution

- **The update banner** (`updates.rs`) looks for new versions at start and twice a day. Nothing is installed without the user's choice. An RPM is checked against the SHA-256 that GitHub lists, and refused without one. The Flatpak only names its new bundle.
- It also covers Soloist and soloistd, when soloistd runs Soloist.
- **Other distributions** get the Flatpak, not lower version requirements.
- **Flathub** would need offline builds (a `cargo-sources.json`). It doesn't take apps that download programs, so Jewelcase couldn't fetch Soloist there.

## 14. Known issues and ideas

- **Search reads every match** before it keeps the first few. This is fast up to tens of thousands of songs (26 ms with 50,000). A query per kind with `LIMIT` made full words slower.
- **soloistd passes Soloist's API key on its command line**, where other users of the computer can read it. When Jewelcase starts Soloist itself, it doesn't, except with Soloist builds from before December 2026. The fix belongs in soloistd.
- **Between a file and a Spotify song** there's no gapless playback, as two programs play them.
- Ideas: a chosen time span in the statistics; importing Spotify's "Extended streaming history".
