#!/bin/sh
# The licence notice of every shared library in an AppImage's usr/lib. linuxdeploy copies each one's Debian copyright
# file, but asks dpkg by the library's /usr/lib path, which dpkg may record under /lib, and then copies none. Here
# each library is looked up by its name in the machine's own library folders, and its package's file goes to
# usr/share/doc/<package>/copyright; two packages claiming one stops the build. A library in <folder> (built for the
# AppImage) must bring usr/share/doc/<its name>/copyright itself. One left without stops the build.
# Usage: appimage-licences.sh <appdir> [folder]
set -eu
appdir=${1:?appdir}
folder=${2:-}
for tool in dpkg-query dpkg-architecture; do
	command -v $tool >/dev/null || { echo "appimage-licences.sh: needs $tool (build on Ubuntu or Debian)" >&2; exit 1; }
done
triplet=$(dpkg-architecture -qDEB_HOST_MULTIARCH)
missing=
for file in $(find "$appdir/usr/lib" -name '*.so*' | sort); do
	lib=${file##*/}
	[ -s "$appdir/usr/share/doc/${lib%%.so*}/copyright" ] && continue
	if [ -n "$folder" ] && [ -e "$folder/$lib" ]; then missing="$missing $lib"; continue; fi
	packages=$(LC_ALL=C dpkg-query -S "*/$triplet/$lib" 2>/dev/null | grep -E '^[^ ]+: /' | cut -d: -f1 | sort -u) || true
	if [ "$(echo "$packages" | wc -w)" = 1 ] && [ -s "/usr/share/doc/$packages/copyright" ]; then
		[ -s "$appdir/usr/share/doc/$packages/copyright" ] ||
			install -Dm644 "/usr/share/doc/$packages/copyright" "$appdir/usr/share/doc/$packages/copyright"
	else
		missing="$missing $lib${packages:+ (owned by: $(echo $packages))}"
	fi
done
if [ -n "$missing" ]; then
	echo "appimage-licences.sh: no single licence notice found for:$missing" >&2
	exit 1
fi
