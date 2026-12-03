# Flatpaks

- `io.github.sobakah.Jewelcase.yml`: the **release Flatpak**, for Fedora
  Silverblue, Bluefin and other image-based systems (README.md).
  `make flatpak-release` builds it as a bundle,
  `_build/flatpak-release/jewelcase-VERSION.flatpak`, without installing it;
  the release workflow attaches that file to each release. It differs from
  the test Flatpak below only in its app ID (the RPM's), its MPRIS name and
  its update notice, which names the next release's bundle.
- `io.github.sobakah.Jewelcase.Devel.yml`: the **test Flatpak** of the
  working tree, described in the rest of this file.

To try the release bundle without touching your own Flatpak installation,
install it into a scratch one and give it a scratch home (its data goes to
`$HOME/.var/app`):

```sh
export FLATPAK_USER_DIR=/tmp/fp-user
flatpak --user remote-add --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak --user install -y _build/flatpak-release/jewelcase-*.flatpak
HOME=/tmp/fp-home build-aux/headless.sh flatpak run --env=GSETTINGS_BACKEND=memory \
  --env=JEWELCASE_SILENT=1 --env=JEWELCASE_NO_KEYRING=1 --env=JEWELCASE_NO_BROWSER=1 \
  --env=GDK_DEBUG=no-portals io.github.sobakah.Jewelcase
```

# Test Flatpak

A Flatpak of the working tree, for trying Jewelcase the way it would run as a
Flatpak (CONCEPT.md §13, phase 9).

## Build and run

Needs `flatpak-builder` (or the Flathub app `org.flatpak.Builder`) and
Flathub as a remote of the user installation:

```sh
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user flathub org.flatpak.Builder   # if flatpak-builder isn't installed
make flatpak                                         # build + install for this user
flatpak run io.github.sobakah.Jewelcase.Devel
```

`make flatpak` installs the GNOME 51 SDK and the Rust extension when they're
missing. The first build compiles everything (several minutes); the build
files are in `_build/flatpak`.

`make flatpak-bundle` also writes `_build/flatpak/jewelcase-devel.flatpak`, a
single file for another computer (`flatpak install --user jewelcase-devel.flatpak`;
it fetches the GNOME runtime from Flathub). A bundle doesn't update itself.

Remove it with `flatpak uninstall --user io.github.sobakah.Jewelcase.Devel`
(add `--delete-data` to also remove `~/.var/app/io.github.sobakah.Jewelcase.Devel`).

## What's different from the RPM

- **Its own app ID** (`.Devel`, with the striped header bar of development
  builds), so it runs next to the installed RPM. Its library database,
  settings, covers and Spotify login are its own (in
  `~/.var/app/io.github.sobakah.Jewelcase.Devel`); it scans the library anew.
- **The music folder can be written** (`--filesystem=xdg-music`) for the
  pull from a NAS, the one writer there: it copies whole files in and moves
  only its own copies to the trash; Jewelcase never changes a music file. A
  mounted NAS share outside Music is reached through the folder chooser
  (Preferences › Integrations › NAS › *Mounted Here*). A folder
  added in Preferences comes through the folder chooser's portal as
  `/run/flatpak/doc/<id>/…`, also the music folder itself; paths handed to
  cdport and lyrembed are translated to the host's (the portal's
  `user.document-portal.host-path` attribute, `tools.rs` `host_path`).
- **The app icon's disc** (Preferences › Library › App Icon) is written to
  the host's `~/.local/share/icons` (`--filesystem=xdg-data/icons:create`),
  where the dash finds it before the Flatpak's own icon.
- **Spotify logins** are kept through the secret portal; on desktops without
  one, in a file only the user can read (Preferences › Spotify says so).
- **cdport and lyrembed** work through their D-Bus services on the host
  (`cdport --install-dbus-service`, `lyrembed --install-dbus-service`;
  `--talk-name=io.github.sobakah.cdport`, `…lyrembed`). Preferences ›
  Integrations shows the steps when they aren't set up.
- **Soloist**: the Flatpak uses soloistd's Soloist on the host, like the
  installed app. It reads soloistd's `config.json` (`~/.config/soloistd`,
  read-only) for its WebSocket address ("Control by Jewelcase" must be on)
  and connects over 127.0.0.1. It's the same Spotify device for both apps:
  whichever plays last has it, so test one at a time. The Flatpak can't run
  soloistd's commands or change its settings, so Preferences doesn't show
  soloistd's controls; its steps point to the installed app or the terminal.
  While soloistd's service doesn't run, the Flatpak starts the Soloist
  soloistd downloaded itself (`~/.local/share/soloistd/bin`, read-only),
  with the Soloist API key entered in its Preferences (Spotify gives one
  per account), its own data folder and the device name "Jewelcase Devel".
- **Doesn't work yet**: Ear Tag (`flatpak run` from inside the sandbox).
  Jewelcase shows it as not installed.
- **No update check**: Flatpaks update through their repository.

## Tested (headless)

Scanning the library (read-only), covers (glycin's loaders from the runtime),
the album panel, playback and the visualizer, and the `bpmdetect` element for
the song analysis. cdport over D-Bus (with a test service file in the
headless session's `XDG_DATA_HOME/dbus-1/services`): its status, unfinished
imports, an import's page address, Stop and the `Finished` signal. For an invisible, silent run like `build-aux/headless.sh`:

```sh
FLATPAK_USER_DIR=$HOME/.local/share/flatpak build-aux/headless.sh \
  flatpak run --env=GSETTINGS_BACKEND=memory --env=JEWELCASE_SILENT=1 \
  --env=JEWELCASE_NO_KEYRING=1 --env=JEWELCASE_NO_BROWSER=1 --env=GDK_DEBUG=no-portals \
  --filesystem=/tmp --env=JEWELCASE_SCREENSHOT=/tmp/shot.png io.github.sobakah.Jewelcase.Devel
```

Flatpak keeps the sandbox's own `XDG_DATA_HOME`, so such a run writes the
library database to `~/.var/app/io.github.sobakah.Jewelcase.Devel`.

## Not for Flathub as it is

Cargo downloads the crates while building (`--share=network` for the build).
Flathub builds offline: the crates would come from a `cargo-sources.json`
generated with flatpak-builder-tools' `flatpak-cargo-generator.py`. Flathub
also needs the release app ID, a public repository and the other points in
CONCEPT.md §13.
