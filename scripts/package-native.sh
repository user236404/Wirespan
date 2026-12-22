#!/usr/bin/env bash
# Build Wirespan-<arch>.rpm and Wirespan-<arch>.deb for this processor.
#
# Both hold the same program. Run this on the oldest system they should work
# on, because a program needs the glibc it was built with, or a newer one:
# Debian 13, with build-essential, meson, rpm, libgtk-4-dev,
# libwebkitgtk-6.0-dev and Rust. It works in build/native, which has to be new.
set -euo pipefail
cd "$(dirname "$0")/.."

APP_ID=io.github.user236404.Wirespan
arch=$(uname -m)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
out=$PWD
work=$PWD/build/native
if [ -e "$work" ]; then
  echo "build/native is left from an earlier run. Move it away first." >&2
  exit 1
fi
mkdir -p "$work/stage" "$work/source/debian"
stage=$work/stage

meson setup "$work/meson" --prefix=/usr --buildtype=release
meson compile -C "$work/meson"
DESTDIR="$work/dest" meson install -C "$work/meson" --no-rebuild

# The themes are in the program already, so their folder stays out.
tar -C "$work/dest" --exclude=./usr/share/wirespan -cf - . | tar -C "$stage" -xf -
strip --strip-unneeded "$stage/usr/bin/wirespan"
# Every program's settings go into this one file, so no package may own it.
# The system makes it anew after an install.
test ! -e "$stage/usr/share/glib-2.0/schemas/gschemas.compiled"
chmod -R u=rwX,go=rX "$stage"

summary='RSS reader designed after NetNewsWire'
description='Wirespan is an RSS reader for Linux with the look and feel of NetNewsWire for
the Mac. It keeps your feeds on your computer, or syncs them with Inoreader,
Miniflux, FreshRSS, BazQux or The Old Reader.'

# The .rpm. rpmbuild reads from the program which libraries it needs. The two
# recommendations keep the settings and play H.264 videos.
{
  cat <<SPEC
%global debug_package %{nil}
%global _build_id_links none
%global __os_install_post %{nil}

Name: wirespan
Version: $version
Release: 1
Summary: $summary
License: MIT AND Apache-2.0 AND BSD-3-Clause AND ISC AND MPL-2.0 AND Unicode-3.0 AND Unlicense AND Zlib AND OFL-1.1 AND CC0-1.0 AND Bitstream-Vera
URL: https://github.com/user236404/Wirespan
Recommends: dconf
Recommends: gstreamer1-plugin-openh264

%description
$description

%install
cp -a "$stage/." "%{buildroot}/"

%files
%dir "/usr/share/licenses/$APP_ID"
SPEC
  (cd "$stage" && find usr -type f -printf '"/%p"\n' | sort) |
    sed 's|^"/usr/share/licenses/|%license &|'
} > "$work/wirespan.spec"
rpmbuild -bb --quiet --target "$arch-linux" --define "_topdir $work/rpm" \
  --define '_binary_payload w19.zstdio' "$work/wirespan.spec"
cp "$work/rpm/RPMS/$arch/wirespan-$version-1.$arch.rpm" "$out/Wirespan-$arch.rpm"

# The .deb. dpkg-shlibdeps finds the libraries, but only in a source package.
printf 'Source: wirespan\n\nPackage: wirespan\nArchitecture: any\n' > "$work/source/debian/control"
depends=$(cd "$work/source" && dpkg-shlibdeps -O "$stage/usr/bin/wirespan" |
  sed -n 's/^shlibs:Depends=//p')
test -n "$depends"
mkdir -p "$stage/DEBIAN" "$stage/usr/share/doc/wirespan"
{
  cat LICENSE
  printf '\nThe notices of everything else the program contains, NetNewsWire and Viaduct\n'
  printf 'among them, are in /usr/share/licenses/%s.\n' "$APP_ID"
} > "$stage/usr/share/doc/wirespan/copyright"
cat > "$stage/DEBIAN/control" <<CONTROL
Package: wirespan
Version: $version-1
Architecture: $(dpkg --print-architecture)
Maintainer: user236404 <user236404@users.noreply.github.com>
Installed-Size: $(du -sk "$stage/usr" | cut -f1)
Depends: $depends
Recommends: gstreamer1.0-libav
Section: net
Priority: optional
Homepage: https://github.com/user236404/Wirespan
Description: $summary
$(sed 's/^/ /' <<< "$description")
CONTROL
(cd "$stage" && find usr -type f -print0 | sort -z | xargs -0 md5sum) > "$stage/DEBIAN/md5sums"
chmod -R u=rwX,go=rX "$stage/DEBIAN" "$stage/usr/share/doc"
dpkg-deb --root-owner-group -Zxz --build "$stage" "$out/Wirespan-$arch.deb"

ls -lh "$out/Wirespan-$arch.rpm" "$out/Wirespan-$arch.deb"
