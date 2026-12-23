#!/bin/sh
# Installs the programs from out/ on this phone. Run as root.
#   ./install.sh            into /usr/local
#   ./install.sh /usr       somewhere else; DESTDIR works too
#   ./install.sh --remove [PREFIX]
set -eu
cd "$(dirname "$0")"
id=io.github.miromraz.Checkup
remove=; [ "${1:-}" = --remove ] && { remove=1; shift; }
prefix=${1:-/usr/local}
root=${DESTDIR:-}$prefix
put() { if [ -n "$remove" ]; then rm -f "$root/$3"; else install -D -m "$1" "$2" "$root/$3"; fi; }
put 755 out/checkup bin/checkup
put 755 out/checkup-gtk bin/checkup-gtk
put 644 data/$id.desktop share/applications/$id.desktop
put 644 data/$id.metainfo.xml share/metainfo/$id.metainfo.xml
put 644 data/$id.svg share/icons/hicolor/scalable/apps/$id.svg
tmp=$(mktemp); trap 'rm -f "$tmp"' EXIT
sed "s|@BINDIR@|$prefix/bin|" data/$id.policy.in > "$tmp"
put 644 "$tmp" share/polkit-1/actions/$id.policy
