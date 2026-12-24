# Attributions

Wirespan is MIT licensed (`LICENSE`). It stands on other people's work, and this
file says whose. The full license texts are in `LICENSES/`, beside each font in
`data/fonts/`, and in an installed copy under `share/licenses/`.

## The two projects it comes from

- **NetNewsWire**, by [Brent Simmons](https://inessential.com/),
  [Ranchero Software](https://github.com/Ranchero-Software/NetNewsWire) and
  contributors. The design, the way feeds are fetched, parsed and stored, and
  the article themes come from it. MIT, `LICENSES/NetNewsWire.txt`.
- **Viaduct**, by [Brandon LaRocque](https://github.com/VirInvictus/Viaduct).
  The port of NetNewsWire to Rust and GTK 4 that Wirespan was originally based
  on, up to version 4.5.0. MIT, `LICENSES/Viaduct.txt`. Its changelog and roadmap
  up to that version are in `docs/viaduct/`.

Wirespan is independent. Neither project makes, supports or endorses it.

## Article themes

From NetNewsWire, under its license: Default, Appanoose, Gray, Hyperlegible,
Plum, Sepia and Verdana Revival by Ranchero Software; Biblioteca by Martín
González Gómez; NewsFax and Promenade by Stuart Breckenridge; Tiqoe Dark by
Justin Reeves. NewsFax is changed to use the Bedstead font. The `dark.css` and
`linux.css` sheets beside some of them are Viaduct's and Wirespan's.

## Fonts

| Font | By | License |
|---|---|---|
| Inter 4.0 | The Inter Project Authors | SIL OFL 1.1, `data/fonts/inter/` |
| Source Serif 4 | Adobe | SIL OFL 1.1, `data/fonts/sourceserif4/` |
| JetBrains Mono | The JetBrains Mono Project Authors | SIL OFL 1.1, `data/fonts/jetbrainsmono/` |
| Atkinson Hyperlegible Next | The Atkinson Hyperlegible Next Project Authors | SIL OFL 1.1, `data/fonts/atkinson/` |
| Atkinson Hyperlegible (inside the Hyperlegible theme) | Braille Institute of America | SIL OFL 1.1, `data/themes/hyperlegible/OFL.txt` |
| Charis SIL | SIL International, from Bitstream Charter by Matthew Carter | SIL OFL 1.1, `data/fonts/charis/` |
| Lato | Łukasz Dziedzic | SIL OFL 1.1, `data/fonts/lato/` |
| DejaVu Sans, DejaVu Sans Mono | The DejaVu fonts team, from Bitstream Vera | Bitstream Vera license, `data/fonts/dejavu/` |
| Bedstead | Ben Harris | Public domain (CC0 1.0), `data/fonts/bedstead/` |

Charis SIL, Lato and DejaVu Sans Mono are repackaged as WOFF2 without other
changes; DejaVu Sans is Debian's WOFF2 build. The rest are the files their
projects released.

## Icons

- The app icon, the swallow, and the five `wirespan-*` symbols in
  `wirespan/src/icons.rs` are made for this project and share its license. The
  swallow's waves and dot allude to the feed icon, which Mozilla's
  [guidelines](https://www.mozilla.org/en-US/foundation/feed-icon-guidelines/)
  let anyone use for web feeds.
- Everything in `data/icons/nnw/` and `data/icons/stock/` is from
  [Phosphor Icons](https://phosphoricons.com/) 2.0.8, unchanged but for the
  file names. MIT, `LICENSES/Phosphor-Icons.txt`.

No artwork from Apple, GNOME or NetNewsWire's app icon is included.

## Rust crates

`LICENSES/Rust-crates.md` lists every crate in the program with its license.

Part of `wirespan/src/theme/portal.rs` is adapted from **vir-gtk**, the widget
kit Viaduct shares with its sibling apps (MIT, `LICENSES/vir-gtk.txt`). Wirespan
used the kit itself up to 1.0.1. Its own dialogs and base style replace it, and
follow its outline: `wirespan/src/ui/rows.rs`, `wirespan/src/nnw/alert.rs` and
`wirespan/src/nnw/base.css`.

The program also uses GTK 4, WebKitGTK, GStreamer and GLib from the system or
the Flatpak runtime. They are under the LGPL and are not part of this project.

On Windows the libraries come with the program, as [MSYS2](https://www.msys2.org)
builds them; `licenses/libraries/` beside it names each with its license. The
installer and the portable version are made with
[Inno Setup](https://jrsoftware.org) by Jordan Russell and Martijn Laan.

## Pictures in the README

The window shows made-up feeds. The photographs in them are free to use: the
Hubble eXtreme Deep Field by NASA and the Falcon 9 with DSCOVR by SpaceX, both
public domain; the espresso by Rachel Michetti for Pikolo Espresso Bar and
Chelsea the cat by Stéfan van der Walt, both CC0.
