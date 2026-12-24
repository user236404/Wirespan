<p align="center">
  <img src="docs/images/icon.svg" width="136" height="136" alt="The Wirespan icon: a white swallow whose wings and gray tail are the waves of the RSS symbol, over a yellow dot">
</p>

<h1 align="center">Wirespan</h1>

<p align="center">
  A quiet, native news reader for Linux and Windows.<br>
  The NetNewsWire look and feel, built with Rust and GTK 4.
</p>

<p align="center">
  <a href="#install"><b>Install</b></a> &nbsp;·&nbsp;
  <a href="#eleven-ways-to-read">Themes</a> &nbsp;·&nbsp;
  <a href="#at-home-on-your-desktop">Desktop</a> &nbsp;·&nbsp;
  <a href="#hands-on-the-keyboard">Keyboard</a> &nbsp;·&nbsp;
  <a href="#built-on-two-good-projects">Credits</a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-dark.png">
  <img src="docs/images/hero-light.png" width="100%" alt="The Wirespan window, with feeds, headlines and an article side by side, below telegraph wires with swallows on them">
</picture>

<br>

<table>
<tr>
<td width="33%" valign="top"><b>Feels familiar</b><br>Feeds, headlines and the article, side by side, with the shortcuts NetNewsWire readers already know.</td>
<td width="33%" valign="top"><b>Keeps to itself</b><br>No account needed. Your feeds live on your computer, and articles open with their scripts switched off.</td>
<td width="33%" valign="top"><b>Properly native</b><br>It isn’t a website in a window. It runs on GNOME, Hyprland and other Wayland desktops, and on Windows 11.</td>
</tr>
</table>

## Eleven ways to read

Every article theme from NetNewsWire is here, from warm Sepia to the teletext
glow of NewsFax. Switch from the corner of the window.

<img src="docs/images/themes.png" width="100%" alt="One article in the Sepia, Biblioteca, NewsFax and Promenade themes">

## At home on your desktop

Light or dark follows your system, and the sidebar picks up a little color from
your wallpaper, like frosted glass. The window buttons are your desktop’s own, as
here on GNOME, or round ones on the left if you prefer.

<img src="docs/images/desktop-dark.png" width="100%" alt="Wirespan on a GNOME desktop in dark mode, with the desktop's own window buttons">

<img src="docs/images/desktop-light.png" width="100%" alt="Wirespan on a GNOME desktop in light mode">

## Bring your feeds

Import an OPML file and read from this computer, or sync with **Inoreader**,
**FreshRSS**, **Miniflux**, **BazQux** or **The Old Reader**. Coming from
Viaduct? Your feeds, stars and logins are copied over the first time you start.

It reads RSS, Atom and JSON Feed. Paste the address of any website and it looks
for the feed itself. Reader View, search, your own smart feeds and videos that
play in the article are all built in.

## Install

For Linux there is a Flatpak, which works on most distributions and brings
everything it needs, and there are packages for Fedora, Ubuntu, Debian and Arch
Linux. For any other distribution there is a plain archive. For
[Windows](#windows) there is an installer and a portable version.

### Flatpak

**1.** Fedora has Flatpak already. On Ubuntu, install it first:

```sh
sudo apt install flatpak
```

**2.** From the [latest release](../../releases/latest), download the file for your
processor: `Wirespan-x86_64.flatpak` for Intel and AMD, which most computers
have, or `Wirespan-aarch64.flatpak` for ARM. Then, in the folder it was saved to:

```sh
flatpak install --user ./Wirespan-$(uname -m).flatpak
flatpak run io.github.user236404.Wirespan
```

It also shows up in your app menu. The first install downloads the GNOME
runtime, so give it a few minutes. If the menu doesn’t show it yet, log out and
back in once.

### Fedora, Ubuntu, Debian and Arch packages

These use GTK and WebKitGTK from your system, and bring them in if they’re
missing. From the [latest release](../../releases/latest), download the file for
your system and processor:

| | Intel and AMD | ARM |
|---|---|---|
| Fedora 44 or newer | `Wirespan-x86_64.rpm` | `Wirespan-aarch64.rpm` |
| Ubuntu 26.04, Debian 13 or newer | `Wirespan-x86_64.deb` | `Wirespan-aarch64.deb` |
| Arch Linux | `Wirespan-x86_64.pkg.tar.zst` | `Wirespan-aarch64.pkg.tar.zst` |

Then, in the folder it was saved to:

```sh
sudo dnf install ./Wirespan-$(uname -m).rpm      # Fedora
sudo apt install ./Wirespan-$(uname -m).deb      # Ubuntu, Debian
sudo pacman -U Wirespan-$(uname -m).pkg.tar.zst  # Arch
```

To update, install the newer file the same way. To take it out again, use
`sudo dnf remove wirespan`, `sudo apt remove wirespan` or
`sudo pacman -R wirespan`. Your feeds and settings stay.

Have only one of these downloads installed: your app menu shows just one of
them, and the Flatpak keeps its own feeds.

### Any other distribution

`Wirespan-x86_64.tar.gz` and `Wirespan-aarch64.tar.gz` need GTK 4.16 and
WebKitGTK 6.0 or newer from your system. On openSUSE Tumbleweed, for example:

```sh
sudo zypper install libgtk-4-1 libwebkitgtk-6_0-4
tar -xzf Wirespan-$(uname -m).tar.gz
./wirespan-*/install.sh
```

That puts it in `~/.local`, for you alone. For everyone on the computer, run
`sudo ./wirespan-*/install.sh /usr/local`. To take it out again, add `--remove`
after `install.sh`.

### Windows

From the [latest release](../../releases/latest), download one of these for
Windows 11:

| | Intel and AMD | ARM |
|---|---|---|
| Installer | `Wirespan-x86_64-setup.exe` | `Wirespan-aarch64-setup.exe` |
| Portable | `Wirespan-x86_64-portable.exe` | `Wirespan-aarch64-portable.exe` |

The installer needs no administrator. If you take Wirespan out again, your feeds
stay, in `%LOCALAPPDATA%\wirespan`.

The portable version is one file that runs from anywhere, such as a USB stick. It
keeps everything in the folder `Wirespan Data` beside it, so move the two together.
Only the login of a sync account stays on the computer.

They aren't signed yet, so Windows may warn you when you open one. Windows can't
snap Wirespan's window to half of the screen, as GTK doesn't support that, and a
screen reader can't read the article yet.

### More

<details>
<summary><b>Build it yourself</b></summary>

<br>

As a Flatpak, with everything it needs:

```sh
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak-builder --user --install --install-deps-from=flathub --force-clean build-dir io.github.user236404.Wirespan.json
```

Or with Cargo. This needs GTK 4.16 and WebKitGTK 6.0 (2.42) or newer, and a
current Rust from [rustup.rs](https://rustup.rs):

```sh
sudo dnf install gcc gtk4-devel webkitgtk6.0-devel                      # Fedora
sudo apt install build-essential libgtk-4-dev libwebkitgtk-6.0-dev      # Ubuntu 26.04
cargo run --release
```

For distribution packages there is a Meson build (`meson setup builddir`).

</details>

<details>
<summary><b>Build it on Windows</b></summary>

<br>

Both versions, for ARM and for Intel and AMD, were tested on Windows 11 on ARM,
which runs either. You need [MSYS2](https://www.msys2.org)
and, from [rustup.rs](https://rustup.rs), Rust with the default host
`aarch64-pc-windows-gnullvm` (`x86_64-pc-windows-gnullvm` for Intel and AMD). Then,
in MSYS2's CLANGARM64 shell (CLANG64 for Intel and AMD):

```sh
pacman -S $MINGW_PACKAGE_PREFIX-{gtk4,librsvg,webview2-loader,clang,llvm-tools}
export PATH="$PATH:$(cygpath "$USERPROFILE")/.cargo/bin"
cargo run --release              # start it
scripts/package-windows.sh       # or make the two downloads; needs Inno Setup 6
```

[Inno Setup](https://jrsoftware.org) comes with `winget install JRSoftware.InnoSetup`.
The script makes the installer and the portable version for the processor of the
shell. Articles are shown with WebView2, which is part of Windows 11.

</details>

<details>
<summary><b>Setting up Inoreader</b></summary>

<br>

Inoreader wants an app registration from every reader, and only gives them to
Pro accounts. Make one in the Developer API section of your Inoreader
preferences and save it as `~/.config/wirespan/inoreader.json` (for the Flatpak,
`~/.var/app/io.github.user236404.Wirespan/config/wirespan/inoreader.json`):

```json
{"app_id": "1000001414", "app_key": "your key"}
```

Then sign in under **Settings → Accounts**.

</details>

## Hands on the keyboard

| | | | |
|---|---|---|---|
| <kbd>n</kbd> | Next unread | <kbd>Space</kbd> | Scroll the article |
| <kbd>s</kbd> | Star | <kbd>r</kbd> | Read or unread |
| <kbd>b</kbd> | Open in the browser | <kbd>k</kbd> | Mark all as read |
| <kbd>Ctrl</kbd> <kbd>N</kbd> | Add a feed | <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>R</kbd> | Reader View |

Press <kbd>Ctrl</kbd> <kbd>?</kbd> in the app for the full list.

## Built on two good projects

<table>
<tr>
<td width="50%" valign="top"><b><a href="https://github.com/Ranchero-Software/NetNewsWire">NetNewsWire</a></b><br>By Brent Simmons and contributors. The design, the way feeds are fetched and stored, and the article themes come from here. On a Mac, iPhone or iPad, <a href="https://netnewswire.com/">get the original</a>.</td>
<td width="50%" valign="top"><b><a href="https://github.com/VirInvictus/Viaduct">Viaduct</a></b><br>By Brandon LaRocque. Viaduct first brought NetNewsWire’s ideas to Linux in Rust and GTK 4. Wirespan was originally based on it and now goes its own way.</td>
</tr>
</table>

Wirespan is independent. Neither project makes or endorses it, so please report
problems [here](../../issues) rather than to them.

## License

[MIT](LICENSE). Bundled fonts, icons and themes keep their own licenses, listed
in [ATTRIBUTIONS.md](ATTRIBUTIONS.md), which also credits the photographs in the
pictures above.

For developers: [`spec.md`](spec.md) describes how it works,
[`AGENTS.md`](AGENTS.md) the rules for changing it, and
[`CHANGELOG.md`](CHANGELOG.md) what changed.
