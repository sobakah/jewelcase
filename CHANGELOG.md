# Changelog

All notable changes to Jewelcase are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [1.5.2] — 2027-01-01

The library database changes; 1.5.1 can't open it any more.

### Changed

- The names and pictures of Spotify artists you don't follow go with Spotify's other data: when
  you clear it, after the time you set, and when you disconnect.

### Fixed

- **Artists with a comma in their name count as one in the statistics**, also as guests:
  "Kali Uchis, Tyler, The Creator" was counted for three. What you played so far is put right
  as far as the names are known. For this, your Spotify playlists are read once more after the
  update, and so are the files with several artists. Plays synced with Jewelcase Mobile bring
  their artists along once both are updated.
- A song whose file lists its artists one by one appears under *Appears On* for a guest with a
  comma in the name too.
- **Songs moved or added in a Spotify playlist land in the right place** on Spotify, also when
  it holds songs Spotify has removed. Those show as a grey row, *No Longer on Spotify*, which
  only Spotify's own app can remove.
- A change to a playlist that Spotify refuses no longer stays visible here when the connection
  breaks right afterwards.
- An album without an album artist whose songs list different guests stays with its artist
  instead of going under *Various Artists*.
- Removing one copy of a song from a Spotify playlist and then the other no longer puts one back
  when Spotify refused the first change.

## [1.5.1] — 2026-12-28

The library database doesn't change; 1.5.0 still opens it.

### Changed

- **Liked Songs take and give up songs in their panel** too, with the same buttons as your
  other Spotify playlists.
- While Spotify's songs can't play (streaming off, no device chosen), popular songs, albums
  and *Top Songs* leave them out with a message, as playlists do, and they can't be added
  to the queue. They used to stop the music.

### Fixed

- **Spotify songs show their cover in the player wherever they were started.** It was
  missing for songs from *Popular on Deezer*, and for songs in the queue or under *Recently
  Played* whose picture had been removed after a month.
- Covers that arrive while a song is already in the queue show there as well.
- Songs that played on another Spotify device keep their cover under *Recently Played*.
- Choosing a song under *Recently Played* no longer makes the list jump to its top.
- A song added to Liked Songs and removed again right away isn't liked on Spotify after all.

## [1.5.0] — 2026-12-27

The library database changes: 1.4.2 can't open it afterwards. The first scan after the
update reads every file once more.

### Added

- **Folders can be left out of the pull from a NAS**, such as audiobooks: untick them in
  Preferences → Integrations → NAS → *Folders to Pull*. What was copied from them before
  stays.
- **Up to 20 popular songs on artist pages** with *Show More*, instead of five.
- **Songs can be added to Liked Songs** and taken out again with *Add to Playlist…*,
  like in your other Spotify playlists. Liked Songs come right after the playlists that
  already have the song.
- The volume can be shown in percent beside the speaker button in the player:
  Preferences → Playback → *Volume in Percent*.

### Changed

- Playing long Spotify playlists, opening Spotify albums and syncing with the phone
  start quicker, and removing many songs from a long playlist no longer holds up the
  window.
- Spotify songs you only looked at are forgotten at the next start, which keeps the
  library database small.
- The pull from a NAS asks before it fills your music folder again when that is empty,
  for example because its disk isn't connected.
- Clicking one of your most played songs on an artist page plays it and keeps your
  queue, as Deezer's popular songs do. Preferences → Library → Artist Pages → *Clicking
  a Popular Song* makes the popular songs your queue instead, now also Deezer's.
- **The volume is back behind the speaker button** to the right of the song's title, as
  before 1.4.2. The slider that opens there has a button that mutes and brings the
  volume back.

### Fixed

- **Spotify Soloist started by Jewelcase** no longer stops by itself after a short
  while, and music that the Spotify app plays through it is no longer silent after
  Jewelcase switched from a Spotify song to a file.
- **A file that's missing or broken** no longer takes up to five good songs after it
  with it. When the music folder isn't available, playback stops after three songs that
  can't be played, back on the first of them.
- **Songs deleted while the queue plays** leave it. They used to end playback, and
  clicks, ✕ and dragging in the queue hit another song after them.
- **Songs added by a scan** could be missing from the albums and the search when
  Jewelcase was closed during the scan, or when their analysis stored something at the
  same moment.
- **An edit to a Spotify playlist while it's being read** is no longer undone until the
  next sync, and no longer moves the wrong song on Spotify.
- **The Spotify songs of a playlist you stopped syncing** still play, also in playlists
  where that happened before.
- **Saved passwords and keys** (NAS, lyrembed on a server, Soloist) are no longer
  deleted when you press Enter a second time.
- **The pull from a NAS** no longer offers to remove copies, and copies nothing again,
  when the NAS's music folder is empty or missing for the moment, a folder can't be
  read, or its list of files is incomplete or about another folder.
- **The pull from a NAS** no longer copies everything again when it changes between the
  mounted folder and WebDAV, and recognises files you copied by hand also when less than
  1 GB is free.
- **The pull from a NAS** moves a copy you edited to the trash before it replaces it,
  also when the tag editor kept the file's date. It leaves folders alone that are only
  linked into the music folder; it moved their files to the trash and copied them again
  each time.
- **The pull from a NAS** works into a folder on FAT or exFAT, such as on a memory card:
  characters these can't store become `_` ("Who?" is "Who_"), as in Jewelcase Mobile,
  and the songs are still known as the NAS's. Such files failed at each pull.
- The pull from a NAS ends when the NAS stops answering, instead of waiting up to 15
  seconds for each remaining file. A pull cut short could join the start of a file's old
  version to the rest of its new one, or leave a hidden, unfinished file in the music
  folder for good.
- Songs with very long file names can be pulled from a NAS, and a file is no longer
  downloaded again each time while the one it replaces can't go to the trash.
- After you change the music folder, Preferences no longer offers files of the old one
  for the trash.
- Songs stay in the library when their folder can only be read in part, as when a
  network share drops out during a scan.
- New songs show up at once again when the music folder holds a folder that can't be
  read, such as lost+found.
- Jewelcase no longer freezes at the start, or when a drive is mounted, while it looks
  through a slow music folder.
- When the library can't be opened, for example after going back to an older version,
  Jewelcase says why; before, it looked empty and could close on *Rescan Library*.
- .oga and .alac files and Opus songs in .ogg files show up in the library, and lyrics
  embedded in WAV, AIFF, AAC, APE and WavPack files are shown.
- Songs whose tags name each artist separately show all of them, and soundtracks tagged
  by MusicBrainz Picard are recognised.
- Names with accented letters are found in any case ("BJÖRK", "Björk") also in imported
  playlists, new releases, the sync with Jewelcase Mobile, artists' own folders, and
  searches of one or two letters. An album's songs no longer repeat its artist because
  of such a letter.
- The genre filter lists a genre once however its letters are cased, always in the same
  spelling, and keeps the chosen one marked.
- One damaged cover no longer makes Jewelcase read the whole library again after every
  check of the music folder.
- An empty picture in a song's tags no longer hides the cover in its folder, and a
  cover.jpg that couldn't be read at first is shown once its permissions are repaired.
- The message about files that couldn't be read comes once per file, not with every
  check of the music folders; *Rescan Library* shows it again.
- Songs on a drive or network folder that wasn't mounted when Jewelcase started are
  analysed once it is there, and the analysis no longer goes over the same songs again
  and again when the disk is full.
- **Play Here** goes on where the Spotify device was, instead of starting the song again
  and queueing it twice.
- **Play On…** while the Spotify app plays through Soloist now steers the chosen device.
- After Play Here, or after starting a playlist on a Spotify device, songs of the album
  started there before are no longer added to the queue. An album started on a device no
  longer begins in the middle of its first song after a restart.
- Songs playing on a Spotify device are matched with your library again after a scan,
  “And … more songs” no longer shows above its queue, and the speaker button brings its
  volume back after muting.
- Changing *Shuffle Albums* no longer turns on shuffle on the Spotify device that plays.
- Starting a playlist while Jewelcase is the Spotify device no longer asks Spotify every
  three seconds what plays.
- A song that was stopped, replaced by one chosen in the Spotify app, or crossfades into
  itself, as on *Repeat All* with a single song, now counts in Recently Played and the
  statistics.
- When the last song of the queue can't be played, the player shows the song that Play
  starts next.
- Moving the progress bar while a Spotify song is still starting takes effect, and the
  bar no longer jumps to the start for a moment.
- The mini player's seek bar follows the arrow keys, Page Up and Page Down, as the full
  player's does.
- GNOME's media controls can skip songs on a Spotify device also when nothing is left in
  Jewelcase's own queue, and show the length also of songs whose file doesn't tell it.
- Dragging a song in the queue while another one ends moves the dragged song, not the
  one after it.
- Clicking a Spotify song that can't be played no longer starts the playlist from its
  first song.
- Adding songs to the queue keeps a Spotify song that is in the playlist more than once.
- Save Queue as Playlist saves the current song and what follows, without the songs
  already played, or with them once if you include them. The order stays when files and
  Spotify songs are mixed, also when you add several songs to a playlist.
- Removing a song from the open playlist with *Add to Playlist…* could crash Jewelcase.
  *Add to Playlist…* recognises a playlist that has all the songs, also when one of them
  was chosen twice.
- Dragging a song in a playlist that shows only the songs in your library no longer
  moves another song, and *Change Order on Spotify* works for sorted playlists with that
  filter.
- When the connection failed while a change to a Spotify playlist was sent, a song could
  be moved wrongly or added twice, or the change could be lost.
- A change made to a Spotify playlist elsewhere could be missed right after changing it
  in Jewelcase.
- *Create on Spotify* works again for a playlist whose creation was cut short by a
  disconnect.
- Songs of an open playlist that only Spotify has no longer stay greyed out after
  streaming is turned on.
- New files take over the Spotify songs in your own playlists also when no playlist is
  synced with Spotify.
- Of several copies of a song, Spotify playlists now prefer WavPack, APE and Ogg Vorbis
  files over MP3.
- Songs whose title or artist names someone like (G)I-DLE in brackets match their
  Spotify copy, and the statistics count the right artists.
- Importing an M3U playlist from an older Windows program finds songs with accented
  letters in their names.
- A playlist's cover made of four albums no longer misses an album whose cover had just
  changed, and covers of Spotify songs in local playlists come back after they were
  removed from the cache.
- Spotify songs no longer played after a change to soloistd's settings failed, although
  Soloist was still running. Applying one of these settings no longer resets others you
  changed but hadn't applied.
- A new Spotify login is no longer lost when the old one is refused at the same moment.
  When Spotify refuses the saved login at start, Jewelcase says why instead of trying
  every minute.
- Liked Songs, saved albums and followed artists are still read when Spotify blocks only
  the list of playlists for a while, and an album saved or an artist followed during a
  sync stays in the grid.
- Spotify albums and new releases are no longer hidden because an album you have shares
  one word with their title. New releases named with only a symbol, such as “=”, no
  longer open another album on Spotify.
- A Spotify artist's page opened before Spotify is connected fills itself once it is.
- A popular song that takes a while to find on Spotify no longer interrupts what you
  started meanwhile, and one that can't be looked up, for example offline, is no longer
  reported as missing.
- The last search no longer replaces the recent searches when Spotify connects, and a
  search you close without opening a result is kept among them.
- Searching Spotify for one kind of result, and choosing an artist's image, no longer
  use more memory each time.
- The Spotify versions found for your songs count under *Kept on This Computer*, and go
  with Spotify's other data.
- Playlists changed on the phone are no longer replaced at every sync. They keep the
  songs you chose here, *Always Play from Spotify* and the dates the songs were added.
- A song added on the phone to a playlist shared with Spotify could get lost when
  Jewelcase read the playlist from Spotify in between.
- Turning on a phone connected over USB in Preferences syncs with it at once, and its
  switch stays there when you also use a sync folder. Until it's on, Jewelcase says so
  instead of “Synced”.
- The sync with Jewelcase Mobile no longer freezes the window when its folder is slow to
  answer.
- Jewelcase crashed when a phone was unplugged while “Sync with Jewelcase Mobile on …?”
  was shown. While it is shown, other messages are no longer held back, also those with
  Undo.
- An artist's biography and links no longer disappear for a month when Wikidata or
  Wikipedia doesn't answer, and are found also when the artist's Wikidata entry was
  merged with another one or the MusicBrainz ID in the tags is wrong.
- Artists keep their portrait when downloading a newer one fails, and also, with the
  MusicBrainz artist you picked, when online information is turned off for longer than a
  month.
- The covers of an artist's popular songs no longer have to be downloaded again every
  week.
- New releases are no longer missed when Deezer lists a release without a title.
- The statistics no longer split artists such as "Earth, Wind & Fire" after you
  disconnect Spotify, nor a streamed album in *Top Albums* by the guests on its songs. A
  Spotify artist with a comma in the name ("Tyler, The Creator") is no longer cut at it,
  also for other programs that show what plays.
- The first line of a lyrics file saved by some Windows programs is no longer missing
  (they start the text with an invisible mark).
- A song's details no longer call plain lyrics synced because of headings such as
  "[Verse 1: Name]".
- Choosing Mandarin or Cantonese right after a song starts shows its lyrics in that
  reading, and the choice stays when the file is renamed or moved.
- Changing the lyrics layout while paused keeps the current line highlighted, and the
  queue you open while a song has no lyrics stays open when the next one has some.
- “Check & Edit in lyrembed…” no longer shows under the lyrics of Spotify songs, which
  have no file to edit.
- In the Flatpak, searching an album's lyrics automatically failed when the music folder
  had been added with the folder chooser.
- An update couldn't be downloaded over a slow connection: it was given up after 30
  seconds.
- Albums, folders and devices with "&" in their name are no longer announced or listed
  with an empty text.
- Ctrl+Q quits also when a dialog is open over another one, and Ctrl+, and Ctrl+? no
  longer open Preferences or the keyboard shortcuts a second time.
- After an update's *Restart Now*, Jewelcase's messages go to the system's log again.

## [1.4.2] — 2026-12-16

The library database doesn't change; 1.4.1 still opens it.

### Changed

- **The volume is always in sight in the player**: a slider that goes up beside the cover,
  or under the cover where there is no room beside it, no longer behind a button. The
  speaker with it mutes and brings the volume back.

### Fixed

- **Updates are offered again** where the `gh` command is logged in with an account that can
  write to Jewelcase's repository: there the check saw only unpublished drafts. Nobody else
  was affected.

## [1.4.1] — 2026-12-13

The library database doesn't change; 1.4.0 still opens it.

### Fixed

- **Restart Now brings Jewelcase back** when a running tool asks before closing, however
  long you take to answer (it came back only within two seconds), and after another
  language was chosen once an update had been installed.
- **A song that came back to the library** gets back the plays it had while it was gone,
  instead of keeping them on its Spotify version.
- Plays of a removed song no longer move to another album's song of the same name (an
  "Intro" on another album, a live version), with its cover.
- Spotify songs played on the phone have their length when they play here, and keep it.
- Pictures in the statistics are found also when a name's accented capitals differ
  ("BJÖRK", "Björk").

## [1.4.0] — 2026-12-13

The library database doesn't change; 1.3.0 still opens it.

### Added

- **Jewelcase in German**: it follows the system's language, or the one chosen in
  Preferences → Library → *Language* (System Language, English or Deutsch), which is used
  after a restart that Preferences offers.

### Changed

- The descriptions in Preferences are shorter and easier to understand.

### Fixed

- **Pictures missing in the listening statistics**: covers of Spotify songs that aren't on
  your computer are downloaded when the statistics open, and artists who aren't in your
  library get their picture from Spotify.
- **Songs that left the library and came back** (a folder moved, files copied anew) have
  their cover in the statistics again, can be played from there and count in an artist's
  *Your Most Played*.
- **Spotify songs played on your phone** show their cover in the statistics and can be played
  from there, also those synced before.
- **Spotify playlists' pictures came back no more** once a month had passed and Spotify's
  older pictures were removed; saved albums and followed artists only after a restart. They're
  downloaded again right away now.

## [1.3.0] — 2026-12-11

The library database doesn't change; 1.2.0 still opens it.

### Added

- **Albums, artists and playlists as a list**: the button beside the sort button switches a
  view between covers and lines with a small cover, in as many columns as fit. Each view
  keeps its own choice.
- **A dot after a song's title in an album** when one of your playlists has it, as in
  Jewelcase Mobile; Liked Songs doesn't count.

### Changed

- The disc's sheen behind an album, playlist or artist page now moves with the picture when
  the page scrolls.
- **What Spotify told is kept for a month**, then asked for again when it's needed: Spotify's
  developer terms allow keeping its data only for a while. Preferences → Online → *Keep
  Spotify's Data* sets a week, three months or for good.
- **Lyrics for Spotify songs from LRCLIB are off by default**, as Spotify's developer terms
  don't allow lyrics from another service next to its songs. Preferences → Online → *Lyrics for
  Spotify Songs* turns them back on.

### Fixed

- The bar at the top of the window no longer flashes up and pushes the library down for a
  moment at every check for changes: it shows only while songs are read or covers made for
  more than a moment.
- The message on a followed Spotify playlist (*Spotify Doesn't Show These Songs*, with *Open
  in Spotify*) was cut off after the top of its icon; so could be *Empty Playlist*.

## [1.2.0] — 2026-12-10

The library database gains a table; once this version has opened it, 1.1.0 can't open it any
more.

### Added

- **Your Liked Songs from Spotify**, first among the playlists: the songs you have play from
  your files, the rest through Spotify. They change on Spotify only; Jewelcase asks for the
  newest 50 each time and reads the whole list again only when it changed.
- **Choose how a song's Chinese lyrics are read**: the button in the lyrics' top corner
  (*Mandarin* or *Cantonese*) switches a song between Pīnyīn and Jyutping, and the choice is
  kept for that song.
- **Nine more discs for the app icon** (Preferences → Library → *App Icon*), nods to famous
  album covers: Prism, Red Tape, Lime, Colour Code, Pool, Lightning Bolt, Zebra Crossing,
  Diagonals and White.

### Changed

- A Soloist Jewelcase starts itself gets its API key through Soloist's own key store
  instead of on its command line, where other users of the computer could read it (needs
  Soloist's build of 2026-12-09 or later). Deleting the key in Preferences also removes
  Soloist's copy.

### Fixed

- **Moving on to the next song no longer stalls the app** for a moment with a long queue: the
  queue keeps its rows and changes only those that differ (a song change took 65 ms with 115
  songs queued, now about 1 ms).
- **A big library's album and artist grids no longer hold up the start**: only the rows on
  screen build their covers (with 50,000 albums, a 100 ms pause in the first frame is gone).
- Big playlists open faster (the songs' covers are read in parallel), and Jewelcase starts
  faster with a saved queue (its songs' menus are made when first opened) and finds lyrembed
  and cdport sooner.
- The edition of an album in Opus files (`RELEASECOMMENT`, such as *L version*) is read,
  and the library is scanned a little faster: each file's tags are read once.
- Songs a Spotify playlist holds as files added in Spotify's app, which aren't in your
  library, are no longer called "only on Spotify", and the message about skipped songs shows
  once per playlist instead of at every song started from it.

## [1.1.0] — 2026-12-07

The library database gains a table; once this version has opened it, 1.0.0 can't open it any
more.

### Added

- **Cantonese lyrics in Jyutping**: songs whose language tag is `yue` or whose genre is
  Cantopop (also Cantonese, Hong Kong, HK-Pop) have their Chinese romanized as Cantonese
  instead of Pīnyīn, with lyrembed 1.3.0 or later. For a Spotify song with Chinese lyrics,
  Wikidata is asked whether its artist sings Cantopop; the answer is kept with the
  biographies in *Kept on This Computer*.

### Changed

- Kept romanizations are made again once after lyrembed is updated, so improvements in a new
  lyrembed show.

## [1.0.0] — 2026-12-06

The first release. Jewelcase is a GNOME music player for a library of albums you own, with
Spotify woven in: what you own plays from your files, also inside Spotify playlists, and what
you don't streams through Spotify Soloist in the same queue. Without Spotify it's a complete
local player.

Once this version has opened the library database, the pre-releases before it can't open it any
more.

### Features

- **Your library and Spotify together:** Spotify songs are matched to your files by ISRC, title,
  artist and length, and play from them, gapless and with ReplayGain. Spotify's playlists, saved
  albums and followed artists sit next to your own; search and artist pages list what you don't
  have after what you do, and it streams through Spotify Soloist in Jewelcase's queue.
- **Albums:** a grid of covers sorted by artist, title, year or date added; editions (deluxe,
  remastered, a Japanese version) merged into one album; an album opens beside the grid on its
  blurred cover, and each song unfolds to show its details.
- **Artists:** album artists only, so featured guests don't clutter the list. Artist pages group
  albums, EPs & singles, soundtracks and collaborations, list the artist's songs on other albums,
  their popular songs (your most played, and Deezer's if you like) and their releases on Spotify;
  portraits, a short bio and links come from online sources if you allow it.
- **New releases** of the artists you follow on Spotify, from the last 30 days, under the bell in
  the header bar.
- **The player:** cover-coloured, the cover on a disc's sheen, with synced lyrics; Korean,
  Japanese and Chinese lyrics with a romanization. Crossfade follows where songs really fade, and
  albums stay gapless. Media keys and GNOME's media controls, and your Spotify Connect devices.
- **Queue and smart shuffle:** *Play Next*, *Add to Queue*, a reorderable queue kept between
  starts, several songs chosen at once. Shuffle songs or albums with an artist's songs kept apart,
  or mix in similar songs by genre, tempo, artist or sound.
- **Playlists both ways:** edit your Spotify playlists here (songs, order, name, cover), publish
  a local playlist to Spotify, add songs from your library or Spotify to any playlist; covers from
  the albums, drag and drop, search within a playlist, import and export (M3U8, XSPF).
- **One search** (Ctrl+F) for artists, albums, songs and playlists, by kind and by source, with
  *More From Spotify*.
- **Listening statistics:** top artists, albums, songs and genres of the last week, month, year
  or all time, kept on your computer.
- **Sync with Jewelcase Mobile** through a folder both reach, or with the phone over USB: which
  file plays a Spotify song, ISRCs, lyrics, statistics and playlists, with each device switched on
  by you.
- **Your library from your NAS:** copied into a music folder on your computer over WebDAV or from
  a mounted share, later only what's new or changed.
- **Fewer requests:** what Jewelcase learns online is kept. Preferences → Online → *Kept on This
  Computer* shows the total, each kind with *Clear*, and *Clear Older Data…* for all of them.
- **Works with lyrembed and cdport** to add lyrics, edit tags and rip CDs, also with a lyrembed
  on a server. Jewelcase never changes a music file itself; the pull from a NAS only copies whole
  files.
- **Updates itself:** a banner names a new Jewelcase, Soloist or soloistd and installs it when you
  choose to.
- **Install** on Fedora 45 with the RPM, or anywhere with the Flatpak bundle.

[Unreleased]: https://github.com/sobakah/jewelcase/compare/1.5.2...HEAD
[1.5.2]: https://github.com/sobakah/jewelcase/compare/1.5.1...1.5.2
[1.5.1]: https://github.com/sobakah/jewelcase/compare/1.5.0...1.5.1
[1.5.0]: https://github.com/sobakah/jewelcase/compare/1.4.2...1.5.0
[1.4.2]: https://github.com/sobakah/jewelcase/compare/1.4.1...1.4.2
[1.4.1]: https://github.com/sobakah/jewelcase/compare/1.4.0...1.4.1
[1.4.0]: https://github.com/sobakah/jewelcase/compare/1.3.0...1.4.0
[1.3.0]: https://github.com/sobakah/jewelcase/compare/1.2.0...1.3.0
[1.2.0]: https://github.com/sobakah/jewelcase/compare/1.1.0...1.2.0
[1.1.0]: https://github.com/sobakah/jewelcase/compare/1.0.0...1.1.0
[1.0.0]: https://github.com/sobakah/jewelcase/releases/tag/1.0.0
