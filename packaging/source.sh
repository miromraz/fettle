#!/bin/sh
# Writes the source package into target/source: one set of tarballs for Debian and RPM systems.
# Runs in the build container, see `./build.sh source`.
set -eu
v=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
out=$CARGO_TARGET_DIR/source tmp=$(mktemp -d) top=$PWD
rm -rf "$out"; mkdir -p "$out" "$tmp/fettle-$v"
pack() { tar c --sort=name --owner=0 --group=0 --numeric-owner --mtime='2026-12-31 00:00Z' -C "$tmp" "$1" | gzip -n9 > "$out/$2"; }
tar c --exclude=./.git --exclude=./packaging/debian . | tar x -C "$tmp/fettle-$v"
pack "fettle-$v" "fettle_$v.orig.tar.gz"
cargo vendor -q --locked "$tmp/vendor" > /dev/null
pack vendor "fettle_$v.orig-vendor.tar.gz"
cp -r "$tmp/vendor" packaging/debian "$tmp/fettle-$v/"
cd "$out" && dpkg-source -b "$tmp/fettle-$v"
cp "$top/packaging/fettle.spec" .
rm -rf "$tmp"
