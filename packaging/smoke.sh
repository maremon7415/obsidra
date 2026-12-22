#!/bin/sh
# Installs a built package in a clean distro and starts the app off-screen:
#   docker run --rm -v "$PWD:/src:ro" fedora:latest sh /src/packaging/smoke.sh
exec 2>&1
cd /src
. /etc/os-release
if command -v apt-get >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq && apt-get install -y -qq --no-install-recommends ./dist/*.deb libgtk-4-bin dbus >/tmp/log || { tail -5 /tmp/log; exit 1; }
elif command -v dnf >/dev/null; then
    dnf install -y -q --setopt=install_weak_deps=False ./dist/*.rpm gtk4-devel-tools dbus-daemon >/tmp/log || { tail -5 /tmp/log; exit 1; }
else
    pacman -Syu --noconfirm --needed gtk4 libadwaita adwaita-icon-theme dbus >/tmp/log || { tail -5 /tmp/log; exit 1; }
    tar -xzf dist/obsidra-*.tar.gz --strip-components=1 -C /usr/local
fi
# The helper has to be root's, not writable by others, never set-user-id, and the policy has to name it.
helper=$(ls /usr/lib/obsidra/obsidra-admin /usr/local/lib/obsidra/obsidra-admin 2>/dev/null | head -1)
[ "$(stat -c '%u %a' "$helper")" = '0 755' ] || { echo "$PRETTY_NAME: FAILED, the helper has the wrong owner or mode"; exit 1; }
grep -q ">$helper<" /usr/share/polkit-1/actions/*Obsidra.policy /usr/local/share/polkit-1/actions/*Obsidra.policy 2>/dev/null || { echo "$PRETTY_NAME: FAILED, the policy does not name the helper"; exit 1; }
command -v gtk4-broadwayd >/dev/null || { echo "$PRETTY_NAME: installed, no gtk4-broadwayd to start it with"; obsidra --version; exit; }
export XDG_RUNTIME_DIR=/tmp/run
mkdir -p $XDG_RUNTIME_DIR && chmod 700 $XDG_RUNTIME_DIR
gtk4-broadwayd :9 >/dev/null 2>&1 &
sleep 1
GDK_BACKEND=broadway BROADWAY_DISPLAY=:9 timeout 6 dbus-run-session obsidra /usr >/tmp/app 2>&1
code=$?
# 124: still running when the time was up, which is what an app should do.
[ $code = 124 ] && echo "$PRETTY_NAME: $(obsidra --version) runs" || echo "$PRETTY_NAME: FAILED with $code"
grep obsidra: /tmp/app | sort | uniq -c | head -12
[ $code = 124 ]
