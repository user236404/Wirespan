#!/usr/bin/env bash
# Build the packages for this processor:
#
#   Wirespan-<arch>.rpm           Fedora
#   Wirespan-<arch>.deb           Ubuntu and Debian
#   Wirespan-<arch>.pkg.tar.zst   Arch Linux
#   Wirespan-<arch>.tar.gz        any other system, with install.sh inside
#
# All hold the same program. Run this on the oldest system they should work
# on, because a program needs the glibc it was built with, or a newer one:
# Debian 13, with build-essential, meson, rpm, libarchive-tools, zstd,
# libgtk-4-dev, libwebkitgtk-6.0-dev and Rust. It works in build/native, which
# has to be new.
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
license='MIT AND Apache-2.0 AND BSD-3-Clause AND ISC AND MPL-2.0 AND Unicode-3.0 AND Unlicense AND Zlib AND OFL-1.1 AND CC0-1.0 AND Bitstream-Vera'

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
License: $license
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

# The .tar.gz: the same files under one folder, and what installs them.
folder=wirespan-$version
mkdir -p "$work/archive/$folder"
cp -a "$stage/usr/." "$work/archive/$folder/"
sed "s/@ARCH@/$arch/" scripts/install.sh > "$work/archive/$folder/install.sh"
chmod 755 "$work/archive/$folder/install.sh"
install -m644 LICENSE ATTRIBUTIONS.md "$work/archive/$folder/"
tar -C "$work/archive" --owner=0 --group=0 --numeric-owner --sort=name \
  -czf "$out/Wirespan-$arch.tar.gz" "$folder"

# The .pkg.tar.zst, with what makepkg would put into it: makepkg itself won't
# run as root, which a container is. The program says which libraries it needs.
mkdir "$work/arch"
cp -a "$stage/usr" "$work/arch/"
{
  cat <<PKGINFO
pkgname = wirespan
pkgbase = wirespan
xdata = pkgtype=pkg
pkgver = $version-1
pkgdesc = $summary
url = https://github.com/user236404/Wirespan
builddate = $(date +%s)
packager = user236404 <user236404@users.noreply.github.com>
size = $(du -sb "$stage/usr" | cut -f1)
arch = $arch
license = $license
PKGINFO
  objdump -p "$stage/usr/bin/wirespan" | awk '$1 == "NEEDED" {print $2}' |
    while read -r library; do
      case $library in
        libgtk-4.*) echo gtk4 ;;
        libwebkitgtk-6.0.* | libjavascriptcoregtk-6.0.*) echo webkitgtk-6.0 ;;
        libglib-2.0.* | libgobject-2.0.* | libgio-2.0.* | libgmodule-2.0.*) echo glib2 ;;
        libpango-1.0.* | libpangocairo-1.0.*) echo pango ;;
        libharfbuzz.*) echo harfbuzz ;;
        libgdk_pixbuf-2.0.*) echo gdk-pixbuf2 ;;
        libcairo.* | libcairo-gobject.*) echo cairo ;;
        libgraphene-1.0.*) echo graphene ;;
        libsoup-3.0.*) echo libsoup3 ;;
        # In every Arch system.
        libgcc_s.* | libm.* | libc.* | ld-linux*) ;;
        *) echo "which Arch package has $library?" >&2; exit 1 ;;
      esac
    done | sort -u | sed 's/^/depend = /'
  echo 'depend = dconf'
  echo 'depend = hicolor-icon-theme'
  echo 'optdepend = gst-libav: more kinds of video in articles'
  echo 'optdepend = gst-plugins-good: videos in articles'
} > "$work/arch/.PKGINFO"
(
  cd "$work/arch"
  export LC_ALL=C
  bsdtar -czf .MTREE --format=mtree --uid 0 --gid 0 \
    --options='!all,use-set,type,uid,gid,mode,time,size,sha256,link' .PKGINFO usr
  { printf '%s\0' .PKGINFO .MTREE; find usr -print0 | sort -z; } |
    bsdtar -cnf - --uid 0 --gid 0 --uname root --gname root --null --files-from - |
    zstd -q -f -19 -T0 -o "$out/Wirespan-$arch.pkg.tar.zst"
)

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

ls -lh "$out/Wirespan-$arch".{rpm,deb,pkg.tar.zst,tar.gz}
