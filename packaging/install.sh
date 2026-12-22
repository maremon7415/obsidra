#!/bin/sh
# Copies a built Obsidra into a prefix: packaging/install.sh [DESTDIR/prefix], default /usr/local
set -eu
prefix=${1:-/usr/local}
bin=${OBSIDRA_BIN:-target/release/obsidra}
real=${OBSIDRA_PREFIX:-$prefix}
admin=${OBSIDRA_ADMIN_BIN:-$(dirname "$bin")/obsidra-admin}
id=io.github.maremon7415.Obsidra
install -Dm755 "$bin" "$prefix/bin/obsidra"
install -Dm644 "data/$id.desktop" "$prefix/share/applications/$id.desktop"
install -Dm644 "data/$id.Viewer.desktop" "$prefix/share/applications/$id.Viewer.desktop"
install -Dm644 "data/$id.metainfo.xml" "$prefix/share/metainfo/$id.metainfo.xml"
install -Dm644 "data/icons/hicolor/scalable/apps/$id.svg" "$prefix/share/icons/hicolor/scalable/apps/$id.svg"
install -Dm644 "data/icons/hicolor/symbolic/apps/$id-symbolic.svg" "$prefix/share/icons/hicolor/symbolic/apps/$id-symbolic.svg"
# The helper runs as root, so it only goes where nobody but root can write: never into a home folder.
case $real in
/usr | /usr/local)
    install -Dm755 "$admin" "$prefix/lib/obsidra/obsidra-admin"
    install -d "$prefix/share/polkit-1/actions"
    sed "s|/usr/lib/obsidra/|$real/lib/obsidra/|" "data/$id.policy" > "$prefix/share/polkit-1/actions/$id.policy"
    chmod 644 "$prefix/share/polkit-1/actions/$id.policy"
    ;;
*) echo "Installed without the administrator helper: that needs /usr or /usr/local." >&2 ;;
esac
install -Dm644 LICENSE "$prefix/share/licenses/obsidra/LICENSE"
mkdir -p "$prefix/share/dbus-1/services"
printf '[D-BUS Service]\nName=%s\nExec=%s/bin/obsidra --gapplication-service\n' "$id" "$real" > "$prefix/share/dbus-1/services/$id.service"
# data/org.freedesktop.FileManager1.service.in stays out: that name belongs to the desktop's own file
# manager package, and two packages can't own one file. Obsidra takes the name while it runs.
