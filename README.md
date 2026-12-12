<p align="center"><img src="data/icons/hicolor/scalable/apps/io.github.sobakah.Jewelcase.svg" width="128" alt=""></p>

# Jewelcase

A music player for GNOME, for people who keep their own music as albums and use Spotify as well.

Jewelcase is built around your local library: covers to browse, albums and artists that are tidy, lyrics, gapless playback. Spotify fills the gaps. Its playlists, saved albums and artists sit next to your own, and the songs you don't have play through Spotify in the same queue. Without Spotify, Jewelcase is a complete local player.

## Your library and Spotify together

- **What you own plays from your files**, also when it's part of a Spotify playlist: gapless, with ReplayGain and the lyrics in your files. Jewelcase matches Spotify songs to your files by ISRC, title, artist and length.
- **What you don't own comes from Spotify**: in playlists, in search results (after your library's) and on artist pages ("On Spotify": the releases you don't have). It streams through Spotify Soloist, Spotify's official player, in Jewelcase's queue.
- **Playlists go both ways.** Your Spotify playlists show next to your own; edit them from here (songs, order, name, cover). Publish a local playlist to Spotify. Add songs from your library or from Spotify to any playlist. Your Liked Songs come first, to play (from your files where you have them), not to change: liking a song stays Spotify's.
- **Saved albums and followed artists** that aren't in your library get their own section in the album and artist grids.
- **Popular songs** on artist pages: the artist's songs you played most, and optionally their most popular songs on Deezer beside them (Preferences → Library → *Popular Songs*); songs you don't have play from Spotify.
- **New releases** of the artists you follow, from the last 30 days, are listed under the bell in the header bar; a dot on it means something new. Jewelcase reads them from Deezer once a day, as Spotify only allows a few artist requests a day; clicking one opens it from Spotify. Preferences → Online → *New Releases of Followed Artists* (needs *Look Up Artists Online*).
- **Play on your Spotify Connect devices**, with the player showing what they play.

## Features

- **Albums**: a grid of covers, sorted by artist, title, year or date added. Editions (deluxe, remastered, a Japanese version) are merged into one album. An album opens beside the grid, on its blurred cover with a disc's sheen, and each song unfolds to show its details.
- **Artists**: album artists only, so featured guests don't clutter the list; sorted by name or date added. Artist pages group albums, EPs & singles, soundtracks and collaborations, and list the artist's songs on other albums. Portraits, a short bio and links come from online sources if you allow it; artists you find on Spotify get the bio and a Wikipedia link too.
- **Player**: a cover-coloured full player, its cover on a disc's sheen, with synced lyrics. Spotify songs you don't have can get lyrics from LRCLIB while they're on screen (Preferences → Online → *Lyrics for Spotify Songs*, off by default: Spotify's developer terms don't allow lyrics from another service next to its songs). Korean, Japanese and Chinese lyrics show with a romanization (Cantonese in Jyutping, with lyrembed 1.3.0 or later: for songs whose language tag is `yue` or whose genre is Cantopop, and for Spotify songs whose artist Wikidata lists as Cantopop). When Chinese lyrics come out in the wrong reading, the button in the lyrics' top corner (*Mandarin* or *Cantonese*) changes it for that song. Crossfade follows where songs really fade, and albums stay gapless. Media keys and GNOME's media controls work.
- **Queue and smart shuffle**: *Play Next*, *Add to Queue*, a reorderable queue that's kept between starts. Ctrl+click or Shift+click songs in an album or playlist to choose several; the bar above them plays them next, queues them, adds them to a playlist or removes them from it (Esc ends the choosing). Shuffle songs or albums (an artist's songs kept apart), or mix in similar songs by genre, tempo, artist or sound.
- **Playlists and search**: mosaic covers or one of the albums' covers in a playlist (*Change Cover…*), drag and drop, search within a playlist, import and export (M3U8, XSPF). *Only Songs in My Library* in a playlist's sort menu hides the songs that would come from Spotify. In an album, a dot after a song's title shows that one of your playlists has it (Liked Songs doesn't count). The button beside the sort button shows the albums, artists or playlists as a list: lines with a small cover in as many columns as the window has room for. One search (Ctrl+F) finds artists, albums, songs and playlists; the toggles above the results show one kind, and only your library or only Spotify. With one kind shown, *More From Spotify* lists Spotify's next ten.
- **Listening statistics**: your top artists, albums, songs and genres of the last week, month, year or all time. They stay on your computer (and your phone, with the sync below); Preferences → Playback turns them off or deletes them.
- **Sync with Jewelcase Mobile**: choose a folder in Preferences → Library → Jewelcase Mobile that the phone reaches too (a cloud folder kept in step, or one you copy over USB). Your choices of which file plays a Spotify song, MusicBrainz's ISRCs, LRCLIB's lyrics, the listening statistics and your playlists become the same on both. Nothing goes anywhere else. When you connect the phone over USB (set to *File Transfer*) and its Music, Download or Documents folder holds Jewelcase Mobile's sync file, Jewelcase offers to sync with it, or syncs without asking with *Sync With a Connected Phone*. The other devices in the folder are listed there, each with a switch: a device is synced with once you turn it on, and a new one starts off (turn a device off on every device to keep it apart, as they pass on what they read).
- **Fewer requests**: what Jewelcase learns online (albums' songs, lyrics, biographies, pictures, artists found on Spotify) is kept, so it isn't asked for again. Preferences → Online → *Kept on This Computer* shows the total; unfolded, how much of each kind there is, with *Clear* for each. *Clear Older Data…* clears what was kept longer ago than a week, a month, three months or a year, of every kind at once. What Spotify told is kept for a month, as Spotify's developer terms allow keeping its data only for a while; *Keep Spotify's Data* above it sets a week, three months or for good.
- **Your own icon**: Preferences → Library → *App Icon* puts another disc in the icon's jewel case. It's saved in `~/.local/share/icons`, which the dash and the app grid read first.
- **Your library from your NAS**: with your music on a NAS, Jewelcase can copy it into a music folder on your computer, and later only what's new or changed there (see below).
- **Your music stays as it is**: Jewelcase never changes a music file. Separate programs do, and Jewelcase picks up their changes (see below). The pull from a NAS only copies whole files from it. It moves its own copies of files gone from the NAS to the trash only when you agree, and a file it replaces goes to the trash first unless it's the pull's own copy, unchanged.

## Install

Jewelcase is for Fedora 45. Download the RPM from the [releases page](https://github.com/sobakah/jewelcase/releases) and install it:

```sh
sudo dnf install ./jewelcase-*.x86_64.rpm
```

Jewelcase tells you when a new version is out and installs it for you (Preferences → Online → *Check for Updates*).

Your library is kept in `~/.local/share/io.github.sobakah.Jewelcase/`, and cover thumbnails in `~/.cache/io.github.sobakah.Jewelcase/`.

### Fedora Silverblue, Bluefin and other image-based systems

These take Jewelcase as a Flatpak. Download `jewelcase-*.flatpak` from the [releases page](https://github.com/sobakah/jewelcase/releases) and install it; it fetches the GNOME runtime from Flathub:

```sh
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user ./jewelcase-*.flatpak
```

- **Updates**: Jewelcase tells you when a new version is out; download its `.flatpak` file from the release page and install it the same way.
- **Your library** is read from your music folder, which the pull from a NAS writes into; the Flatpak keeps its own database, settings and Spotify login in `~/.var/app/io.github.sobakah.Jewelcase/`.
- **lyrembed and cdport** work through their D-Bus services. Preferences → Integrations has the steps for these systems: lyrembed on the computer itself, cdport in a toolbox, where it can build cyanrip.
- **Ear Tag** can't be started from the Flatpak; cdport's own tag editor can.

## Connecting Spotify

You need Spotify Premium and a Spotify developer app of your own. Preferences → Spotify walks you through it:

1. Create an app at <https://developer.spotify.com/dashboard> (any name) and choose "Web API".
2. Add the redirect URI `http://127.0.0.1:8974/callback`, exactly as written.
3. Paste the app's client ID into Preferences and press *Connect*.

The login is kept in your keyring, or, without one, in a file only you can read.

**To stream songs you don't own**, install [Spotify Soloist](https://developer.spotify.com/documentation/soloist/reference/downloads-and-updates) and get a free Soloist API key. Preferences → Spotify → Streaming has the steps, with or without [soloistd](https://github.com/MopigamesYT/soloistd), which installs Soloist, keeps it updated and runs it in the background; Jewelcase then uses it, and Preferences can control it.

The first time, link Soloist by choosing it in the Spotify app's device list.

## Working with lyrembed and cdport

- [lyrembed](https://github.com/sobakah/lyrembed) finds lyrics, lets you check and edit them, and romanizes them; Jewelcase also uses it to romanize lyrics for display without changing the files.
- [cdport](https://github.com/sobakah/cdport) imports CDs (Jewelcase shows a banner when one is inserted) and edits tags, one album at a time, in your browser. [Ear Tag](https://flathub.org/apps/app.drey.EarTag), Kid3, Picard or a command of your own can edit tags instead (Preferences → Integrations → Tag Editor).

Preferences → Integrations shows whether they're found and the steps to install them and set up their D-Bus services. Through D-Bus, their pages and imports keep running when Jewelcase closes.

### lyrembed on a server

With your music on a NAS, lyrembed can run there in server mode (see lyrembed's README, *Server mode* and *The network API*) and work on the albums where the files are. In Preferences → Integrations → *lyrembed on a Server*, enter its address (such as `https://nas.local:8443`) and Jewelcase's key from the server's keys file, then press *Test*. Albums in the server's music folder then get their lyrics there: *Find Lyrics* runs on the server, and *Check & Edit in lyrembed* opens the server's page in your browser, which asks for the server's login. Jewelcase reads the album again when the search or the page is done. Other albums use the lyrembed on your computer, which also romanizes lyrics for display when it's there; without it, the server does.

- **The music folder**: if the share is mounted at a different path on your computer than in the server's container, enter where its music folder is here.
- **The certificate**: a server with a certificate authority of its own (such as Caddy's) must be trusted. Add its root certificate to the system's (`sudo trust anchor root.crt` on Fedora), or choose it under *Server Certificate*; the Flatpak needs the latter.

## Your library from a NAS

Playing from a NAS's share works as it is: add the mounted music folder in Preferences → Library. To have your music on the computer as well, where the NAS is out of reach, Jewelcase copies it from the NAS into a music folder here (Preferences → Integrations → *NAS*). It's offered when one of your music folders is on the computer itself, not on a network share or inside the NAS's mounted folder; the first such folder gets the copy.

1. Tell Jewelcase where the NAS's music is, one way or both:
   - **WebDAV**: the server's address (such as `https://nas.local:8447`), the user and password it has for this computer (the password goes into your keyring), and its music folder (`Music` unless yours differs). A server with an authority of its own needs its root certificate under *Server Certificate*.
   - **Mounted Here**: choose the NAS's share or its music folder where it's mounted on your computer (SMB or NFS). In a share, the folder named as the music folder on the NAS (`Music`) is the music. While it's mounted, Jewelcase copies from it; when it isn't, over WebDAV.
2. Press *Check*: it lists what's new or changed on the NAS. *Pull* then copies it; a banner shows the progress, and *Stop* stops it. The next pull goes on where it stopped.

- The pull mirrors the NAS's music folder: new files, and files changed there (new lyrics, for example), come whole, each under a hidden name beside its place until it's complete. Before it starts, it checks there's room (and keeps 1 GB free); without room, nothing is copied.
- Files you copied yourself are kept. One that's already at the same place, with the same size and not older than the NAS's, counts as pulled and isn't copied again. One that differs from the NAS's goes to the trash before the NAS's version takes its place; where there's no trash, it stays and the file isn't copied.
- A pulled file you change here (lyrics embedded, tags edited) keeps your changes until the file changes on the NAS. Then your version goes to the trash and the NAS's takes its place.
- When files are deleted on the NAS, *Gone From the NAS* offers to move the copies the pull made to the trash. Only those, and only when you agree.
- In the Flatpak, the folder chooser gives Jewelcase access to the mounted folder you choose; nothing else is needed.

## Limits

- An RPM for Fedora 45, and a Flatpak for image-based systems; in English and German.
- No gapless playback or crossfade between a song from your files and one from Spotify.
- The songs of Spotify playlists you follow but don't own can't be listed (Spotify doesn't allow it); they can be played through Soloist.
- Spotify limits how often artists' releases can be read, per account (all apps on it share the allowance); an artist page reads their first 10 releases (*Show All* reads the rest), Jewelcase keeps them for a week and says when Spotify asks it to wait.

## License

Jewelcase's code is GPL-3.0-or-later. It uses bliss-audio for smart shuffle, which is GPL-3.0-only, so the program as built is GPL-3.0-only.
