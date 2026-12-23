#!/bin/sh
# Installs a built package in a clean system, uses the app there like a person would, and leaves pictures of it:
#   docker run --rm -v "$PWD:/src:ro" -v "$PWD/target/smoke:/out" fedora:latest sh /src/packaging/smoke.sh [appimage]
# Look at the pictures: only they show whether it looks right. Only what the packages demand is installed, not what they recommend.
exec 2>&1
. /etc/os-release
kind=${1:-package}
tag=$ID-${VERSION_ID:-rolling}-$kind
src=/src
quiet() { "$@" >/tmp/log 2>&1 || { tail -15 /tmp/log; echo "$PRETTY_NAME: FAILED to install"; exit 1; }; }
if command -v apt-get >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    [ "$kind" = appimage ] && package= || package=$(ls $src/dist/*.deb)
    # The security archive of Debian 11 is closed, its list is not.
    [ "$VERSION_ID" != 11 ] || sed -i '/security/d' /etc/apt/sources.list
    quiet apt-get update
    quiet apt-get install -y --no-install-recommends $package xvfb xdotool imagemagick dbus fonts-dejavu-core
elif command -v dnf >/dev/null; then
    [ "$kind" = appimage ] && package= || package=$(ls $src/dist/*.rpm)
    quiet dnf install -y --setopt=install_weak_deps=False $package xorg-x11-server-Xvfb xdotool ImageMagick dbus-daemon dejavu-sans-fonts findutils diffutils
elif command -v zypper >/dev/null; then
    [ "$kind" = appimage ] && package= || package=$(ls $src/dist/*.rpm)
    quiet zypper -n --no-gpg-checks install --allow-unsigned-rpm --no-recommends $package xorg-x11-server-Xvfb xdotool ImageMagick dbus-1-daemon dejavu-fonts findutils diffutils
elif command -v apk >/dev/null; then
    quiet apk add xvfb xdotool imagemagick dbus font-dejavu
else
    package=$(ls $src/packaging/*.pkg.tar.zst 2>/dev/null | tail -1)
    [ "$kind" = package ] || package=
    # The recipe's own dependencies, for the tar.gz too.
    quiet pacman -Syu --noconfirm --needed gtk4 libadwaita librsvg adwaita-icon-theme shared-mime-info xorg-server-xvfb xdotool imagemagick dbus ttf-dejavu diffutils
    if [ "$kind" = tar ]; then tar -xzf $src/dist/obsidra-*.tar.gz --strip-components=1 -C /usr/local
    elif [ -n "$package" ]; then quiet pacman -U --noconfirm "$package"; fi
fi
failed=
bad() { echo "$PRETTY_NAME, $kind: FAILED, $1"; failed=1; }

mkdir -p /tmp/t/from/pictures /tmp/t/to /tmp/run /tmp/home
if [ "$kind" = appimage ]; then
    cp $src/dist/*.AppImage /tmp/obsidra && chmod 755 /tmp/obsidra
    app=/tmp/obsidra
    # A container has no FUSE.
    export APPIMAGE_EXTRACT_AND_RUN=1
else
    app=obsidra
    # The helper has to be root's, not writable by others, never set-user-id, and the policy has to name it.
    helper=$(ls /usr/lib/obsidra/obsidra-admin /usr/local/lib/obsidra/obsidra-admin 2>/dev/null | head -1)
    [ "$(stat -c '%u %a' "$helper")" = '0 755' ] || bad 'the helper has the wrong owner or mode'
    cat /usr/share/polkit-1/actions/*Obsidra.policy /usr/local/share/polkit-1/actions/*Obsidra.policy 2>/dev/null | grep -q ">$helper<" || bad 'the policy does not name the helper'
fi
cp $src/packaging/smoke/paper.pdf /tmp/t/from
cp $src/crates/obsidra-core/src/doc/samples/harbour.docx /tmp/t/from/letter.docx
cp $src/LICENSE /tmp/t/from/notes.txt
convert -size 640x420 gradient:seagreen-gold /tmp/t/from/pictures/hills.png 2>/dev/null || magick -size 640x420 gradient:seagreen-gold /tmp/t/from/pictures/hills.png
adduser -D tester >/dev/null 2>&1 || useradd tester
chmod 700 /tmp/run
chown -R tester /tmp/t /tmp/run /tmp/home /out

cat > /tmp/steps <<S
export HOME=/tmp/home XDG_RUNTIME_DIR=/tmp/run DISPLAY=:9 GDK_BACKEND=x11 OBSIDRA_LOCALSEND=127.0.0.1:47123 LANG=C.UTF-8
export APPIMAGE_EXTRACT_AND_RUN=$APPIMAGE_EXTRACT_AND_RUN
Xvfb :9 -screen 0 1280x820x24 >/dev/null 2>&1 &
sleep 2
shot() { sleep \$1; import -window root /out/$tag-\$2.png; }
# Gives the keyboard to the window on top: there is no window manager.
top() { xdotool search --onlyvisible --name . 2>/dev/null | tail -1 | xargs xdotool windowfocus; sleep 0.5; }
$app --version
$app /tmp/t/from > /tmp/run/app.log 2>&1 &
first=\$!
shot 9 1-folder
top; xdotool key ctrl+a; sleep 0.5; xdotool key ctrl+c; sleep 1
$app /tmp/t/to; sleep 3
top; xdotool key ctrl+v
shot 4 2-copied
for file in paper.pdf letter.docx notes.txt pictures/hills.png; do
    $app --view /tmp/t/from/\$file
    shot 5 3-\$(basename \$file)
done
kill -0 \$first || echo ended early
cat /tmp/run/app.log
S
su tester -s /bin/sh -c 'dbus-run-session sh /tmp/steps' > /tmp/said
sort /tmp/said | uniq -c | head -20
grep -q '^obsidra [0-9]' /tmp/said || bad 'no version'
grep -q 'ended early' /tmp/said && bad 'the app ended by itself'
diff -r /tmp/t/from /tmp/t/to || bad 'the copy differs'
[ -n "$failed" ] || echo "$PRETTY_NAME, $kind: works"
[ -z "$failed" ]
