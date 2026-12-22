#!/usr/bin/env bash
# Build Wirespan-<arch>.tar.gz: the program, its menu entry, icons and
# licenses, and install.sh. Run it on the oldest system the download should
# work on, because it needs that system's glibc or a newer one.
set -euo pipefail
cd "$(dirname "$0")/.."

arch=$(uname -m)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root="$work/wirespan-$version"

meson setup "$work/build" --prefix=/usr --buildtype=release
meson compile -C "$work/build"
DESTDIR="$work/dest" meson install -C "$work/build" --no-rebuild

mkdir "$root"
mv "$work/dest/usr/bin" "$work/dest/usr/share" "$root/"
strip --strip-unneeded "$root/bin/wirespan"
sed "s/@ARCH@/$arch/" scripts/install.sh > "$root/install.sh"
chmod 755 "$root/install.sh"
cp LICENSE ATTRIBUTIONS.md "$root/"
# Left out: the themes, which are in the program already, because
# ~/.local/share/wirespan is where a reader's own feeds and themes live. And the
# compiled settings, which install.sh makes together with those already there.
tar -C "$work" --owner=0 --group=0 --numeric-owner --sort=name \
  --exclude="wirespan-$version/share/wirespan" --exclude=gschemas.compiled \
  -czf "Wirespan-$arch.tar.gz" "wirespan-$version"
ls -lh "Wirespan-$arch.tar.gz"
