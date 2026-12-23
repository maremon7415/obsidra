#!/bin/sh
# Makes the AppImage out of the parts installed in packaging/appimage/Dockerfile: make.sh PROGRAM RUNTIME OUT
set -eu
program=$1 runtime=$2 out=$3
from=packaging/appimage
id=io.github.maremon7415.Obsidra
triple=$(gcc -print-multiarch)
sys=/usr/lib/$triple
system_ld=$(ldd "$program" | sed -n 's|^\s*\(/lib[^ ]*/ld-[^ ]*\).*|\1|p')
glibc=$(ldd --version | sed -n '1s/.* 2\.\([0-9]*\)$/\1/p')
dir=$(mktemp -d)
lib=$dir/lib
mkdir -p "$lib/host" "$lib/glibc" "$lib/gio" "$lib/gst" "$lib/heif" "$lib/gconv" "$lib/gtk-4.0/4.0.0" "$dir/share/glib-2.0/schemas" "$dir/share/fonts"

install -Dm755 "$program" "$dir/bin/obsidra"
cp "$sys"/gio/modules/libdconfsettings.so "$sys"/gio/modules/libgvfsdbus.so "$sys"/gio/modules/libgioremote-volume-monitor.so "$lib/gio"
for kind in media printbackends immodules; do cp -rL "$sys/gtk-4.0/4.0.0/$kind" "$lib/gtk-4.0/4.0.0"; done
cp "$sys"/libheif/plugins/*dec.so "$sys"/libheif/plugins/*de265.so "$lib/heif"
# Found by name on the library path, as nobody knows where the AppImage will be mounted.
cp "$sys"/gdk-pixbuf-2.0/2.10.0/loaders/*.so "$sys"/libvte-2.91-gtk4.so.0 "$lib"
"$sys"/gdk-pixbuf-2.0/gdk-pixbuf-query-loaders | sed "s|^\"$sys/.*/|\"|" > "$lib/loaders.cache"
for name in coreelements playback typefindfunctions app gio audioconvert audioresample audioparsers audiofx autodetect alsa pulseaudio \
    volume videoconvertscale videorate deinterlace isomp4 matroska avi flv ogg vorbis opus opusparse theora vpx mpg123 flac wavparse \
    aiff id3demux apetag wavpack speex jpeg png mpegtsdemux mpegpsdemux videoparsersbad subparse replaygain libav; do
    cp "$sys/gstreamer-1.0/libgst$name.so" "$lib/gst"
done
cp "$sys"/gconv/gconv-modules "$sys"/gconv/ISO8859-*.so "$sys"/gconv/CP125*.so "$sys"/gconv/KOI8-*.so "$sys"/gconv/UTF-*.so "$sys"/gconv/UNICODE.so "$lib/gconv"
cp -r "$sys"/gconv/gconv-modules.d "$lib/gconv"
gcc -O2 -Wall -Wextra -Werror -shared -fPIC -o "$lib/libown.so" $from/own.c

# The driver of the graphics card needs these as new as itself, so the system's own go first where they are.
driver=' libstdc++ libgcc_s libdrm libgbm libEGL libGL libGLX libGLdispatch libGLESv2 libOpenGL libvulkan libwayland-client libwayland-server libwayland-egl libwayland-cursor libX11 libX11-xcb libXext libXau libXdmcp libXfixes libXrandr libXrender libXi libXcursor libXdamage libXcomposite libXinerama libxshmfence libz libzstd libexpat libelf libffi libbsd libmd liblzma '
find "$dir" -name '*.so*' -o -name obsidra | xargs ldd | awk '$3 ~ /^\// { print $3 }' | sort -u | while read -r file; do
    name=${file##*/}
    case $name in
    libown.so) continue ;;
    libc.so.* | libm.so.* | libdl.so.* | libpthread.so.* | librt.so.* | libresolv.so.* | libutil.so.* | libanl.so.* | libmvec.so.*) to=$lib/glibc ;;
    libxcb*) to=$lib/host ;;
    *) case $driver in *" ${name%%.so*} "*) to=$lib/host ;; *) to=$lib ;; esac ;;
    esac
    cp -L "$file" "$to/$name"
done
cp -L "$system_ld" "$lib/glibc"
cp -L "$sys"/libnss_*.so.2 "$lib/glibc"

cp /usr/share/glib-2.0/schemas/org.gtk.gtk4.*.xml /usr/share/glib-2.0/schemas/org.gnome.desktop.*.xml "$dir/share/glib-2.0/schemas"
glib-compile-schemas "$dir/share/glib-2.0/schemas"
rm "$dir"/share/glib-2.0/schemas/*.xml
cp -r /usr/share/mime "$dir/share"
rm -rf "$dir/share/mime/packages"
# Only for a system without any.
cp /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf /usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf "$dir/share/fonts"
printf '<?xml version="1.0"?>\n<fontconfig><dir prefix="relative">.</dir><dir>/usr/share/fonts</dir><cachedir prefix="xdg">fontconfig</cachedir></fontconfig>\n' > "$dir/share/fonts/fonts.conf"

# What a package would put into /usr. The switch in the preferences copies it into the user's own folder.
OBSIDRA_BIN=$program OBSIDRA_PREFIX=/appimage packaging/install.sh "$dir/app" 2>/dev/null
rm -rf "$dir/app/bin"
sed "s|@SYSTEM_LD@|$system_ld|; s|@GLIBC@|$glibc|; s|@TRIPLE@|$triple|" $from/AppRun > "$dir/AppRun"
chmod 755 "$dir/AppRun"
cp "data/$id.desktop" "$dir"
cp "data/icons/hicolor/scalable/apps/$id.svg" "$dir"
ln -s "$id.svg" "$dir/.DirIcon"
mkdir -p "$dir/share/metainfo" && cp "data/$id.metainfo.xml" "$dir/share/metainfo/$id.appdata.xml"

# What Obsidra starts has to see the system's environment, and Obsidra itself the bundle's.
sh $from/own-test.sh "$lib/libown.so"

chmod -R u+w,go+rX "$dir"
mksquashfs "$dir" "$out.part" -quiet -no-progress -root-owned -noappend -comp zstd -Xcompression-level 19 -b 256K -processors 4 -mem 1G -mkfs-time 0 -all-time 0
cat "$runtime" "$out.part" > "$out"
rm -rf "$out.part" "$dir"
chmod 755 "$out"
