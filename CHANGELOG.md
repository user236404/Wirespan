# Changelog

## 1.0.0 (22 December 2026)

The first version. Wirespan was originally based on
[Viaduct](https://github.com/VirInvictus/Viaduct) 4.5.0, and its history up to then
is in [`docs/viaduct/changelog.md`](docs/viaduct/changelog.md). New since:

- **New name and icon.** The app id is `io.github.user236404.Wirespan`.
- **Your feeds come along.** The first start copies feeds, articles, stars and
  sync logins from Viaduct. Preferences come too, unless you use the Flatpak.
  Viaduct's own files aren't touched.
- **Dark articles in dark mode.** They used to stay white with WebKitGTK 2.52 and
  GTK 4.20 or newer, as on Ubuntu 26.04.
- **A smooth start.** The window opens with your feeds, counts, headlines and
  icons already in place, and the last article fades in. It used to open empty
  and fill up in jumps.
- **Your desktop's own window buttons** by default. The round ones on the left are
  still there, in the Appearance settings.
- **Glass in three levels.** The toolbar lets in the most of the wallpaper's light
  over the sidebar, less over the headlines and least over the article, like one
  more sheet of glass each time. In light mode too.
- **See-through toolbars with the wallpaper's light off.** What scrolls under a
  toolbar shows through it either way, with a switch of its own in the
  Appearance settings.
- **No surprise password prompt.** On a desktop without a keyring yet, the app
  used to ask for a password for a new one before its window opened.
- **Feed links written as `feed:https://…`** fill in the right address.
- **A Flatpak that works.** It opens from its icon in the app menu, has sound for
  videos, a tray icon, and settings that last, and every change is built, installed and started on GitHub.
- **Packages too**: an RPM for Fedora 44 or newer, a DEB for Ubuntu 26.04,
  Debian 13 or newer, a package for Arch Linux, and a `.tar.gz` for everything
  else. Like the Flatpak, they come for Intel and AMD and for ARM.
- **Clear licenses.** Every font has its license beside it, and the notices of
  NetNewsWire, Viaduct and vir-gtk are the original ones. NewsFax uses Bedstead
  instead of ModeSeven, whose license was unclear, and Phosphor icons replace
  the last eight from GNOME.
