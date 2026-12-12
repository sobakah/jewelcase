# Development shortcuts. The real build is Meson + Cargo (see README.md).

BUILDDIR ?= _build
RPMDIR   := $(CURDIR)/rpmbuild
MOCK_CHROOT ?= fedora-45-x86_64
VERSION  := $(shell sed -n "s/^  version: '\(.*\)',$$/\1/p" meson.build)
NAME     := jewelcase

.PHONY: all build run test lint fmt po tarballs srpm rpm mock flatpak flatpak-bundle flatpak-release clean

all: build

$(BUILDDIR)/build.ninja:
	meson setup $(BUILDDIR) -Dprofile=development -Dspotify_stream=true

build: $(BUILDDIR)/build.ninja
	meson compile -C $(BUILDDIR)

# Runs the development build uninstalled, with its schema and translations
# from the build dir.
run: build
	GSETTINGS_SCHEMA_DIR=$(BUILDDIR)/data JEWELCASE_LOCALEDIR=$(BUILDDIR)/po \
	    $(BUILDDIR)/app/$(NAME)

test: build
	meson test -C $(BUILDDIR) --print-errorlogs

lint:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings

fmt:
	cargo fmt --all

# Brings po/*.po up to date with the texts in the source.
po:
	build-aux/translations.py

Cargo.lock:
	cargo generate-lockfile

# Source tarball (working tree) + vendored Rust dependencies, for rpmbuild.
tarballs: Cargo.lock
	mkdir -p $(RPMDIR)/SOURCES
	tar --exclude-vcs --exclude=./$(BUILDDIR) --exclude=./target --exclude=./vendor \
	    --exclude=./rpmbuild --exclude=./.cargo \
	    --transform 's,^\.,$(NAME)-$(VERSION),' \
	    -cJf $(RPMDIR)/SOURCES/$(NAME)-$(VERSION).tar.xz .
	rm -rf vendor
	cargo vendor --locked --versioned-dirs vendor > /dev/null
	tar -cJf $(RPMDIR)/SOURCES/$(NAME)-$(VERSION)-vendor.tar.xz vendor
	rm -rf vendor

srpm: tarballs
	rpmbuild -bs --define '_topdir $(RPMDIR)' $(NAME).spec

# Quick build on this machine (needs the BuildRequires installed).
rpm: tarballs
	rpmbuild -ba --define '_topdir $(RPMDIR)' $(NAME).spec

# Clean build in a fresh Fedora 45 chroot; catches missing BuildRequires.
mock: srpm
	mock -r $(MOCK_CHROOT) --resultdir $(RPMDIR)/mock \
	    --rebuild $$(ls -t $(RPMDIR)/SRPMS/$(NAME)-$(VERSION)-*.src.rpm | head -n1)

# A test Flatpak of the working tree (build-aux/flatpak/README.md):
# built and installed for this user as io.github.sobakah.Jewelcase.Devel.
# Uses flatpak-builder if installed, else the Flathub app org.flatpak.Builder.
FLATPAK_BUILDER ?= $(shell command -v flatpak-builder 2>/dev/null || echo flatpak run org.flatpak.Builder)
FLATPAK_MANIFEST := build-aux/flatpak/io.github.sobakah.Jewelcase.Devel.yml
FLATPAK_DIR := $(BUILDDIR)/flatpak

# The build has no .git: the commit for the version goes in a file
# (meson.build reads it as .vcs-revision).
flatpak:
	mkdir -p $(FLATPAK_DIR)
	git describe --always --dirty --exclude='*' > $(FLATPAK_DIR)/vcs-revision
	$(FLATPAK_BUILDER) --user --install --force-clean \
	    --install-deps-from=flathub \
	    --state-dir=$(FLATPAK_DIR)/state --repo=$(FLATPAK_DIR)/repo \
	    $(FLATPAK_DIR)/build $(FLATPAK_MANIFEST)

# A single file to install elsewhere: flatpak install --user jewelcase-devel.flatpak
flatpak-bundle: flatpak
	flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
	    $(FLATPAK_DIR)/repo $(FLATPAK_DIR)/jewelcase-devel.flatpak io.github.sobakah.Jewelcase.Devel

# The release Flatpak as one file, for image-based systems (README.md):
# $(BUILDDIR)/flatpak-release/jewelcase-VERSION.flatpak. Built, not installed.
FLATPAK_RELEASE_DIR := $(BUILDDIR)/flatpak-release
flatpak-release:
	mkdir -p $(FLATPAK_RELEASE_DIR)
	$(FLATPAK_BUILDER) --user --force-clean \
	    --install-deps-from=flathub \
	    --state-dir=$(FLATPAK_RELEASE_DIR)/state --repo=$(FLATPAK_RELEASE_DIR)/repo \
	    $(FLATPAK_RELEASE_DIR)/build build-aux/flatpak/io.github.sobakah.Jewelcase.yml
	flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
	    $(FLATPAK_RELEASE_DIR)/repo $(FLATPAK_RELEASE_DIR)/$(NAME)-$(VERSION).flatpak io.github.sobakah.Jewelcase

clean:
	rm -rf $(BUILDDIR) target vendor $(RPMDIR)
