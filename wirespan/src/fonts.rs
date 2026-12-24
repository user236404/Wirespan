// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Bundled-font installation. Lives in the binary crate (rather than
//! `wirespan-core::paths`) because installing fonts is a GTK-runtime
//! concern — the fonts only matter for the
//! WebKit article pane's typography, not for any headless code path.
//!
//! Run from `main.rs` after `paths::ensure_dirs` so the `~/.local/share/fonts/wirespan`
//! target directory exists before we drop bytes into it. Idempotent: each
//! font is written only when the file isn't already present.

use wirespan_core::error::Result;
use wirespan_core::paths::fonts_dir;

/// Inter and Source Serif 4, which the article pane also loads straight from the binary (`nnw/article.rs`),
/// so it never depends on what the desktop has installed.
pub const INTER_REGULAR: &[u8] = include_bytes!("../../data/fonts/inter/Inter-Regular.ttf");
pub const INTER_SEMIBOLD: &[u8] = include_bytes!("../../data/fonts/inter/Inter-SemiBold.ttf");
pub const INTER_BOLD: &[u8] = include_bytes!("../../data/fonts/inter/Inter-Bold.ttf");
pub const SOURCE_SERIF_REGULAR: &[u8] =
    include_bytes!("../../data/fonts/sourceserif4/SourceSerif4-Regular.ttf");
pub const SOURCE_SERIF_BOLD: &[u8] =
    include_bytes!("../../data/fonts/sourceserif4/SourceSerif4-Bold.ttf");

pub fn install_bundled() -> Result<()> {
    let target_dir = fonts_dir()?;
    let fonts = [
        ("Inter-Regular.ttf", INTER_REGULAR),
        ("Inter-SemiBold.ttf", INTER_SEMIBOLD),
        ("Inter-Bold.ttf", INTER_BOLD),
        ("SourceSerif4-Regular.ttf", SOURCE_SERIF_REGULAR),
        ("SourceSerif4-Bold.ttf", SOURCE_SERIF_BOLD),
        (
            "JetBrainsMono-Regular.ttf",
            include_bytes!("../../data/fonts/jetbrainsmono/JetBrainsMono-Regular.ttf").as_slice(),
        ),
        // The Open Font License wants its text beside every copy.
        (
            "Inter-OFL.txt",
            include_bytes!("../../data/fonts/inter/OFL.txt").as_slice(),
        ),
        (
            "SourceSerif4-OFL.txt",
            include_bytes!("../../data/fonts/sourceserif4/OFL.txt").as_slice(),
        ),
        (
            "JetBrainsMono-OFL.txt",
            include_bytes!("../../data/fonts/jetbrainsmono/OFL.txt").as_slice(),
        ),
    ];

    let mut changed = false;
    for (name, bytes) in fonts {
        let path = target_dir.join(name);
        if !path.exists() {
            if let Err(e) = std::fs::write(&path, bytes) {
                tracing::warn!("Failed to install bundled font {}: {}", name, e);
            } else {
                changed = true;
            }
        }
    }

    #[cfg(windows)]
    register(&target_dir);

    // No `fc-cache` here. Running it blocked startup for about 2 s on
    // every launch that wrote a font (mostly sleeping, so the directory's
    // timestamp would move past the cache's), before GTK had shown
    // anything. Fontconfig scans a font directory whose cache is missing
    // or stale when the process first uses it, and a handful of files
    // takes milliseconds, so the fonts are there for this run anyway.
    if changed {
        tracing::info!("Installed bundled fonts to {}", target_dir.display());
    }
    Ok(())
}

/// Windows' own font list has only what is installed for everyone, so the
/// ones in our folder are added to what GTK sees.
#[cfg(windows)]
fn register(dir: &std::path::Path) {
    use gtk::glib::translate::from_glib_none;
    use pango::prelude::*;
    unsafe extern "C" {
        /// The font list GTK draws with, from Pango's part for Cairo.
        fn pango_cairo_font_map_get_default() -> *mut pango::ffi::PangoFontMap;
    }

    // SAFETY: a plain call; the list stays Pango's.
    let map: pango::FontMap = unsafe { from_glib_none(pango_cairo_font_map_get_default()) };
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|extension| extension == "ttf")
            && let Err(error) = map.add_font_file(&path)
        {
            tracing::warn!(?path, %error, "a font of our own can't be used");
        }
    }
}
