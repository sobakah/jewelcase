# Flatpaks

| Manifest | What | Build with |
|---|---|---|
| `io.github.sobakah.Jewelcase.yml` | the **release Flatpak**, attached to each release as a bundle | `make flatpak-release` |
| `io.github.sobakah.Jewelcase.Devel.yml` | the **test Flatpak** of the working tree, with data of its own | `make flatpak` |

They differ in the app ID, the MPRIS name and updates: the release Flatpak names the next release's bundle, the test Flatpak doesn't look for updates.

## Test Flatpak

Needs `flatpak-builder`, or the Flathub app `org.flatpak.Builder`:

```sh
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user flathub org.flatpak.Builder   # if flatpak-builder isn't installed
make flatpak                                         # build and install for this user
flatpak run io.github.sobakah.Jewelcase.Devel
```

- The first build takes several minutes and fetches the GNOME SDK and the Rust extension. Build files are in `_build/flatpak`.
- `make flatpak-bundle` also writes `_build/flatpak/jewelcase-devel.flatpak`, for another computer.
- To remove it: `flatpak uninstall --user io.github.sobakah.Jewelcase.Devel`. With `--delete-data`, its library database, settings and login go too.

## Release Flatpak

`make flatpak-release` writes `_build/flatpak-release/jewelcase-VERSION.flatpak` and doesn't install it. To try it apart from your own Flatpaks, give it an installation and a home of its own:

```sh
export FLATPAK_USER_DIR=/tmp/fp-user
flatpak --user remote-add --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak --user install -y _build/flatpak-release/jewelcase-*.flatpak
HOME=/tmp/fp-home build-aux/headless.sh flatpak run --env=GSETTINGS_BACKEND=memory \
  --env=JEWELCASE_SILENT=1 --env=JEWELCASE_NO_KEYRING=1 --env=JEWELCASE_NO_BROWSER=1 \
  --env=GDK_DEBUG=no-portals io.github.sobakah.Jewelcase
```

The test Flatpak runs unseen and silent the same way, without the `HOME`: set `FLATPAK_USER_DIR=$HOME/.local/share/flatpak` and change the app ID. Flatpak ignores the test session's data folder, so such a run uses the test Flatpak's own database in `~/.var/app/`.

## What works differently in a Flatpak

- **Folders.** The music folder can be written, for the pull from a NAS. Any other folder comes through the folder chooser, as `/run/flatpak/doc/…`; cdport and lyrembed are given the real path (`host_path` in `tools.rs`).
- **The app icon's disc** is written to the host's `~/.local/share/icons`, where the dash finds it.
- **Spotify logins** are kept through the secret portal. On desktops without one, they are in a file only the user can read.
- **cdport and lyrembed** are reached only through their D-Bus services on the host. Preferences → Integrations has the steps.
- **Ear Tag** and other editors can't be started from the sandbox.
- **soloistd** can't be controlled from the sandbox. Its Soloist is used when its setting *Control by Jewelcase* is on. If soloistd isn't running, the Flatpak starts the Soloist that soloistd downloaded, with the API key from its own Preferences.
- **One Spotify device.** The installed app and the test Flatpak share soloistd's Soloist, and whichever plays last has it. Test one at a time.

Why it isn't on Flathub: [CONCEPT.md](../../CONCEPT.md) §13.
