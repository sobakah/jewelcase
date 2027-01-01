<p align="center"><img src="data/icons/hicolor/scalable/apps/io.github.sobakah.Jewelcase.svg" width="128" alt=""></p>

# Jewelcase

A music player for GNOME, for people who keep their own music as albums and use Spotify as well.

Songs you own play from your files, also inside Spotify playlists. Songs you don't own play through Spotify, in the same queue. Without Spotify, Jewelcase is a complete local player.

## Features

**Your library**

- Albums as a grid of covers or as a list. Editions of an album (deluxe, remastered) are merged into one.
- Artists are album artists only, so guests don't fill the list. If you allow online lookups, they get a portrait, a short biography and links.
- An artist's page lists the songs of theirs you play most and, if you like, their most popular ones on Deezer.
- One search (Ctrl+F) for artists, albums, songs and playlists, in your library and on Spotify.
- Your music files are never changed.

**Playing**

- Gapless albums, ReplayGain, and a crossfade that follows where songs really fade.
- Synced lyrics, with a romanization for Korean, Japanese and Chinese.
- A queue you can reorder, kept between starts. Shuffle keeps an artist's songs apart and can mix in similar songs.
- Media keys, GNOME's media controls and your Spotify Connect devices.

**Playlists**

- Your own, with drag and drop, covers, and import and export (M3U8, XSPF).
- Spotify's, which you can edit from here. You can also publish your own to Spotify.
- To choose several songs, use Ctrl+click or Shift+click.

**Spotify**

- Jewelcase finds which of your files a Spotify song is, and plays that.
- Saved albums, followed artists and your Liked Songs appear beside your library. Songs can be added to Liked Songs and taken out again as in your other playlists.
- New releases of artists you follow are listed under the bell in the header bar, if you allow online lookups.

**More**

- Listening statistics for a week, a month, a year or all time.
- Sync with Jewelcase Mobile, and a copy of your library from a NAS.
- English and German, and a choice of app icons.

## Install

### Fedora 45

Download the RPM from the [releases page](https://github.com/sobakah/jewelcase/releases) and install it:

```sh
sudo dnf install ./jewelcase-*.x86_64.rpm
```

Jewelcase tells you about new versions and installs them when you choose to.

### Fedora Silverblue, Bluefin and other image-based systems

Download `jewelcase-*.flatpak` from the [releases page](https://github.com/sobakah/jewelcase/releases) and install it:

```sh
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user ./jewelcase-*.flatpak
```

Jewelcase tells you about new versions; install them the same way. The Flatpak can't start Ear Tag, but it can use cdport's tag editor.

## Connect Spotify

You need Spotify Premium. Preferences → Spotify leads you through these steps:

1. Create an app at <https://developer.spotify.com/dashboard> and choose "Web API".
2. Add the redirect URI `http://127.0.0.1:8974/callback`, exactly as written.
3. Paste the app's client ID into Preferences and press *Connect*.

To **stream songs you don't own**, you also need [Spotify Soloist](https://developer.spotify.com/documentation/soloist/reference/downloads-and-updates), Spotify's own player for the background, and its free API key. Preferences → Spotify → Streaming has the steps. [soloistd](https://github.com/MopigamesYT/soloistd) can install Soloist and keep it updated.

## Lyrics, CDs and tags

Two companion programs change music files for you, and Jewelcase shows the result. Preferences → Integrations has the steps to install them.

- [lyrembed](https://github.com/sobakah/lyrembed) finds, checks and romanizes lyrics.
- [cdport](https://github.com/sobakah/cdport) imports CDs and edits tags. For tags, you can choose Ear Tag, Kid3, Picard or a command of your own instead.

**lyrembed on a server.** If your music is on a NAS, lyrembed can run there (see *Server mode* in its README). Enter its address and key in Preferences → Integrations → *lyrembed on a Server*. If the share is mounted at another path here than on the server, enter that folder too.

**Lyrics for Spotify songs** can come from LRCLIB (Preferences → Online). This is off by default: Spotify's developer terms don't allow lyrics from another service next to its songs.

## Music on a NAS

You can play from a mounted share: add it under Preferences → Library. To have the music on your computer as well, let Jewelcase copy it:

1. In Preferences → Integrations → *NAS*, enter a WebDAV address with user and password, or choose the mounted share.
2. If you don't want everything, untick folders under *Folders to Pull*.
3. Press *Check* to see what's new on the NAS, then *Pull* to copy it. A stopped pull goes on where it stopped.

What happens to your files:

- New and changed files are copied from the NAS. Nothing on the NAS is changed.
- A copy you edited here stays until that file changes on the NAS. Your version then goes to the trash.
- If another file is in the way, it goes to the trash first. Without a trash, it stays and the NAS's file isn't copied.
- When a file is gone from the NAS, Jewelcase asks before it moves its own copy to the trash.
- If your music folder is empty although music was copied into it before, Jewelcase asks whether to copy everything again: its disk may not be connected.
- On a memory card or USB stick with FAT or exFAT, characters it can't store become `_` in the file's name.

A server with its own certificate authority needs its root certificate under *Server Certificate*. The same certificate is used for lyrembed on a server.

## Sync with Jewelcase Mobile

In Preferences → Library → *Jewelcase Mobile*, choose a folder that the phone reaches too, or connect the phone over USB (set to *File Transfer*). Your playlists, listening statistics, lyrics from LRCLIB and choices of which file plays a Spotify song become the same on both. A new device is listed there, and is synced with once you switch it on.

## Your data

- The library is in `~/.local/share/io.github.sobakah.Jewelcase/`, the covers in `~/.cache/io.github.sobakah.Jewelcase/`. The Flatpak keeps its own in `~/.var/app/io.github.sobakah.Jewelcase/`.
- Logins are kept in your keyring, or without one in a file that only you can read.
- Artists are looked up online only if you allow it. Preferences → Online turns each source on or off.
- What Jewelcase learns online is kept, so it isn't asked for again. Preferences → Online → *Kept on This Computer* shows how much there is and clears it. Spotify's data is removed after a month unless you choose another time.
- Your listening statistics stay on your computer and the devices you sync with. Preferences → Playback turns them off or deletes them.

## Limits

- Between one of your files and a Spotify song there's no gapless playback or crossfade.
- Spotify doesn't show apps the songs of playlists you only follow. Soloist can still play them.
- Songs Spotify has removed from its catalogue can show as a grey row, *No Longer on Spotify*. Only Spotify's own app can take them out of a playlist.
- Spotify limits how often artists' releases can be read. Jewelcase reads the first ten, keeps them for a week, and says when Spotify asks it to wait.

## Build from source

On Fedora 45, this makes the RPM in `rpmbuild/RPMS/`:

```sh
sudo dnf install make rpm-build cargo-rpm-macros
sudo dnf builddep jewelcase.spec
make rpm
```

How Jewelcase works inside is described in [CONCEPT.md](CONCEPT.md).

## License

Jewelcase's code is GPL-3.0-or-later. It uses bliss-audio, which is GPL-3.0-only, so the built program is GPL-3.0-only.
