#!/bin/sh
# linuxdeploy's library options for Sidelight's AppImage (the Makefile's `linux APPIMAGE=1`): the desktop's own
# libraries (GLib, X11, xkbcommon) stay out, as each system has its own. The tray needs none added: its icon speaks
# to the desktop itself (apps/sidelight/src/linux_tray.rs), or through GTK, which comes in with the program.
# Usage: appimage-libraries.sh <architecture>
: "${1:?architecture}"

for lib in libglib-2.0 libgobject-2.0 libgio-2.0 libgmodule-2.0 libgthread-2.0 libxkbcommon libxkbcommon-x11 libX11 \
	libxcb; do
	printf -- "--exclude-library=%s.so* " "$lib"
done
