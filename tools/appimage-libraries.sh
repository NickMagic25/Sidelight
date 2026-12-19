#!/bin/sh
# linuxdeploy's library options for Sidelight's AppImage (the Makefile's `linux APPIMAGE=1`). linuxdeploy brings in
# what the program links, minding AppImage's exclude list; the libraries it opens only while running (the window's
# keyboard, X11 and Wayland parts) it can't see. Those are found by name in the program and bundled, except the
# system's own below, which a library named with --library would get past: the C and C++ libraries, GLib (it loads
# the system's GIO modules), and those the system's graphics, sound and font drivers share with the program. A name
# in neither list that isn't on this machine stops the build. Libraries in <folder> (built for the AppImage: the
# Makefile's libxkbcommon) are taken before the machine's own, and at least one must be.
# Usage: appimage-libraries.sh <architecture> <program> [folder]
set -eu
arch=${1:?architecture}
program=${2:?program}
folder=${3:-}
system="libc.so.6 libm.so.6 libgcc_s.so.1 libstdc++.so.6 libz.so.1 libglib-2.0.so.0 libgobject-2.0.so.0 libgio-2.0.so.0
	libgmodule-2.0.so.0 libgthread-2.0.so.0 libX11.so.6 libX11-xcb.so.1 libxcb.so.1 libxcb-dri2.so.0 libxcb-dri3.so.0
	libwayland-client.so.0 libEGL.so.1 libGL.so.1 libGLX.so.0 libGLdispatch.so.0 libOpenGL.so.0 libvulkan.so.1
	libdrm.so.2 libgbm.so.1 libasound.so.2 libfontconfig.so.1 libfreetype.so.6 libharfbuzz.so.0 libfribidi.so.0
	libexpat.so.1 libuuid.so.1"
case $arch in
	x86_64) abi=x86-64 ;;
	aarch64 | arm64) abi=AArch64 ;;
	*) echo "appimage-libraries.sh: unknown architecture $arch" >&2; exit 1 ;;
esac
for tool in strings readelf; do
	command -v $tool >/dev/null || { echo "appimage-libraries.sh: needs $tool (binutils)" >&2; exit 1; }
done
ldconfig=$(command -v ldconfig || echo /sbin/ldconfig)
for lib in $system; do
	printf -- '--exclude-library=%s ' "$lib"
done
linked=$(readelf -d "$program" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p')
taken=0
# Names as the program holds them, versioned (libxkbcommon-x11.so.0); an unversioned name is only a fallback of one.
for lib in $(strings -a "$program" | grep -oE 'lib[A-Za-z0-9_+-]+(\.[0-9]+)*\.so\.[0-9]+' | sort -u); do
	case " $(echo $system $linked) " in *" $lib "*) continue ;; esac
	path=
	if [ -n "$folder" ] && [ -e "$folder/$lib" ]; then path=$folder/$lib; taken=$((taken + 1)); fi
	[ -n "$path" ] || path=$($ldconfig -p | awk -v lib="$lib" -v abi="$abi" '$1 == lib && index($0, abi) { print $NF; exit }')
	if [ -z "$path" ]; then
		echo "appimage-libraries.sh: $program opens $lib, which isn't on this machine: install it, or list it" \
			"with the system's own" >&2
		exit 1
	fi
	printf -- '--library=%s ' "$path"
done
if [ -n "$folder" ] && [ $taken = 0 ]; then
	echo "appimage-libraries.sh: nothing the program opens was found in $folder" >&2
	exit 1
fi
