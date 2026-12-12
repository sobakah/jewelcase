# Jewelcase – notes for Claude Code

Jewelcase is a GNOME music player for a local album library with Spotify woven in: songs you own
play from your files (also inside Spotify playlists), songs you don't stream through Spotify
Soloist in the same queue. Rust (edition 2024, rust ≥ 1.95), gtk4-rs 0.11, libadwaita 0.9
(feature `v1_10`), GStreamer 1.28, SQLite, Blueprint UI, built by Meson driving Cargo; packaged
as an RPM for Fedora 45 and as a Flatpak bundle for image-based systems. User docs: [README.md](README.md); the design and its reasons:
[CONCEPT.md](CONCEPT.md); the Flatpaks: [build-aux/flatpak/README.md](build-aux/flatpak/README.md).

## The program family

<!-- This section is the same in all seven repositories. Change it in all of them or none. -->

Seven programs by the same owner, each in its own private repository `sobakah/<name>` with its own
CLAUDE.md. Other sessions work in the other repositories: change one only when the owner asks.

| Program | What it does | Works with |
|---|---|---|
| picktag | Tags and searches pictures, videos and documents (GTK 4, libadwaita) | reads keepbest's and media-optimizer's file journals; starts keepbest for *Find Duplicates* |
| keepbest | Finds duplicate pictures and videos and keeps the best copy (page in the browser) | hands its tab to media-optimizer; writes a file journal; D-Bus service for picktag |
| media-optimizer | Converts pictures, GIFs and videos to smaller formats (page in the browser) | started from keepbest; writes a file journal |
| cdport | Rips CDs, tags them and adds covers and lyrics (page in the browser) | starts lyrembed; D-Bus service for Jewelcase |
| lyrembed | Finds lyrics, embeds them in music files, romanizes them (page in the browser) | started from cdport; D-Bus service for Jewelcase |
| Jewelcase | A GNOME music player for an album library, with Spotify (GTK 4, libadwaita) | uses cdport and lyrembed; changes music files only when permitted (its pull from a NAS) |
| Jewelcase Mobile | Jewelcase's idea on Android: Spotify playlists played from your own files, synced lyrics (Compose, Material 3) | code copied from Jewelcase; changes music files only when permitted (its pull from a NAS) |

The file journal format is specified in picktag's `docs/JOURNAL_SPEC.md`. The programs with a page
share its look (libadwaita's design language): `static/base.css` and `static/icons.js` are
lyrembed's, copied unchanged into cdport, keepbest and media-optimizer; change them in lyrembed and
copy them back. Setup details of the owner's machine are in `CLAUDE.local.md` (not in git).

On image-based systems (Fedora Silverblue, Bluefin) the programs run on the host where the image
has what they need (pipx from its zipapp, or layered with `rpm-ostree`); cdport runs in a toolbox,
where cyanrip can be built, and Jewelcase comes as a Flatpak bundle on its releases. In a toolbox
or distrobox, what the host starts (app-menu entry, D-Bus service) enters the container, and what
a program opens in other apps (browser, Flatpaks, file manager) leaves it: `container.py`,
lyrembed's, copied unchanged into cdport, keepbest and media-optimizer; picktag's
`core/desktop.py`. The suites of the four make no container unless a test asks (an autouse
fixture), so they run alike in a toolbox. Each desktop program's README has a section *Fedora
Silverblue, Bluefin and other image-based systems* under its installation.

### Working rules

- **Commits**: commit finished work once its tests pass, locally, on the default branch;
  experiments stay uncommitted. **Push, tags and releases only when the owner says so**; a request
  to release includes commit, tag and push. Pushed history is never rewritten; a mistake in a
  release is fixed with a new version.
- **Commit messages**: English; a subject of at most 72 characters saying what changed; a body
  wrapped at 72 saying why and what was verified. Written directly, no draft files.
- **Before pushing**, check the diff for personal data: the owner's name, home paths, file and
  folder names or contents from the owner's libraries, details of the owner's machine. Those
  belong in `CLAUDE.local.md`.
- **Verify, don't assert.** Run the code before saying something works; say what was tested and
  what wasn't. Outside reviews have been wrong before: check each claim.
- **Every bug fix comes with a test that fails without it.**
- **Tests never touch the owner's data** (libraries, music, settings, journals, the trash), the
  network or real hardware; they use temporary folders and generated media.
- **Ask first** before installing system packages, deleting or overwriting the owner's files, or
  changing a default the owner chose.
- Stop processes by PID, never with `pkill -f`. Commands for the owner to paste are written for
  fish; examples in the docs use bash.

### Versions and releases

- Versions have three parts and tags no `v` (`1.2.0`). New features raise the minor version. A
  release of a few changes that fix bugs is a patch, also when a fix changes behaviour. The
  version lives in one place (see Releasing below).
- Every user-visible change goes under `## [Unreleased]` at the top of `CHANGELOG.md` when it is
  committed. Don't propose a release after every change: say what is waiting and suggest one when
  a feature or a few fixes have gathered.
- A release: the version raised, `## [Unreleased]` becomes `## [X.Y.Z] — YYYY-MM-DD`, the full test
  suite passes, one commit `<program> X.Y.Z: <what it brings>`, an annotated tag
  `git tag -a X.Y.Z -m "<program> X.Y.Z"`, push of the branch and the tag, then a GitHub release
  titled `<program> X.Y.Z` whose notes are that version's CHANGELOG section.
- Installed copies look for newer releases by their tags, so a tag above the current version must
  never exist. Pre-releases below 1.0.0 on GitHub are an archive; they are not mentioned in the
  repository.

### Documentation

- `README.md` is for people using the program: what it does, installing, using it, settings,
  working with the other programs, limits. Current state only.
- `CHANGELOG.md` follows Keep a Changelog, newest first: `### Added`, `### Changed`, `### Fixed`,
  bullets in the user's terms (a bold lead-in for the important ones), no internal reasons, no
  commit hashes.
- `CLAUDE.md` is for Claude sessions: the same section order in every repository. Keep a reason
  only where it stops a session from undoing a decision.
- Update README and CHANGELOG in the commit that changes the behaviour.

### Wording

British spelling (colour, behaviour, analyse); names of code, GTK, GNOME and Android stay as they
are. Program names are written as above (lower case, except Jewelcase and Jewelcase Mobile).
Terms used in all seven:

| Use | Not |
|---|---|
| folder | directory (except in code and option names) |
| the page (the program's page in the browser) | web UI, frontend, site |
| settings | options, preferences (except GNOME's *Preferences* window in the GTK apps) |
| dry run (`--dry-run`) | simulation, test run |
| the trash; *move to the trash* | recycle bin, wastebin |
| the owner (in CLAUDE.md) | the user, the maintainer, a name |
| you (in README) | the user |
| Enter, Esc, Ctrl+C | ENTER, Return, ^C |

## Layout

```
app/        GTK interface (crate `jewelcase`): windows, widgets, tools.rs (companion tools),
            updates.rs (update banner), rename.rs (migration from the old name)
core/       library, scanner, queue, playback, similarity, matching, the sync with Jewelcase
            Mobile (db/sync.rs; app/src/sync.rs does the files; CONCEPT.md §6.4); no GTK
lyrics/     embedded and sidecar lyrics, LRC, romanization pairing
metadata/   MusicBrainz, Wikidata, Commons and Deezer lookups
spotify/    Spotify login (OAuth PKCE) and Web API
soloist/    Spotify Soloist over its local WebSocket API, and soloistd
stream/     optional librespot streaming (feature `spotify-stream`)
nas/        the pull of the library from a NAS (WebDAV or a mounted share): plan, copy, record;
            no GTK (app/src/nas.rs runs it; CONCEPT.md §6.5)
tools/      lyrembed, cdport and tag editors: commands, configs, D-Bus names; lyrembed's network
            API client (lyrembed_server.rs, for a lyrembed on a NAS)
data/       desktop file, metainfo, settings schema, icons, UI (data/resources: Blueprint, CSS)
po/         translations (German), kept in step by build-aux/translations.py
build-aux/  headless.sh (test session), flatpak/ (test and release Flatpak manifests), cargo-build.sh
```

- Meson builds the UI resources (Blueprint, CSS, icons) and runs Cargo, which embeds the GResource
  bundle: a binary built by Cargo alone won't start (`cargo check`/`clippy` work on their own).
- App ID `io.github.sobakah.Jewelcase`; development builds are `io.github.sobakah.Jewelcase.Devel`
  (own data, settings and keyring entries; striped header bar; the version shows the commit,
  "-dirty" with uncommitted changes).
- Target: Fedora 45 (GNOME 51, GTK 4.24, libadwaita 1.10). Other distributions are meant to come
  through the Flatpak, not through lower version floors or native packages.
- Repository: `sobakah/jewelcase` on GitHub, public: everything committed, history
  included, can be read by anyone; personal details belong in `CLAUDE.local.md`.

## Commands

Development packages on Fedora 45:

```sh
sudo dnf install cargo rust rustfmt clippy cargo-rpm-macros \
    meson blueprint-compiler gettext desktop-file-utils appstream \
    gtk4-devel libadwaita-devel \
    gstreamer1-devel gstreamer1-plugins-base-devel sqlite-devel \
    fontconfig-devel libseccomp-devel \
    gstreamer1-plugins-good gstreamer1-plugin-libav glycin-loaders bubblewrap \
    mock rpm-build
```

```sh
make build      # meson setup + compile into _build (profile development, -Dspotify_stream=true)
make run        # runs _build/app/jewelcase with GSETTINGS_SCHEMA_DIR=_build/data
make test       # cargo tests + desktop file, metainfo and icon validation (meson test);
                # about 40 s after a small change, much longer after a full rebuild
make po         # new and changed texts into po/*.po, to be translated there
make lint       # fmt --check + clippy (without the spotify-stream feature)
make rpm        # local rpmbuild into rpmbuild/ (several minutes)
make mock       # clean Fedora 45 chroot (needs the mock group)
make flatpak    # test Flatpak io.github.sobakah.Jewelcase.Devel, installed for this user
make flatpak-release  # the release Flatpak as a bundle file in _build/flatpak-release (not installed)
```

Before committing, run each and check its exit status:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --features spotify-stream -- -D warnings
make test
```

`JEWELCASE_LOG=debug` (or `trace`, `warn`) sets the log level; the log goes to the journal, with
Spotify request counts per kind (hourly and at quit). Started from the dash, its lines carry the
launcher's name (`journalctl --user | grep jewelcase::`), not `-t jewelcase`; after the update banner's
restart they go nowhere. For Soloist trouble read soloistd's log first
(`journalctl --user -t soloistd`): every song start, pause (a seek shows as one) and volume change,
to the millisecond.
`JEWELCASE_FRAME_STATS=1` logs each animation's frame rate, longest frame and painting time, and
each frame over 10 ms with its phases (also in release builds): measure before changing anything
for "it feels slow". `JEWELCASE_FRAME_DUMP=FOLDER:FROM:TO` (debug builds) saves every frame painted
from FROM to TO seconds after the window appears, at half size, to see an animation frame by frame
(it slows the frames it saves: time them without it). Headless runs render on
the real GPU; `JEWELCASE_HEADLESS_MONITOR=WxH@RATE` matches the owner's screen
(`CLAUDE.local.md`).

## Rules that must not break

- **The owner's data is read-only**: the library database in
  `~/.local/share/io.github.sobakah.Jewelcase/`, the settings, soloistd's config, the Spotify
  account. Never write to them in tests; open the database with `sqlite3 -readonly`.
- **Jewelcase never changes music files**; the companion tools do. Don't rewrite music files
  without asking. The one writer in the music folder is the pull from a NAS (the owner,
  2026-12-03, as on Jewelcase Mobile): it **only copies whole files from the NAS and moves only
  its own copies to the trash** (those in its record, and only after the user agreed); a file
  it would replace that isn't its own unchanged copy goes to the trash first (none: not
  replaced). Never another file of the music folder (CONCEPT.md §6.5).
- **Don't read or print secrets**: Spotify tokens, the gh token, the Soloist API key (soloistd's
  `config.json` holds it: read only the keys you need, e.g. `device_name`, `websocket`).
- **Tests that open windows or play audio run in `build-aux/headless.sh`** (see Testing). If
  something can only be tried on the real desktop or speakers, warn and ask first.
- **Don't touch `~/.local/share/dbus-1/services`**: the owner's real service files for cdport
  and lyrembed.
- **Keep the migration from the old name, Gatefold** (installations of Gatefold still exist):
  - `app/src/rename.rs`, on the first start: moves Gatefold's data, cache and config folders to
    the new app ID, copies its dconf settings with the `dconf` CLI while Jewelcase has none (only
    with the dconf backend), swaps a pinned dash launcher. Not in a Flatpak.
  - `app/src/spotify/keyring.rs`: copies keyring entries from the old app ID once (marker file
    `keyring-renamed-<kind>` in the data folder); a disconnect also sets the marker, so an old
    login can't come back.
  - `jewelcase.spec`: `Provides`/`Obsoletes: gatefold` and the `/usr/bin/gatefold → jewelcase`
    link, because Gatefold's updater restarts with `exec gatefold`.
  - `app/src/tools.rs` `migrate_cdimport_settings` and the `cdimport-*` schema keys, and
    `tools/src/cdport.rs` reading `~/.config/cdimport/config.json`: cdport's old name.
  - None of this goes into the README or the CHANGELOG.
- **Keep `_build/target`** between commits (it's tens of GB). Only suggest deleting it above
  ~20 GB or at a release, and ask.
- Don't propose lowering the GTK/libadwaita requirement or native packages for other
  distributions (the Flatpak is the route).

## Conventions

- Commits go directly on `main` (history is linear) and end with
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. They are authored as
  `sobakah <88095929+sobakah@users.noreply.github.com>` (the repository's git config): the
  owner's name and personal email must not appear in commits (the history was rewritten for
  that before the repository went public).
- **Change UI elements everywhere they appear**, unasked: grips, panel slides, buttons. Grep for
  the style class or widget (`.grip`, `SlideView`, `panel-close-handle`, `sheet-close-handle`) and
  bring every place in line, or say why one can't follow.
- Tooltips: common symbols (play, pause, next, volume, close, ⋮) have no tooltip, only an
  accessible label (`widgets::set_accessible_label`); less common icons keep one, with the key
  combination if there is one. Shuffle and repeat have one that names the current mode (the
  owner's choice). Tooltips use GTK's own timing (the owner had a one-second wait removed).
- **Translations** (`po/`, German complete): a commit that adds or changes a text also has its
  German. `make po` brings the texts into `po/de.po`, `make test` fails while one is missing or
  lost a placeholder or mnemonic. Never Meson's `jewelcase-update-po`: xgettext doesn't see texts
  inside Rust macros (`glib::clone!`) and would drop about 90. German as GNOME's: *Sie*, „…“,
  a no-break space before "…", *Titel* (song), *Liedtext*, *Warteschlange*, *Playlist*. Dates and
  decimal separators are translatable formats; words with two meanings get a context
  (`npgettext`).
- **The language** (`app/src/i18n.rs`, setting `language`): put into `LANGUAGE` before GTK starts,
  so a change needs a restart (`app/src/restart.rs`, which `exec`s the program in its own process:
  a Flatpak's sandbox ends with it). A new language: `po/LINGUAS`, `LANGUAGES` in `i18n.rs` and the
  schema's choices (a test compares them).
- Settings are GSettings keys in `data/io.github.sobakah.Jewelcase.gschema.xml.in`.
- **Keep what's learnt online, and cache what's slow** (the owner, 2026-12-06): anything that
  saves requests to Spotify's API or to free services (MusicBrainz, Wikidata, LRCLIB, Deezer),
  and any local cache that makes the app quicker, is worth doing unasked; suggest the larger
  ones. Answers that don't change are kept for good, misses and changing ones for a while;
  Spotify's only up to `spotify-keep-days` (default a month: its Developer Terms forbid keeping
  them indefinitely; the owner, 2026-12-10; *For Good* is the user's choice);
  each kept kind gets a row in Preferences → Online → *Kept on This Computer*
  (`app/src/storage.rs`, `CacheKind`). The list of what's kept: CONCEPT.md §9.10.
- A hidden extra, not in the README: ↑ ↑ ↓ ↓ ← → ← → B A in the main window toggles `jewel-cases`
  (album covers drawn in CD jewel cases, `widgets/cover_image.rs` `draw_case`).
- Companion tools (`app/src/tools.rs`, `tools/`): cdport and lyrembed are used over D-Bus whenever
  their `GetInfo` answers, else as programs (found in `PATH`, then `~/.local/bin`). Features are
  detected (`lyrembed romanize --help` for `--stdio`), not read from version numbers.
- **lyrembed on a server** (`lyrembed-server*` settings, the key in the keyring as
  `lyrembed-server-key`): albums in its music folder go there (`Tools::server_folder`), all else
  stays as above; romanization and aliases ask the lyrembed here first. Its TLS roots are the
  system's bundle file plus the certificates in `lyrembed-server-certificate` (ureq's
  `RootCerts::Specific`; no new crate, and the Flatpak sees only its runtime's bundle).
  The file watcher misses its writes: the library is rescanned when its run or page ends.

## Testing

- **Headless session**: `build-aux/headless.sh COMMAND` gives a headless mutter (its language is `LANG`'s:
  set `LANG=en_GB.UTF-8` for English screenshots), its own D-Bus
  session, in-memory GSettings, silent audio (`JEWELCASE_SILENT=1`), no browser, no keyring, and
  its own data in `_build/headless/` (or `$JEWELCASE_HEADLESS_STATE`). Always set
  `GSETTINGS_SCHEMA_DIR=$PWD/_build/data`.
  ```sh
  GSETTINGS_SCHEMA_DIR=$PWD/_build/data JEWELCASE_SCREENSHOT=<scratchpad>/shot.png \
      build-aux/headless.sh _build/app/jewelcase
  ```
- **Screenshot hooks** (debug builds; all in `setup_screenshot` in `app/src/window.rs`):
  `JEWELCASE_SCREENSHOT`, `_DELAY`, `_SIZE` (with `JEWELCASE_HEADLESS_MONITOR=WxH` for a taller
  screen: the mini player covers the bottom), `_SETTINGS="key=value …"`, `_PLAY=1`, `_ACTIONS`,
  `_LATE_ACTIONS`, `_TIMED_ACTIONS="8:win.x …"`, `_SCROLL="9:600"` (the open panel or page with a
  cover backdrop scrolled down 600 px over a second, at 9 s; mutter's pointer axis events don't
  reach it headless), `_RESIZE="7:900x1000 9.5:1600x1000"` (the
  window resized at those seconds; with `JEWELCASE_FRAME_DUMP` to see it frame by frame),
  `_PAGE_ACTIONS` (artist page/album panel actions after 4 s), `_ALBUM`, `_ARTIST`, `_PLAYLIST=name`, `_ADD_SONGS=text`, `_ADD_SPOTIFY=1`,
  `_FILTER_SONGS=text` (both 2 s after the playlist opens), `_PREFS=<page>`, `_SEARCH`,
  `_SPOTIFY=1` (connect), `_STREAM=1`, `_EDITS`, `_PUBLISH`, `_DEVICE`, `_IMPORT`,
  `_NEW_RELEASES=1` (the bell's feed opened 12 s in, also saved as `<name>-popover.png`; use a
  `_DELAY` of 20, a screenshot while it opens loses both; `=open` clicks its first release),
  `JEWELCASE_SCREENSHOT_UPDATE=1` (the update dialog after the check).
- The headless library scans the owner's music folder **read-only** (through `user-dirs.dirs`).
- **Real clicks headless**: mutter's `org.gnome.Mutter.RemoteDesktop` on the private bus. The
  session dies with its caller, so use one process (Python `Gio.DBus`): `CreateSession`, `Start`,
  `NotifyPointerMotionRelative(-10000,-10000)` then `(x,y)`, `NotifyPointerButton(272, true/false)`.
  Keys: `NotifyKeyboardKeysym(keysym, true/false)`; the first key after `Start` is lost (send
  Shift first). The screenshot hook renders the window only: tooltips don't show in it.
- **Spotify without the account**: debug builds talk to
  `JEWELCASE_SPOTIFY_TEST_SERVER=http://127.0.0.1:<port>` and complete the login by themselves.
  The stand-in server is a throwaway Python script in the scratchpad (not in the repo):
  `POST /api/token`, `GET /v1/me`, `/v1/search` (tracks, artists), `/v1/artists/<id>/albums`, an
  empty page for everything else. A sync against it drops Spotify playlists it doesn't list, so
  use a copy of the headless state (`JEWELCASE_HEADLESS_STATE=<scratchpad>/state`).
  `JEWELCASE_DEEZER_TEST_SERVER` does the same for Deezer's new releases (`/search/artist`,
  `/album/upc:<upc>`, `/artist/<id>/albums`, `/album/<id>`; one server can answer both). To be
  sure nothing reaches the internet (online lookups on), run the stand-in and headless.sh inside
  `unshare -rn sh -c 'ip link set lo up; …'`: only loopback exists there.
- **Soloist and soloistd**: headless runs set `JEWELCASE_SOLOISTD_CONFIG` to the state folder, so
  they never control the owner's real Soloist. Don't connect tests to the owner's soloistd.
- **Updates**: `JEWELCASE_UPDATE_TEST=<version>` pretends to be that version (and checks in
  development builds); `JEWELCASE_UPDATE_REPO=owner/name` asks a public repository instead.
- **dconf instead of memory settings** (e.g. to test settings migration): a copy of headless.sh
  without `GSETTINGS_BACKEND=memory` and with `XDG_CONFIG_HOME=<scratchpad>/config`; read the
  result with `XDG_CONFIG_HOME=… dconf dump /io/github/sobakah/`.
- **Companion tools over D-Bus**: a private service file in the headless state's
  `data/dbus-1/services/` with `Exec=/usr/bin/env XDG_CONFIG_HOME=<scratch>/config … --dbus`.
  lyrembed falls back to writing real files when a lyrics search is outside its music folder: use
  a scratch music folder and `lyrembed-path='/nonexistent/…'`. Afterwards remove the service files
  and stray processes (by PID).
- **lyrembed on a server, end to end**: lyrembed's server mode (`run.py --listen 127.0.0.1:PORT
  --root <scratch music> --allow-host localhost:PORT`, `LYREMBED_PASSWORD_FILE`,
  `LYREMBED_API_KEYS_FILE`) and headless.sh together inside `unshare -rn` (its lyrics search can't
  reach the internet; `set -m` in the script, or the background lyrembed ignores SIGINT), with
  `XDG_CONFIG_HOME` holding a `user-dirs.dirs` whose music folder is the scratch one,
  `lyrembed-path='/nonexistent/…'`, and the key in the headless state's
  `data/io.github.sobakah.Jewelcase.Devel/logins.json` (`{"lyrembed-server-key": "…"}`: the file
  store is read even with `JEWELCASE_NO_KEYRING`). For HTTPS, Caddy's binary (from the
  `caddy:2` image) in the same namespace with `tls internal` and `skip_install_trust`.
- **The pull from a NAS, end to end**: `rclone serve webdav <scratch> --addr 127.0.0.1:8447
  --user … --pass … --dir-cache-time 1s --config /dev/null` and headless.sh together inside
  `unshare -rn` (`set -m`), with `JEWELCASE_HEADLESS_STATE=<scratch>/state`, the password in its
  `logins.json` (`{"nas-password": "…"}`), and `_SETTINGS="library-folders=['<scratch>/music']
  nas-address='http://127.0.0.1:8447' nas-user='…'"` (http only in debug builds);
  `_TIMED_ACTIONS="3:app.nas-pull"` (or `app.nas-check`, `app.nas-pull-stop`; `--bwlimit 4M`
  on rclone to stop one midway). The puller logs a resume at debug level. GIO won't trash on
  `/tmp` ("system internal mounts"): for *Move to Trash* put the music folder and state under
  `_build/`, where the trash is the state's own `data/Trash`.
- Things headless can't show: alternating frames from real input. For "doubled"/flicker reports,
  ask for a photo of the screen; never put a drag gesture on a widget that moves with the drag.

## Releasing

**Offer a code review at every release** (the owner, 2026-12-11): when a release is coming
(asked for, or suggested because changes have gathered), offer the owner a review of what
changed since the last release's tag; it runs when the owner says so, and its fixes go in
before the release commit.

1. Raise the version in `Cargo.toml` (workspace), `meson.build` and `jewelcase.spec`; run
   `cargo update --workspace` (only the workspace crates may change in `Cargo.lock`).
2. `CHANGELOG.md`: `## [Unreleased]` becomes `## [X.Y.Z] — YYYY-MM-DD` (the link list at the end
   gets the new version). Say whether the database changes and whether the previous version still
   opens it. Add a `<release>` to the metainfo and an entry to the spec's `%changelog`.
3. `cargo fmt --all --check`, clippy, `make test`, and a local `make rpm` when packaging changed
   (`dnf install --assumeno <rpm>` shows what dnf would do, without root). Remove the local test
   RPMs afterwards.
4. Commit `Jewelcase X.Y.Z: <what it brings>`, `git tag -a X.Y.Z -m "Jewelcase X.Y.Z"`, push
   `main` and the tag.
5. The tag starts `.github/workflows/rpm.yml` (plain version tags only; it checks the tag against
   `meson.build`): it builds the RPMs in a clean Fedora 45 container (20–30 min) and the release
   Flatpak bundle (`make flatpak-release` in a privileged one), and creates a **draft** release
   titled "Jewelcase X.Y.Z" with both and the version's CHANGELOG section as notes (a
   pre-release only for tags with "-"). Check it (`gh release view X.Y.Z`, download the RPM and
   inspect it), then publish it with `gh release edit X.Y.Z --draft=false --latest`. Don't also
   create the release by hand: that leaves a duplicate draft.
6. Installed copies find the release through their update banner (`app/src/updates.rs`: GitHub
   releases via `gh api` or HTTPS, tags with or without `v`, any `*.x86_64.rpm` asset, installed
   with `pkexec dnf install`, restarted with `exec jewelcase`). The release Flatpak's banner names
   the release's `.flatpak` asset instead (no *Install*: a bundle has no repository and the
   sandbox can't install). The banner is off in development builds and the test Flatpak.
7. Before a *public* release (Flathub, public repository): check the icon and texts for anything
   borrowed.

## Gotchas

- Without a host `flatpak-builder`, `make flatpak` uses the Flathub app `org.flatpak.Builder`; its
  warning "Unknown bus method ReloadConfig" at the end is harmless (its sandboxed D-Bus may only
  talk to `org.freedesktop.Flatpak`).
- Flatpak's icon check recognizes an SVG by `<svg` near the file's start: nothing long (a comment)
  may come before the `<svg>` element. `make test` checks the app icons
  (release, `.Devel` with GNOME's construction stripes, symbolic).
- Rendering SVGs for review: Python with `gi` `Rsvg` 2.0 and cairo works. Compare app icons against
  `/usr/share/icons/hicolor/scalable/apps/org.gnome.*.svg` at 64 px.
- GitHub redirects `sobakah/gatefold` to `sobakah/jewelcase`, also for the API, so old installs
  find new releases.
- Logs of Gatefold builds are under `journalctl --user -t gatefold`.
- soloistd's `device_name` is the owner's config; don't change it unasked.
- **Never edit a migration** (`core/src/db/0NN_*.sql`) once a build has run it, development builds
  and the test Flatpak included: add a new one. 029 was edited the day it was written, and a
  Flatpak database stayed without `new_release.seen` until 030 refused it;
  `release_seen_column` in `core/src/db.rs` repairs such databases.
- R128 gain tags are ignored when ReplayGain tags exist (some cyanrip rips have R128 tags 10 dB
  too high). Some M4A files stop decoding partway in plain GStreamer too: check with
  `gst-launch-1.0` before calling it a Jewelcase bug.
- **Spotify Web API**: the owner's own client ID (Preferences → Spotify has the steps; redirect URI
  `http://127.0.0.1:8974/callback`). Development Mode refuses followed playlists' items (403).
- **Spotify's allowance for artist requests is the account's, not the client ID's**: the test
  Flatpak and the installed app (two client IDs) were blocked until the same second, 24 h after
  the first artist request, after about 95 requests (29 discographies, 10 releases a request).
  So an artist page reads only the first page of releases (`artist_albums_start`; Show All reads
  the rest, `Ask` in `app/src/spotify/library.rs`); don't go back to reading all of them on open.
  Discographies are kept a week (`DISCOGRAPHY_AGE_S`); the two builds don't share them. When the
  owner reports a block: read the journal (request counts per kind, hourly and at quit, and with
  the block) and the `spotify_discography_read` times in both read-only databases (the test
  Flatpak's is under `~/.var/app/io.github.sobakah.Jewelcase.Devel/data/`).
- **Streaming through Spotify Soloist** (default): Jewelcase attaches to soloistd's Soloist
  (address from `websocket` in `~/.config/soloistd/config.json`), else to a running Soloist, else
  starts one itself with the key from the keyring. **Spotify gives one Soloist API key per
  account**: the installed app's soloistd and the test Flatpak share it. Preferences → Spotify →
  Streaming has step lists for setting it up, with or without soloistd
  (`app/src/spotify/streaming_guide.rs`).
- The test Flatpak reads soloistd's config (`--filesystem=xdg-config/soloistd:ro`) and uses the
  same Soloist as the installed app; it falls back to running soloistd's downloaded Soloist itself
  (`xdg-data/soloistd/bin:ro`). Both apps then control one Spotify device: whichever plays last
  has it.
- librespot (`stream` crate) is the unofficial alternative; Spotify refuses its audio keys on some
  accounts (librespot issue #1649). `Cargo.lock` pins vergen 9.0.6 for librespot-core's build
  script.
- Jewelcase only asks LRCLIB for lyrics of Spotify songs while the lyrics are on screen.
- **The album, artist and playlist grids** (`widgets/sectioned_grid.rs`) change their rows in place when
  the columns change (also a row whose items stayed: its tiles take the new columns' places):
  new list items would make the list view build every row and tile anew
  (11 ms of a panel's first frame). Their tiles glide to the new places (`widgets/grid_reflow.rs`)
  while the rows are already laid out for the new columns; only the drawing moves.
  GTK's list view keeps up to 200 rows built, most off screen and never allocated: a row
  that isn't near the screen *waits* (no tiles, a row's height) and fills itself in its own
  `size_allocate`, in the same frame (1,200 tiles cost 100 ms of a big library's first frame).
  Don't place rows by index further down: the list guesses heights of rows it never measured.
- **Panel widths** are worked out in each layout of `SlideView` (`set_width_rule`, rules in
  `panel_resizer.rs`), also whether a panel goes over what it covers: no breakpoints or idles
  for them, which lag a frame behind the window. The owner's order as the window narrows: the
  grid down to two columns, then the page and its album at the same rate, then the page (album
  beside its content) over the grid, then the album over the page, the whole window wide. **What
  was opened last stays in sight longest** (the owner's rule): no panel closes or goes out of
  sight for want of room; album and playlist panels lie over their grid, window-wide (CONCEPT.md
  §4.1). The artist page's sections go down to one column (`min_children_per_line(1)`): with
  the current count as minimum, the page's minimum width followed its columns and an album
  stayed over the page; with two, a page as narrow as the window was cut off. `ArtistPage::size_allocate` allocates its child itself
  (`adw::Bin`'s parent allocate doesn't: the page drew empty).
- **Nothing may ask for more width than the window has**: `AdwApplicationWindow` with breakpoints
  doesn't stop at its content's minimum, it clips the right side (header buttons, player, panels).
  Widths that depend on the content (the header's view switcher: `FitBin`; the mini player's full
  bar; the full player with a pane open: `PlayerView::choose_width`) adapt in their own layout,
  not by a breakpoint in sp. The full player counts while closed (it's in the bottom sheet). To
  check: measure the window's content (`window.content().measure(Horizontal)`) against
  `window.width()` at several widths, with the player's panes open (`win.toggle-queue`: settings
  set by the screenshot hook come after the player read them).
- **`adw::Bin` subclasses with their own `measure`/`size_allocate`** must
  `set_layout_manager(None)` in `constructed` and allocate the child themselves: with the bin's
  layout manager, GTK calls neither (the mini player's measure was ignored; `parent_size_allocate`
  left the artist page empty).
- **A playlist's songs are a `GtkListView`, not a boxed `GtkListBox`**: a list box restyles all
  its rows whenever the hovered row changes (3000 songs scrolled at 20–40 fps; split into
  smaller list boxes too), and builds every row up front. The panel's top is the list's first
  row, the boxed list's card is drawn behind the rows by `widgets/list_card.rs`, and the rows'
  content carries the separators, corners and hover tint. In `bind`, never take the list
  view's own row widget (`item.child().parent()`): it may not be in the list yet, and holding
  it then ends it (GTK criticals, a double borrow).

## Open items

- 1.0.0 released 2026-12-06 (the owner asked), with Jewelcase Mobile 1.0.0; the pre-releases
  before it stay on GitHub as an archive and aren't mentioned in the repository.
- The pull from the NAS (CONCEPT.md §6.5, 2026-12-03, the owner asked): the owner pulled from
  the mounted share (test Flatpak) and over WebDAV from the real NAS (2026-12-11). The desktop logs in as its own user, which the owner added to
  nas-services' `secrets/webdav_htpasswd` and its `docs/jewelcase.md` (2026-12-03). A pulled
  copy changed here stays until the NAS's file changes (`nas/src/plan.rs`), the phone's rule.
- Syncing with a device is opt-in (2026-11-26, the owner asked, with Jewelcase Mobile 707a75e;
  `sync-on-devices`; once, `sync-opt-in` keeps the devices known and not turned off). The owner
  checked the sync with the phone after updating (2026-12-11).
- The shuffle spreads an artist's songs and albums out (2026-11-26, the owner asked, after
  Jewelcase Mobile d97f2bf) (`core/src/spread.rs`, CONCEPT.md §7). The owner tried it in
  the running app (2026-12-11). Jewelcase Mobile has the same algorithm in Kotlin
  (`playback/SpreadShuffle.kt`): change both together.
- The artist page has two ↻ icons with different jobs ("Look Up Again" for the artist's
  information at the top, "Ask Spotify Again" for the releases); the owner chose to leave it for
  now.
- Not verified: two Soloists running on one API key at the same time; Soloist's WebSocket with two
  connected apps at once.
- Jewelcase Mobile copies code from here (tags, grouping, titles and artists, matching,
  lyrics, the statistics' ranking; its `rust/UPSTREAM.md` lists them). It stays copied, no
  shared crate (the owner, 2026-11-23): a bug fixed in that code here is worth fixing there
  too.
- Known issues left from the code reviews: CONCEPT.md §13 "Known issues". Roadmap and optional
  features: CONCEPT.md §13; open questions: §14.
