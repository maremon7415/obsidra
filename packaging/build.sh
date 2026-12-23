#!/bin/sh
# Builds dist/*.deb, *.rpm, *.tar.gz and *.AppImage in one go, inside the oldest system Obsidra supports. Needs docker.
#   packaging/build.sh
# DOCKER_ARGS adds to the call of docker, for example "--cpuset-cpus 0-3".
# The two images are made the first time; "docker rmi obsidra-appimage obsidra-build" makes them new the next time.
set -eu
cd "$(dirname "$0")/.."

# The part of an AppImage that mounts the rest, from https://github.com/AppImage/type2-runtime/releases/tag/20251108
case $(uname -m) in
x86_64) runtime_sum=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d ;;
aarch64) runtime_sum=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444 ;;
*) runtime_sum= ;;
esac
runtime=target/appimage-runtime-20251108-$(uname -m)

if [ "${1:-}" != --inside ]; then
    docker image inspect obsidra-build >/dev/null 2>&1 || docker build -t obsidra-build packaging
    docker build -q -t obsidra-appimage packaging/appimage
    mkdir -p target
    if [ -n "$runtime_sum" ] && ! echo "$runtime_sum  $runtime" | sha256sum -c --status 2>/dev/null; then
        curl -fsSL -o "$runtime" "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$(uname -m)"
        echo "$runtime_sum  $runtime" | sha256sum -c
    fi
    # What cargo has fetched already need not come over the network again.
    crates=${CARGO_HOME:-$HOME/.cargo}/registry
    mkdir -p "$crates"
    exec docker run --rm --cpus 4 --memory 6g ${DOCKER_ARGS:-} -u "$(id -u):$(id -g)" -e HOME=/tmp -e CARGO_BUILD_JOBS=4 \
        -v "$crates:/opt/cargo/registry" -v "$PWD:/src" obsidra-appimage nice -n 19 packaging/build.sh --inside
fi

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m)
case $arch in x86_64) deb=amd64 ;; aarch64) deb=arm64 ;; *) deb=$arch ;; esac
export CARGO_TARGET_DIR=target/dist
# A tenth smaller, for twice the time: worth it only for what is given away.
export CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
cargo build --release --locked -p obsidra -p obsidra-admin
export OBSIDRA_BIN=$CARGO_TARGET_DIR/release/obsidra
rm -rf dist && mkdir -p dist
work=$(mktemp -d)
summary='Super fast, beautiful file manager'
about='Tabs, split view, archives as folders, instant search, undo, quick look, and windows to read, edit and play files.'

root=$work/deb
OBSIDRA_PREFIX=/usr packaging/install.sh "$root/usr"
mkdir -p "$root/DEBIAN" "$work/debian"
echo 'Source: obsidra' > "$work/debian/control"
# The libraries the program is linked with, and how old they may be.
libraries=$(cd "$work" && dpkg-shlibdeps -O "$root/usr/bin/obsidra" "$root/usr/lib/obsidra/obsidra-admin" 2>/dev/null | sed -n 's/^shlibs:Depends=//p')
cat > "$root/DEBIAN/control" <<C
Package: obsidra
Version: $version
Architecture: $deb
Maintainer: maremon7415 <maremon7415@users.noreply.github.com>
Section: utils
Priority: optional
Homepage: https://github.com/maremon7415/obsidra
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: $libraries, libgtk-4-1 (>= 4.14), libadwaita-1-0 (>= 1.5), librsvg2-common, libgles2, adwaita-icon-theme, shared-mime-info
Recommends: glycin-loaders, pkexec, acl, bubblewrap, gvfs, gvfs-backends, gvfs-fuse, udisks2, libvte-2.91-gtk4-0, libsqlite3-0, libgtk-4-media-gstreamer, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, gstreamer1.0-plugins-bad, gstreamer1.0-libav, webp-pixbuf-loader, heif-gdk-pixbuf, poppler-utils, ffmpegthumbnailer, libarchive-tools, xdg-utils
Suggests: git, rclone, fuse3, avahi-daemon, samba, djvulibre-bin, ghostscript, mupdf-tools, imagemagick, ffmpeg, libreoffice, libjpeg-turbo-progs, xdg-desktop-portal
Description: $summary
 $about
C
dpkg-deb --root-owner-group --build "$root" "dist/obsidra_${version}_$deb.deb"

root=$work/tar/obsidra-$version-$arch
OBSIDRA_PREFIX=/usr/local packaging/install.sh "$root"
tar -C "$work/tar" --owner=0 --group=0 -czf "dist/obsidra-$version-$arch.tar.gz" "obsidra-$version-$arch"

root=$work/rpmroot
OBSIDRA_PREFIX=/usr packaging/install.sh "$root/usr"
# Fedora and openSUSE name some packages differently. A name that a system does not know is skipped, as long as it is only recommended.
cat > "$work/obsidra.spec" <<C
Name: obsidra
Version: $version
Release: 1
Summary: $summary
License: MIT
URL: https://github.com/maremon7415/obsidra
AutoProv: no
Requires: (gtk4 >= 4.14 or libgtk-4-1 >= 4.14), (libadwaita >= 1.5 or libadwaita-1-0 >= 1.5), (librsvg2 or gdk-pixbuf-loader-rsvg), adwaita-icon-theme, shared-mime-info
# Newer systems read every picture through this, and their library does not ask for it.
# GTK ends the program when this one is missing, and does not ask for it either.
Requires: libGLESv2.so.2()(64bit)
Requires: (glycin-loaders if (libglycin-2-0 or glycin-libs))
Recommends: polkit, acl, bubblewrap, gvfs, gvfs-fuse, gvfs-smb, gvfs-mtp, gvfs-backends, udisks2, ffmpegthumbnailer, bsdtar, xdg-utils
Recommends: libvte-2.91-gtk4.so.0()(64bit), libsqlite3.so.0()(64bit), gstreamer1-plugins-good, gstreamer1-plugins-bad-free, gstreamer1-plugin-libav, webp-pixbuf-loader, poppler-utils
Recommends: gstreamer-plugins-base, gstreamer-plugins-good, gstreamer-plugins-bad, gstreamer-plugins-libav, gdk-pixbuf-loader-libheif, gdk-pixbuf-loader-jxl, poppler-tools
Suggests: git, rclone, fuse3, avahi, samba, djvulibre, ghostscript, mupdf, ImageMagick, ffmpeg, ffmpeg-free, libreoffice, libjpeg-turbo, libjpeg-turbo-utils, xdg-desktop-portal
%description
$about
%install
cp -a $root/. %{buildroot}/
%files
%dir /usr/lib/obsidra
%dir /usr/share/licenses/obsidra
$(find "$root" -type f ! -name obsidra.1 | sed "s|^$root||" | sort)
/usr/share/man/man1/obsidra.1*
C
rpmbuild -bb --quiet --define "_topdir $work/rpm" --define "_rpmdir $PWD/dist" --define '_rpmfilename %{NAME}-%{VERSION}.%{ARCH}.rpm' "$work/obsidra.spec"
rm -rf "$work"

if [ -n "$runtime_sum" ]; then
    packaging/appimage/make.sh "$OBSIDRA_BIN" "$runtime" "dist/Obsidra-$version-$arch.AppImage"
fi
packaging/check.sh
ls -lh dist
