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
cp "$sys"/gdk-pixbuf-2.0/2.10.0/loaders/*.so "$sys"/libvte-2.91-gtk4.so.0 "$sys"/libsqlite3.so.0 "$lib"
"$sys"/gdk-pixbuf-2.0/gdk-pixbuf-query-loaders | sed "s|^\"$sys/.*/|\"|" > "$lib/loaders.cache"
for name in coreelements playback typefindfunctions app gio audioconvert audioresample audioparsers audiofx autodetect alsa pulseaudio \
    volume videoconvertscale videorate deinterlace isomp4 matroska avi flv ogg vorbis opus opusparse theora vpx mpg123 flac wavparse \
    aiff id3demux apetag wavpack speex jpeg png mpegtsdemux mpegpsdemux videoparsersbad subparse replaygain libav; do
    cp "$sys/gstreamer-1.0/libgst$name.so" "$lib/gst"
done
cp "$sys"/gconv/gconv-modules "$sys"/gconv/ISO8859-*.so "$sys"/gconv/CP125*.so "$sys"/gconv/KOI8-*.so "$sys"/gconv/UTF-*.so "$sys"/gconv/UNICODE.so "$lib/gconv"
cp -r "$sys"/gconv/gconv-modules.d "$lib/gconv"
gcc -O2 -Wall -Wextra -Werror -shared -fPIC -o "$lib/libown.so" $from/own.c

# A third of all bytes would be encoders, film effects with their speaking voices, and tables of old character sets, which the
# libraries below demand but Obsidra never calls. An empty library of the same name takes their place: its functions say no.
stubs=$(mktemp -d)
for full in "$sys"/libavfilter.so.9 "$sys"/libx265.so.199 "$sys"/libx264.so.164 "$sys"/libxvidcore.so.4 "$sys"/libSvtAv1Enc.so.1 "$sys"/librav1e.so.0 "$sys"/libcodec2.so.1.2 "$sys"/libicudata.so.*[0-9]; do
    name=$(objdump -p "$full" | awk '$1 == "SONAME" { print $2 }')
    [ ! -e "$stubs/$name" ] || continue
    nm -D --undefined-only "$sys"/libavcodec.so.60 "$sys"/libavif.so.16 "$sys"/libheif.so.1 "$sys"/libicuuc.so.[0-9]* "$sys"/gstreamer-1.0/libgstlibav.so | awk '$1 == "U" { print $2 }' | sort -u > "$stubs/asked"
    nm -D -S --defined-only "$full" | awk -v map="$stubs/map" '
        NR == FNR { split($1, a, "@"); asked[a[1]] = a[2]; next }
        { split($4, a, "@"); if (a[1] in asked) {
            print ($3 ~ /[TWi]/) ? "long " a[1] "(void) { return 0; }" : "char " a[1] "[0x" $2 "];"
            if (asked[a[1]]) version = asked[a[1]] } }
        END { if (version) print version " { global: *; };" > map }' "$stubs/asked" - > "$stubs/stub.c"
    [ -s "$stubs/stub.c" ] || { echo "nothing asks for $name" >&2; exit 1; }
    gcc -O2 -w -fno-builtin -shared -fPIC -Wl,-soname,"$name" $([ ! -s "$stubs/map" ] || echo "-Wl,--version-script=$stubs/map") -o "$stubs/$name" "$stubs/stub.c"
    rm -f "$stubs/map"
done

# The driver of the graphics card needs these as new as itself, so the system's own go first where they are.
driver=' libstdc++ libgcc_s libdrm libgbm libEGL libGL libGLX libGLdispatch libGLESv2 libOpenGL libvulkan libwayland-client libwayland-server libwayland-egl libwayland-cursor libX11 libX11-xcb libXext libXau libXdmcp libXfixes libXrandr libXrender libXi libXcursor libXdamage libXcomposite libXinerama libxshmfence libz libzstd libfontconfig libfreetype libharfbuzz libpng16 libgraphite2 libbz2 libbrotlidec libbrotlicommon libexpat libelf libffi libbsd libmd liblzma '
find "$dir" -name '*.so*' -o -name obsidra | LD_LIBRARY_PATH=$stubs xargs ldd | awk '$3 ~ /^\// { print $3 }' | sort -u | while read -r file; do
    name=${file##*/}
    case $name in
    libown.so) continue ;;
    libc.so.* | libm.so.* | libdl.so.* | libpthread.so.* | librt.so.* | libresolv.so.* | libutil.so.* | libanl.so.* | libmvec.so.*) to=$lib/glibc ;;
    libxcb*) to=$lib/host ;;
    *) case $driver in *" ${name%%.so*} "*) to=$lib/host ;; *) to=$lib ;; esac ;;
    esac
    cp -L "$file" "$to/$name"
done
rm -r "$stubs"
cp -L "$system_ld" "$lib/glibc"
# Asked for by name while the program runs, and GTK ends it when one is missing.
cp -L "$sys"/libEGL.so.1 "$sys"/libGL.so.1 "$sys"/libGLX.so.0 "$sys"/libGLESv2.so.2 "$sys"/libOpenGL.so.0 "$lib/host"
# All of it: the system's drivers ask for parts that Obsidra does not, and halves of two C libraries don't mix.
for name in libc.so.6 libm.so.6 libmvec.so.1 libpthread.so.0 libdl.so.2 librt.so.1 libutil.so.1 libanl.so.1 libresolv.so.2 libnsl.so.1; do
    [ ! -e "$sys/$name" ] || cp -L "$sys/$name" "$lib/glibc"
done
cp -L "$sys"/libnss_*.so.2 "$lib/glibc"
mkdir "$lib/locale" && cp -r /usr/lib/locale/C.utf8 "$lib/locale"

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

# The licences of everything taken from Ubuntu, and where its source is.
legal=$dir/share/licenses/bundled
mkdir -p "$legal"
packages=$({ find "$lib" -name '*.so*' ! -name libown.so -printf '*/%f\n' | sort -u | xargs dpkg -S 2>/dev/null | grep -v '^diversion' | cut -d: -f1 | tr -d ' ' | tr , '\n'
    printf 'fonts-dejavu-core\nshared-mime-info\ngsettings-desktop-schemas\n'; } | sort -u)
for name in $packages; do
    [ ! -e "/usr/share/doc/$name/copyright" ] || cp -L "/usr/share/doc/$name/copyright" "$legal/$name.txt"
done
[ -s "$legal/libgtk-4-1.txt" ] && [ -s "$legal/libavcodec60.txt" ] || { echo "licences are missing" >&2; exit 1; }
{ echo "This AppImage carries unchanged libraries of Ubuntu 24.04. Their licences are in this folder. Their source, by name and version:"
    echo "https://launchpad.net/ubuntu/+source/NAME/VERSION"
    echo
    dpkg-query -W -f '${source:Package} ${source:Version}\n' $packages | sort -u; } > "$legal/SOURCES.txt"

# What Obsidra starts has to see the system's environment, and Obsidra itself the bundle's.
sh $from/own-test.sh "$lib/libown.so"

chmod -R u+w,go+rX "$dir"
mksquashfs "$dir" "$out.part" -quiet -no-progress -root-owned -noappend -comp zstd -Xcompression-level 19 -b 256K -processors 4 -mem 1G -mkfs-time 0 -all-time 0
cat "$runtime" "$out.part" > "$out"
rm -rf "$out.part" "$dir"
chmod 755 "$out"
