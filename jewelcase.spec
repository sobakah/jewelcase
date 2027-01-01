# Local RPM for Fedora 45 (CONCEPT.md §12). Build with `make rpm` or `make mock`.
#
# rpmbuild --with spotify_stream enables librespot streaming (CONCEPT.md §9.4).
%bcond spotify_stream 0

%global app_id io.github.sobakah.Jewelcase

Name:           jewelcase
Version:        1.5.2
Release:        1%{?dist}
Summary:        Album-focused local music player

# Jewelcase's own code is GPL-3.0-or-later; bliss-audio (smart shuffle) is
# GPL-3.0-only, so the built program is GPL-3.0-only. The vendored crates'
# licenses are listed in LICENSE.dependencies; add them here before
# publishing this anywhere. The bundled Adwaita icons are
# LGPL-3.0-only OR CC-BY-SA-3.0 (data/resources/icons/README.md).
License:        GPL-3.0-only AND (LGPL-3.0-only OR CC-BY-SA-3.0)
URL:            https://github.com/sobakah/jewelcase
# Gatefold is Jewelcase's old name: this package replaces it (Jewelcase
# moves Gatefold's library and settings over on its first start).
Provides:       gatefold = %{version}-%{release}
Obsoletes:      gatefold < %{version}-%{release}
Source0:        %{name}-%{version}.tar.xz
# Rust dependencies: `cargo vendor` output, created by `make tarballs`.
Source1:        %{name}-%{version}-vendor.tar.xz

ExclusiveArch:  %{rust_arches}

BuildRequires:  cargo-rpm-macros >= 26
BuildRequires:  rust >= 1.95
BuildRequires:  cargo
BuildRequires:  meson >= 1.4
BuildRequires:  blueprint-compiler
BuildRequires:  pkgconfig(gtk4) >= 4.24
BuildRequires:  pkgconfig(libadwaita-1) >= 1.10
BuildRequires:  pkgconfig(gstreamer-1.0) >= 1.28
BuildRequires:  pkgconfig(gstreamer-app-1.0) >= 1.28
BuildRequires:  pkgconfig(sqlite3)
# glycin (sandboxed cover decoding) links these.
BuildRequires:  pkgconfig(fontconfig)
BuildRequires:  pkgconfig(libseccomp)
BuildRequires:  /usr/bin/glib-compile-resources
BuildRequires:  /usr/bin/glib-compile-schemas
BuildRequires:  /usr/bin/xmllint
BuildRequires:  gettext
BuildRequires:  desktop-file-utils
BuildRequires:  /usr/bin/appstreamcli

# Playback (CONCEPT.md §12): playbin3, FLAC and ReplayGain, AAC/ALAC in M4A.
Requires:       gstreamer1-plugins-base
Requires:       gstreamer1-plugins-good
Requires:       gstreamer1-plugin-libav
# Song analysis (smart shuffle, crossfade, loudness): bpmdetect (soundtouch).
Requires:       gstreamer1-plugins-bad-free
# Cover decoding in glycin's sandbox.
Requires:       glycin-loaders
Requires:       bubblewrap
Recommends:     gstreamer1-plugins-ugly-free
# Ear Tag, a tag editor that can be chosen, is a Flatpak (CONCEPT.md §10.3).
Recommends:     flatpak

%description
Jewelcase is a local-first music player for people who listen to albums,
follow artists and curate playlists. Cover art is the main way around the
library; lyrics, the queue and details open when you want them.

%prep
%autosetup -p1 -a1
%cargo_prep -v vendor

%build
%meson -Dprofile=default -Dspotify_stream=%{?with_spotify_stream:true}%{!?with_spotify_stream:false}
%meson_build
%if %{with spotify_stream}
%{cargo_license_summary -f spotify-stream}
%{cargo_license -f spotify-stream} > LICENSE.dependencies
%else
%{cargo_license_summary}
%{cargo_license} > LICENSE.dependencies
%endif
%{cargo_vendor_manifest}

%install
%meson_install
# Gatefold's updater restarts it as `gatefold` after installing an update;
# that start opens Jewelcase.
ln -s %{name} %{buildroot}%{_bindir}/gatefold
%find_lang %{name}

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/%{app_id}.desktop
appstreamcli validate --no-net %{buildroot}%{_metainfodir}/%{app_id}.metainfo.xml
%meson_test

%files -f %{name}.lang
%license LICENSE LICENSE.dependencies cargo-vendor.txt
%doc README.md
%{_bindir}/%{name}
%{_bindir}/gatefold
%{_datadir}/applications/%{app_id}.desktop
%{_metainfodir}/%{app_id}.metainfo.xml
%{_datadir}/glib-2.0/schemas/%{app_id}.gschema.xml
%{_datadir}/icons/hicolor/scalable/apps/%{app_id}.svg
%{_datadir}/icons/hicolor/symbolic/apps/%{app_id}-symbolic.svg

%changelog
* Fri Jan 01 2027 sobakah - 1.5.2-1
- Artists with a comma in their name count as one, songs land in the right place
  in Spotify playlists

* Mon Dec 28 2026 sobakah - 1.5.1-1
- Covers of Spotify songs in the player, Recently Played keeps its place, Liked
  Songs changed in their panel

* Sun Dec 27 2026 sobakah - 1.5.0-1
- Folders left out of the pull from a NAS, more popular songs, Liked Songs in
  Add to Playlist, the volume back behind its button, many fixes

* Wed Dec 16 2026 sobakah - 1.4.2-1
- The volume always in sight in the player; updates offered again where gh can write

* Sun Dec 13 2026 sobakah - 1.4.1-1
- Restart Now, plays of songs that came back, lengths of the phone's Spotify songs

* Sun Dec 13 2026 sobakah - 1.4.0-1
- German translation, pictures in the listening statistics, shorter Preferences texts

* Fri Dec 11 2026 sobakah - 1.3.0-1
- Albums, artists and playlists as a list, a dot for songs in a playlist

* Thu Dec 10 2026 sobakah - 1.2.0-1
- Spotify's Liked Songs, Mandarin or Cantonese per song, a faster start

* Mon Dec 07 2026 sobakah - 1.1.0-1
- Cantonese lyrics romanized in Jyutping

* Sun Dec 06 2026 sobakah - 1.0.0-1
- The first release
