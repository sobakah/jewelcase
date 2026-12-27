# Changelog

All notable changes to Jewelcase are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Changed

- Spotify songs you only looked at are forgotten at the next start, which keeps the
  library database small.
- Playing long Spotify playlists, opening Spotify albums and syncing with the phone
  start quicker, as changes to the library database no longer wait for the disk each
  time.
- Removing many songs from a long playlist no longer holds up the window.

### Fixed

- **An edit to a Spotify playlist while it's being read** is no longer undone until the
  next sync, and no longer moves the wrong song on Spotify.
- **Songs added by a scan that was cut short** (Jewelcase closed meanwhile) are in the
  albums and the search after the next one.
- Songs stay in the library when their folder can only be read in part, as when a
  network share drops out during a scan.
- **The pull from a NAS** no longer offers every copy for removal when a proxy answers
  about another folder than the one asked for.
- The pull from a NAS ends when the NAS stops answering, instead of waiting up to 15
  seconds for each remaining file.
- Songs with very long file names can be pulled from a NAS.
- Copies from a folder of the mounted NAS that can't be read at the moment aren't
  offered for removal.
- The first line of a lyrics file saved by some Windows programs is no longer missing
  (they start the text with an invisible mark).
- Names with accented letters are found in any case ("BJÖRK", "Björk") also in imported
  playlists, new releases, the sync with Jewelcase Mobile, and searches of one or two
  letters.
- The Spotify versions found for your songs count under *Kept on This Computer*, and go
  with Spotify's other data.
- Liked Songs, saved albums and followed artists are still read when Spotify blocks only
  the list of playlists for a while.
- A Spotify artist with a comma in the name ("Tyler, The Creator") is no longer cut at
  it, also for other programs that show what plays.
- Playlists changed on the phone are no longer replaced at every sync, which undid
  choices such as *Always Play from Spotify* and set every song's date added to now.
- A playlist changed on the phone keeps the songs you chose here and the dates they were
  added.
- *Always Play from Spotify* and songs you chose for a Spotify playlist's entries are no
  longer undone by an older choice on the phone.
- **The Spotify songs of a playlist you stopped syncing** still play, also in playlists
  where that happened before.
- The statistics no longer split artists such as "Earth, Wind & Fire" after you
  disconnect Spotify.
- *Top Albums* in the statistics no longer splits a streamed album by the guests on its
  songs.
- A song added on the phone to a playlist shared with Spotify could get lost when
  Jewelcase read the playlist from Spotify in between.
- The choice of Mandarin or Cantonese for a song's lyrics stays when its file is renamed
  or moved.
- The covers of an artist's popular songs no longer have to be downloaded again every
  week.
- **Songs a scan just added** could be missing from the albums and the search when their
  analysis stored something at the same moment.
- New files take over the Spotify songs in your own playlists also when no playlist is
  synced with Spotify.
- Artists keep their portraits, and the MusicBrainz artist you picked for them, when
  online information is turned off for longer than a month.
- Songs on a drive or network folder that wasn't mounted when Jewelcase started are
  analysed once it is there.
- An artist's biography and links no longer disappear for a month when Wikidata or
  Wikipedia doesn't answer.
- An artist keeps their portrait when downloading a newer one fails.
- Artists whose MusicBrainz ID in the tags is wrong get a portrait and a biography too.
- New releases are no longer missed when Deezer lists a release without a title.
- Artists whose Wikidata entry was merged with another one get their biography and
  portrait.
- One damaged cover no longer makes Jewelcase read the whole library again after every
  check of the music folder.
- An empty picture in a song's tags no longer hides the cover in its folder.
- A cover.jpg that couldn't be read at first is shown once its permissions are repaired.
- A song's details no longer call plain lyrics synced because of headings such as
  "[Verse 1: Name]".
- Of several copies of a song, Spotify playlists now prefer WavPack, APE and Ogg Vorbis
  files over MP3.
- Importing an M3U playlist from an older Windows program finds songs with accented
  letters in their names.
- Lyrics embedded in WAV, AIFF, AAC, APE and WavPack files are shown.
- .oga and .alac files and Opus songs in .ogg files show up in the library.
- A playlist's cover made of four albums no longer misses an album whose cover had just
  changed.
- Spotify albums and new releases are no longer hidden because an album you have shares
  one word with their title.
- Songs whose title or artist names someone like (G)I-DLE in brackets match their
  Spotify copy, and the statistics count the right artists.
- New songs show up at once again when the music folder holds a folder that can't be
  read, such as lost+found.
- Jewelcase no longer freezes at the start, or when a drive is mounted, while it looks
  through a slow music folder.
- Changing a Spotify playlist's order could move another song if the playlist was also
  changed elsewhere and the connection failed while the change was sent.
- A change made to a Spotify playlist elsewhere could be missed right after changing it
  in Jewelcase.
- A song added to a Spotify playlist could end up in it twice when the connection broke
  at the wrong moment.
- An edit of a Spotify playlist could be lost when Spotify refused it at first and the
  connection then failed.
- Spotify songs no longer played after a change to soloistd's settings failed, although
  Soloist was still running.
- Applying one of soloistd's settings no longer resets others you changed but hadn't
  applied.
- An album saved or an artist followed on Spotify during a sync stays in the grid.
- A new Spotify login is no longer lost when the old one is refused at the same moment.
- When Spotify refuses the saved login at start, Jewelcase says why instead of trying
  every minute.
- Create on Spotify works again for a playlist whose creation was cut short by a
  disconnect.
- New releases named with only a symbol, such as “=”, no longer open another album on
  Spotify.
- **Saved passwords and keys** (NAS, lyrembed on a server, Soloist) are no longer
  deleted when you press Enter a second time.
- When the library can't be opened, for example after going back to an older version,
  Jewelcase says why; before, it looked empty and could close on *Rescan Library*.
- A search you close without opening a result is now kept under *Recent Searches*.
- Albums, folders and devices with "&" in their name are no longer announced or listed
  with an empty text (new albums from cdport, the sync folder and its devices).
- The message about files that couldn't be read comes once per file, not with every
  check of the music folders; *Rescan Library* shows it again.
- Ctrl+Q quits also when a dialog is open over another one.
- Ctrl+, and Ctrl+? no longer open Preferences or the keyboard shortcuts a second time
  over the open ones.
- The genre filter lists a genre once however its letters are cased (also "É" and "é"),
  always in the same spelling, and keeps the chosen one marked.
- **The pull from a NAS** no longer copies everything again when it changes between the
  mounted folder and WebDAV. Copies you edited here stay.
- **The pull from a NAS** moves a copy you edited to the trash before it replaces it,
  also when the tag editor kept the file's date.
- **The pull from a NAS** no longer offers to remove all copies when the music folder on
  the NAS is empty, for example because its disk is missing.
- **The pull from a NAS** no longer takes files for deleted when the NAS's list of files
  breaks off.
- **The pull from a NAS** leaves folders alone that are only linked into the music
  folder. It moved their files to the trash and copied them again each time.
- After you change the music folder, Preferences no longer offers files of the old one
  for the trash.
- **The pull from a NAS** no longer copies everything on the mounted share when its
  music folder is missing for the moment.
- **The pull from a NAS** recognises files you copied by hand also when less than 1 GB
  is free.
- The pull from a NAS could join the start of a file's old version to the rest of its
  new one, when the NAS stopped answering at the wrong moment.
- The pull from a NAS downloaded a file again each time while the one it replaces
  couldn't go to the trash.
- An interrupted pull from a NAS could leave a hidden, unfinished file in the music
  folder for good.
- Jewelcase crashed when a phone was unplugged while “Sync with Jewelcase Mobile on …?”
  was shown.
- In the Flatpak, searching an album's lyrics automatically failed when the music folder
  had been added with the folder chooser.
- While the offer to sync with a phone was shown, all other messages were held back,
  also those with Undo.
- An update couldn't be downloaded over a slow connection: it was given up after 30
  seconds.
- Dragging a song in a playlist that shows only the songs in your library no longer
  moves another song, and *Change Order on Spotify* works for sorted playlists with that
  filter.
- Removing a song from the open playlist with *Add to Playlist…* could crash Jewelcase.
- *Add to Playlist…* recognises a playlist that has all the songs, also when one of them
  was chosen twice.
- Dragging a song in the queue while another one ends moves the dragged song, not the
  one after it.
- Clicking a Spotify song that can't be played no longer starts the playlist from its
  first song.
- Adding songs to the queue keeps a Spotify song that is in the playlist more than once.
- Covers of Spotify songs in local playlists come back after they were removed from the
  cache.
- Songs of an open playlist that only Spotify has no longer stay greyed out after
  streaming is turned on.
- An album's songs no longer repeat its artist when only the case of a letter such as
  "Ö" differs.
- On a Spotify device, the speaker button brings the volume back after muting.
- A queue saved as a playlist, and several songs added to one, keep their order when
  files and Spotify songs are mixed.
- Save Queue as Playlist saves the current song and what follows, without the songs
  already played, or with them once if you include them.
- Choosing Mandarin or Cantonese right after a song starts shows its lyrics in that
  reading.
- “Check & Edit in lyrembed…” no longer shows under the lyrics of Spotify songs, which
  have no file to edit.
- Changing the lyrics layout while paused keeps the current line highlighted.
- Searching Spotify for one kind of result no longer uses more memory with every search.
- Choosing an artist's image no longer keeps its pictures in memory after the dialog
  closes.
- A popular song that takes a while to find on Spotify no longer interrupts what you
  started meanwhile.
- A popular song that can't be looked up, for example offline, is no longer reported as
  missing on Spotify.
- “And … more songs” no longer shows above the queue of a Spotify device.
- A Spotify artist's page opened before Spotify is connected fills itself once it is.
- The queue you open while a song has no lyrics stays open when the next one has some.
- The mini player's seek bar follows the arrow keys, Page Up and Page Down, as the full
  player's does.
- **Spotify Soloist started by Jewelcase** no longer stops by itself after a short
  while.
- **A file that's missing or broken** no longer takes up to five good songs after it
  with it.
- When the music folder isn't available, playback **stops after three songs that can't
  be played**, back on the first of them, instead of racing through the queue.
- Music that the Spotify app plays through Soloist is **no longer silent** after
  Jewelcase switched from a Spotify song to a file.
- After **Play Here**, or after starting a playlist on a Spotify device, songs of the
  album started there before are no longer added to the queue.
- **Play On…** while the Spotify app plays through Soloist now steers the chosen device.
- **Play Here** goes on where the Spotify device was, instead of starting the song again
  and queueing it twice.
- A song that was **stopped**, or replaced by one chosen in the Spotify app, now counts
  in Recently Played and the statistics.
- Songs whose tags name each artist separately show all of them, and soundtracks tagged
  by MusicBrainz Picard are recognised. The first scan after the update reads every file
  once more for this.
- The picture in an artist's own folder is found also when accented letters differ in
  case ("BJÖRK", "Björk").
- The song analysis no longer goes over the same songs again and again when the disk is
  full.
- The sync with Jewelcase Mobile no longer freezes the window when its folder is slow to
  answer.
- Turning on a phone connected over USB in Preferences syncs with it at once, and its
  switch stays there when you also use a sync folder. Until it's on, Jewelcase says so
  instead of “Synced”.
- A song that crossfades into itself, as on *Repeat All* with a single song, counts as
  played each time.
- **Songs deleted while the queue plays** leave it. They used to end playback, and
  clicks, ✕ and dragging in the queue hit another song after them.
- An album started on a Spotify device no longer begins in the middle of its first song
  after a restart.
- Moving the progress bar while a Spotify song is still starting takes effect, and the
  bar no longer jumps to the start for a moment.
- GNOME's media controls can skip songs on a Spotify device also when nothing is left in
  Jewelcase's own queue.
- GNOME's media controls show the length also of songs whose file doesn't tell it.
- Changing *Shuffle Albums* no longer turns on shuffle on the Spotify device that plays.
- When the last song of the queue can't be played, the player shows the song that Play
  starts next.
- Songs playing on a Spotify device are matched with your library again after a scan.
- Starting a playlist while Jewelcase is the Spotify device no longer asks Spotify every
  three seconds what plays.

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

[Unreleased]: https://github.com/sobakah/jewelcase/compare/1.4.2...HEAD
[1.4.2]: https://github.com/sobakah/jewelcase/compare/1.4.1...1.4.2
[1.4.1]: https://github.com/sobakah/jewelcase/compare/1.4.0...1.4.1
[1.4.0]: https://github.com/sobakah/jewelcase/compare/1.3.0...1.4.0
[1.3.0]: https://github.com/sobakah/jewelcase/compare/1.2.0...1.3.0
[1.2.0]: https://github.com/sobakah/jewelcase/compare/1.1.0...1.2.0
[1.1.0]: https://github.com/sobakah/jewelcase/compare/1.0.0...1.1.0
[1.0.0]: https://github.com/sobakah/jewelcase/releases/tag/1.0.0
