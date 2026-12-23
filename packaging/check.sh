#!/bin/sh
# Compares what is in the packages with what packaging/install.sh puts in place, and that with what the sources have:
# a file, an option or a permission that is missing somewhere is an error. Looks at dist/ and at the newest Arch package.
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
bad=0
wrong() { echo "check.sh: $1" >&2; bad=1; }

touch "$work/obsidra" "$work/obsidra-admin"
OBSIDRA_BIN=$work/obsidra OBSIDRA_PREFIX=/usr packaging/install.sh "$work/usr"
(cd "$work/usr" && find . -type f -printf '%m %P\n' | sort -k2) > "$work/want"

# Every file of data/ is installed under a name that ends like its own.
for file in $(find data -type f ! -name '*.in'); do
    find "$work/usr" -type f -exec cmp -s "$file" {} \; -print | grep -q . ||
        grep -q "/$(basename "$file")\$" "$work/want" || wrong "install.sh leaves out $file"
done

# Every option of the program is explained.
for option in $(sed -n 's/^    flag("\([a-z-]*\)".*/\1/p' crates/obsidra/src/main.rs); do
    grep -q -- "--$option" data/completions/_obsidra && grep -q -- "--$option" data/completions/obsidra.bash &&
        grep -q -- "-l $option " data/completions/obsidra.fish || wrong "--$option is missing in the completions"
    sed 's/\\//g' data/man/obsidra.1 | grep -q -- "--$option" || wrong "--$option is missing in the man page"
done

# LISTING PACKAGE: both as "mode path". A man page may be packed.
compare() {
    sed 's/\.1\.gz$/.1/' "$1" | sort -k2 | diff "$work/want" - > "$work/diff" || { wrong "$2 is not what install.sh installs (<) but:"; cat "$work/diff" >&2; }
    echo "checked $2"
}
octal() { awk '{ m = 0; for (i = 2; i <= 10; i++) m = m * 2 + (substr($1, i, 1) != "-"); printf "%o %s\n", m, $NF }'; }

[ ! -d dist ] || for file in dist/* $(ls -t packaging/*.pkg.tar.* 2>/dev/null | head -1); do
    case $file in
    *.deb) dpkg-deb --fsys-tarfile "$file" | tar -tv ;;
    *.rpm) rpm -qp --qf '[%{FILEMODES:perms} %{FILENAMES}\n]' "$file" ;;
    *.tar.gz) tar -tvzf "$file" ;;
    *.pkg.tar.*) tar -tvf "$file" | grep -v ' \.[A-Z]*$' ;;
    *.AppImage) unsquashfs -o "$(od -An -tu8 -j40 -N8 "$file" | awk '{ print $1 + 64 * '"$(od -An -tu2 -j60 -N2 "$file")"' }')" -llc "$file" ;;
    *) continue ;;
    esac | grep '^-' | sed 's| [^ ]*/usr/| |; s| /*usr/| |; s| obsidra-[0-9][^/]*/| |' | octal > "$work/list"
    case $file in *.AppImage)
        # The program lies elsewhere there.
        sed -n 's| squashfs-root/app/| |p' "$work/list" > "$work/app"
        grep -o '^[0-9]* squashfs-root/bin/obsidra$' "$work/list" | sed 's|squashfs-root/||' >> "$work/app"
        mv "$work/app" "$work/list"
        grep -v obsidra-admin "$work/want" | grep -v '\.policy$' > "$work/less"
        cp "$work/want" "$work/all" && cp "$work/less" "$work/want" ;;
    esac
    compare "$work/list" "$file"
    [ ! -e "$work/all" ] || mv "$work/all" "$work/want"
done
exit $bad
