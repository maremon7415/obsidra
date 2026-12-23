#!/bin/sh
# Builds dist/*.deb, *.rpm and *.tar.gz inside packaging/Dockerfile. Run from the repository root:
#   docker build -t obsidra-build packaging
#   docker run --rm -u "$(id -u):$(id -g)" -e HOME=/tmp -v "$PWD:/src" obsidra-build packaging/build.sh
set -eu
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m)
case $arch in x86_64) deb=amd64 ;; aarch64) deb=arm64 ;; *) deb=$arch ;; esac
export CARGO_TARGET_DIR=target/dist
cargo build --release --locked -p obsidra -p obsidra-admin
export OBSIDRA_BIN=$CARGO_TARGET_DIR/release/obsidra
rm -rf dist && mkdir -p dist
work=$(mktemp -d)
summary='Super fast, beautiful file manager'

root=$work/deb
OBSIDRA_PREFIX=/usr packaging/install.sh "$root/usr"
mkdir -p "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<C
Package: obsidra
Version: $version
Architecture: $deb
Maintainer: maremon7415 <maremon7415@users.noreply.github.com>
Section: utils
Priority: optional
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: libgtk-4-1 (>= 4.14), libadwaita-1-0 (>= 1.5), adwaita-icon-theme, libc6 (>= 2.39)
Recommends: pkexec, acl, bubblewrap, gvfs, gvfs-backends, gstreamer1.0-plugins-good, gstreamer1.0-libav, poppler-utils, ffmpegthumbnailer
Suggests: git, libarchive-tools, xdg-desktop-portal
Description: $summary
 Tabs, split view, archives as folders, instant search, undo and quick look.
C
dpkg-deb --root-owner-group --build "$root" "dist/obsidra_${version}_$deb.deb"

root=$work/tar/obsidra-$version-$arch
OBSIDRA_PREFIX=/usr/local packaging/install.sh "$root"
tar -C "$work/tar" --owner=0 --group=0 -czf "dist/obsidra-$version-$arch.tar.gz" "obsidra-$version-$arch"

OBSIDRA_PREFIX=/usr packaging/install.sh "$work/rpmroot/usr"
cat > "$work/obsidra.spec" <<C
Name: obsidra
Version: $version
Release: 1
Summary: $summary
License: MIT
URL: https://github.com/maremon7415/obsidra
AutoReqProv: no
Requires: gtk4 >= 4.14, libadwaita >= 1.5, adwaita-icon-theme
Recommends: polkit, acl, bubblewrap, gvfs, poppler-utils, ffmpegthumbnailer
%description
Tabs, split view, archives as folders, instant search, undo and quick look.
%install
cp -a $work/rpmroot/. %{buildroot}/
%files
/usr/bin/obsidra
%dir /usr/lib/obsidra
%attr(755,root,root) /usr/lib/obsidra/obsidra-admin
%attr(644,root,root) /usr/share/polkit-1/actions/io.github.maremon7415.Obsidra.policy
/usr/share/applications/*
/usr/share/metainfo/*
/usr/share/icons/hicolor/*/apps/*
/usr/share/licenses/obsidra
/usr/share/dbus-1/services/*
/usr/share/xdg-desktop-portal/portals/obsidra.portal
/usr/share/krunner/dbusplugins/*
/usr/share/gnome-shell/search-providers/*
C
rpmbuild -bb --quiet --define "_topdir $work/rpm" --define "_rpmdir $PWD/dist" --define '_rpmfilename %{NAME}-%{VERSION}.%{ARCH}.rpm' "$work/obsidra.spec"
rm -rf "$work"
ls -lh dist
