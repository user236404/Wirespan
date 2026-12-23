#!/bin/sh
# Install Wirespan from this folder, or remove it again.
#
#   ./install.sh                    for you alone, in ~/.local
#   sudo ./install.sh /usr/local    for everyone on this computer
#   ./install.sh --remove           take it out again (same folder as above)
#
# Your feeds and settings are yours: removing Wirespan leaves them alone.
set -eu

ARCH=@ARCH@
APP_ID=io.github.user236404.Wirespan
cd "$(dirname "$0")"

remove=
[ "${1:-}" = "--remove" ] && { remove=1; shift; }
prefix=${1:-$HOME/.local}
case $prefix in
  /*) ;;
  *) echo "Give the folder as a full path, like /usr/local." >&2; exit 2 ;;
esac
schemas=$prefix/share/glib-2.0/schemas

# What there is to install. Not with find, which a small system may lack.
files_in() {
  for file in "$1"/*; do
    if [ -d "$file" ]; then files_in "$file"; else echo "$file"; fi
  done
}
# Most systems have it on the path, Debian and Ubuntu beside the library.
compile_schemas() {
  for tool in "$(command -v glib-compile-schemas || true)" \
      /usr/lib/*/glib-2.0/glib-compile-schemas; do
    [ -x "$tool" ] && { "$tool" "$schemas"; return; }
  done
  echo "glib-compile-schemas is missing, so settings can't be saved." >&2
  echo "It comes with GLib: glib2 on Fedora, libglib2.0-bin on Ubuntu." >&2
  return 1
}
# So that the menu shows it now, and not after the next login.
refresh_menus() {
  [ ! -e "$prefix/share/icons/hicolor/icon-theme.cache" ] ||
    gtk4-update-icon-cache -qtf "$prefix/share/icons/hicolor" 2>/dev/null || true
  update-desktop-database -q "$prefix/share/applications" 2>/dev/null || true
  gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.ReloadConfig >/dev/null 2>&1 || true
}

if [ -n "$remove" ]; then
  { files_in bin; files_in share; } | while IFS= read -r file; do rm -f "$prefix/$file"; done
  rmdir "$prefix/share/licenses/$APP_ID" 2>/dev/null || true
  compile_schemas >/dev/null
  refresh_menus
  echo "Wirespan is removed from $prefix. Your feeds and settings are still there."
  exit
fi

if [ "$(uname -m)" != "$ARCH" ]; then
  echo "This download is for $ARCH, and this computer is $(uname -m)." >&2
  echo "Get Wirespan-$(uname -m).tar.gz instead." >&2
  exit 1
fi
missing=$(ldd -r bin/wirespan 2>&1 | grep -E 'not found|undefined symbol' || true)
if [ -n "$missing" ]; then
  echo "$missing" | head -5 >&2
  cat >&2 <<'TEXT'

Wirespan needs GTK 4.16 and WebKitGTK 6.0, or newer. To install them:

  openSUSE              sudo zypper install libgtk-4-1 libwebkitgtk-6_0-4
  Fedora                sudo dnf install gtk4 webkitgtk6.0
  Ubuntu, Debian        sudo apt install libgtk-4-1 libwebkitgtk-6.0-4
  Arch                  sudo pacman -S gtk4 webkitgtk-6.0

If you have them already, they are too old for this download. The Flatpak
brings its own and works there too.
TEXT
  exit 1
fi

{ files_in bin; files_in share; } | while IFS= read -r file; do
  mode=644
  [ "$file" = bin/wirespan ] && mode=755
  install -Dm$mode "$file" "$prefix/$file"
done
# The menu and the session bus start it by its full path, because ~/.local/bin
# isn't on theirs everywhere. And the menu starts it directly: a session bus
# may not look into a folder that is new since login, and then a click on the
# icon does nothing.
sed -e "s|^Exec=wirespan|Exec=\"$prefix/bin/wirespan\"|" -e '/^DBusActivatable=/d' \
  "share/applications/$APP_ID.desktop" > "$prefix/share/applications/$APP_ID.desktop"
sed "s|^Exec=.*|Exec=\"$prefix/bin/wirespan\"|" \
  "share/dbus-1/services/$APP_ID.service" > "$prefix/share/dbus-1/services/$APP_ID.service"
compile_schemas
refresh_menus
echo "Wirespan is installed. Open it from your app menu, or run $prefix/bin/wirespan"
