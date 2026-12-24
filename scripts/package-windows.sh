#!/usr/bin/env bash
# Build the two Windows downloads for this processor:
#
#   Wirespan-<arch>-setup.exe      installs it, without an administrator
#   Wirespan-<arch>-portable.exe   runs from anywhere and keeps its files beside it
#
# Run it in an MSYS2 shell, CLANGARM64 or CLANG64, which have the libraries
# for ARM and for Intel/AMD. From the shell's own packages it needs gtk4,
# librsvg, webview2-loader, clang and llvm-tools, and besides them Rust with
# the host <arch>-pc-windows-gnullvm and Inno Setup 6
# (https://jrsoftware.org). It works in build/windows, which has to be new.
set -euo pipefail
cd "$(dirname "$0")/.."

APP_ID=io.github.user236404.Wirespan
prefix=${MINGW_PREFIX:?run this in an MSYS2 shell}
arch=${MINGW_CHOST%%-*}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
work=$PWD/build/windows
stage=$work/Wirespan
if [ -e "$work" ]; then
  echo "build/windows is left from an earlier run. Move it away first." >&2
  exit 1
fi
# Where Inno Setup installs itself for one person, and for everyone.
for iscc in "${ISCC:-}" "$(cygpath -F 28)/Programs/Inno Setup 6/ISCC.exe" \
  "$(cygpath -F 42)/Inno Setup 6/ISCC.exe"; do
  if [ -x "$iscc" ]; then break; fi
done
if [ ! -x "$iscc" ]; then
  echo "Inno Setup 6 is missing. Install it, or say where ISCC.exe is with ISCC=." >&2
  exit 1
fi
mkdir -p "$stage"

cargo build --release --locked --package wirespan --bin wirespan
# With CARGO_BUILD_TARGET, cargo builds for that in a folder of its own.
target=$(cygpath -u "${CARGO_TARGET_DIR:-target}")${CARGO_BUILD_TARGET:+/$CARGO_BUILD_TARGET}
cp "$target/release/wirespan.exe" "$stage/"
llvm-strip --strip-unneeded "$stage/wirespan.exe"

# GLib starts these two: a bus, over which a second Wirespan finds the first,
# and what starts other programs.
cp "$prefix/bin/gdbus.exe" "$prefix/bin/gspawn-win64-helper.exe" "$stage/"

# What reads the pictures that GTK can't by itself, and the list of it.
loaders=lib/gdk-pixbuf-2.0/2.10.0
mkdir -p "$stage/$loaders/loaders"
for loader in libpixbufloader-{bmp,gif,ico,jpeg,png,tiff} pixbufloader_svg; do
  cp "$prefix/$loaders/loaders/$loader.dll" "$stage/$loaders/loaders/"
done
# A paragraph for each loader, which starts with its file.
awk -v RS= -v ORS='\n\n' \
  '/libpixbufloader-(bmp|gif|ico|jpeg|png|tiff)\.dll"|pixbufloader_svg\.dll"/' \
  "$prefix/$loaders/loaders.cache" > "$stage/$loaders/loaders.cache"
test "$(grep -c 'loaders.*dll"' "$stage/$loaders/loaders.cache")" = 7
# They have to be named by where they are in here, not in MSYS2.
if grep -i ':\\' "$stage/$loaders/loaders.cache"; then exit 1; fi

# All libraries of MSYS2 that these need, and that those need in turn. The
# others are Windows' own.
needs() { llvm-objdump -p "$1" | sed -n 's/^ *DLL Name: *//p' | tr -d '\r'; }
mapfile -t queue < <(find "$stage" -name '*.exe' -o -name '*.dll')
while [ ${#queue[@]} -gt 0 ]; do
  file=${queue[0]}
  queue=("${queue[@]:1}")
  for name in $(needs "$file"); do
    if [ -f "$prefix/bin/$name" ] && [ ! -e "$stage/$name" ]; then
      cp "$prefix/bin/$name" "$stage/"
      queue+=("$stage/$name")
    fi
  done
done
test -e "$stage/WebView2Loader.dll"
test -e "$stage/libgtk-4-1.dll"

# The settings of Wirespan and of GTK.
schemas=share/glib-2.0/schemas
mkdir -p "$work/schemas" "$stage/$schemas"
cp "data/$APP_ID.gschema.xml" "$prefix/$schemas"/org.gtk.gtk4.*.xml "$work/schemas/"
glib-compile-schemas --strict --targetdir="$stage/$schemas" "$work/schemas"

# The app icon, for the questions Wirespan asks.
mkdir -p "$stage/share/icons"
cp -r data/icons/hicolor "$stage/share/icons/"

# The licenses: Wirespan's, and those of the libraries beside it.
licenses=$stage/licenses
mkdir -p "$licenses/libraries"
cp LICENSE ATTRIBUTIONS.md LICENSES/* "$licenses/"
for font in atkinson charis inter jetbrainsmono lato sourceserif4; do
  cp "data/fonts/$font/OFL.txt" "$licenses/font-$font-OFL.txt"
done
cp data/fonts/dejavu/LICENSE "$licenses/font-dejavu.txt"
cp data/fonts/bedstead/CC0-1.0.txt "$licenses/font-bedstead-CC0.txt"
(cd "$stage" && find . -maxdepth 1 \( -name '*.dll' -o -name '*.exe' \) ! -name wirespan.exe) |
  sed "s|^\.|$prefix/bin|" > "$work/libraries"
(cd "$stage" && find lib -name '*.dll') | sed "s|^|$prefix/|" >> "$work/libraries"
xargs pacman -Qqo < "$work/libraries" | sort -u > "$work/packages"
{
  echo "The libraries beside wirespan.exe are packages of MSYS2 (https://www.msys2.org),"
  echo "unchanged. Their sources are at https://repo.msys2.org/mingw/sources/. You can"
  echo "replace each of them with your own build of it."
  echo
  while read -r package; do
    LC_ALL=C pacman -Qi "$package" | sed -n 's/^\(Name\|Version\|URL\|Licenses\) *: /\1: /p'
    echo
    folder=${package#"$MINGW_PACKAGE_PREFIX-"}
    if [ -d "$prefix/share/licenses/$folder" ]; then
      cp -rL "$prefix/share/licenses/$folder" "$licenses/libraries/$folder"
    fi
  done < "$work/packages"
} > "$licenses/libraries/README.txt"

# The icon that the build put into the program.
icon=$(find "$target/release/build" -name wirespan.ico -printf '%T@ %p\n' | sort -n | tail -1 | cut -d' ' -f2-)
test -s "$icon"

# What is in it, so that the portable file knows whether it is unpacked.
build=$version-$(cd "$stage" && find . -type f -print0 | sort -z | xargs -0 sha256sum | sha256sum | cut -c1-12)

win() { cygpath -w "$1"; }
export MSYS2_ARG_CONV_EXCL='*'
for kind in installer portable; do
  "$iscc" /Qp "/DVersion=$version" "/DBuild=$build" "/DArch=$arch" "/DStage=$(win "$stage")" \
    "/DIcon=$(win "$icon")" "/DPicture=$(win "$PWD/data/icons/hicolor/256x256/apps/$APP_ID.png")" \
    "/DOut=$(win "$PWD")" "$(win "$PWD/packaging/windows/$kind.iss")"
done
ls -lh "Wirespan-$arch-setup.exe" "Wirespan-$arch-portable.exe"
