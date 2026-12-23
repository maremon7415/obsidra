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
install -Dm644 THIRD-PARTY-LICENSES.txt "$prefix/share/licenses/obsidra/THIRD-PARTY-LICENSES.txt"
install -Dm644 data/man/obsidra.1 "$prefix/share/man/man1/obsidra.1"
install -Dm644 data/completions/obsidra.bash "$prefix/share/bash-completion/completions/obsidra"
install -Dm644 data/completions/_obsidra "$prefix/share/zsh/site-functions/_obsidra"
install -Dm644 data/completions/obsidra.fish "$prefix/share/fish/vendor_completions.d/obsidra.fish"
mkdir -p "$prefix/share/dbus-1/services"
# NAME FLAG: D-Bus starts Obsidra with FLAG when somebody calls NAME.
service() {
    printf '[D-BUS Service]\nName=%s\nExec=%s/bin/obsidra %s\n' "$1" "$real" "$2" > "$prefix/share/dbus-1/services/$1.service"
}
service "$id" --gapplication-service
# The file window of other apps, used only by those who switch it on, and the search of KDE and GNOME.
service org.freedesktop.impl.portal.desktop.obsidra --portal
service "$id.Search" --search-service
install -Dm644 data/desktop/obsidra.portal "$prefix/share/xdg-desktop-portal/portals/obsidra.portal"
install -Dm644 data/desktop/obsidra-runner.desktop "$prefix/share/krunner/dbusplugins/$id.desktop"
install -Dm644 data/desktop/obsidra-search-provider.ini "$prefix/share/gnome-shell/search-providers/$id.search-provider.ini"
# data/org.freedesktop.FileManager1.service.in stays out: that name belongs to the desktop's own file
# manager package, and two packages can't own one file. Obsidra takes the name while it runs.
