#!/bin/sh
# own-test.sh LIBOWN: what a program started from inside the AppImage sees of the environment. Python starts it in two ways.
set -eu
said=$(env -i PATH="$PATH" LD_PRELOAD=$1 OBSIDRA_NOT_OBSIDRA_BUNDLE=1 OBSIDRA_BUNDLE=/b OBSIDRA_WAS_GTK_PATH=/mine GTK_PATH=/b/gtk OBSIDRA_NOT_GIO_MODULE_DIR=1 GIO_MODULE_DIR=/b/gio APPDIR=/b OTHER=stays \
    python3 -c '
import os
at = os.posix_spawn("/usr/bin/env", ["env"], os.environ)
os.waitpid(at, 0)
os.execv("/usr/bin/env", ["env"])' | grep -E '^(OBSIDRA|GTK_PATH|GIO|APPDIR|OTHER)' | sort | tr '\n' ' ')
[ "$said" = 'GTK_PATH=/mine GTK_PATH=/mine OTHER=stays OTHER=stays ' ] || { echo "own.c: a started program saw: $said"; exit 1; }
