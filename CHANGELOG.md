# Changelog

## 1.1.0 (23 December 2026)

- **Wirespan runs on Windows.** Everything is there: the look, videos in the
  article, the tray icon, notifications and the dark mode that follows the system.
  Articles are drawn by WebView2, which is part of Windows 11. There's an installer
  and a portable version, which is one file and keeps your feeds in a folder beside
  it, each for Intel and AMD and for ARM. Neither is signed yet, so Windows may
  warn you when you open one.
- **Fixed:** the date in the Default article theme had letters of two sizes, and an
  article opened from a notification could keep its unread dot. A click on the
  magnifying glass in the search field starts the search; what you typed after it
  went to the article list, where letters are shortcuts.

## 1.0.2 (23 December 2026)

- **One look everywhere.** Dialogs, buttons, fields and scroll bars are now drawn
  by Wirespan itself, in the same style as the main window. A GTK theme set on the
  desktop, as on KDE, no longer shows through.
- **Small things in that style:** compact number fields, a check mark before the
  chosen item in every pop-up list, help tags and messages on the menus' panel, and
  a feed's settings with their explanations in full.
- **vir-gtk is gone.** Wirespan no longer needs this library from Viaduct's author,
  so building it takes one download less.

## 1.0.1 (23 December 2026)

- **A new icon.** A swallow whose wings and tail are the two waves of the RSS
  symbol, in black, white and gray over a yellow dot. The sizes for trays and
  task bars are drawn on their own, so they stay sharp.
- **No number on the app icon** in docks and task bars. They draw it too small to
  read. To have it back, turn on "Show the number of unread articles" next to "App
  Icon" in the General settings. The counts in the sidebar stay as they are.
- **No small app icon in the window's top left corner** on KDE.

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
