// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Colors for the NetNewsWire (macOS) appearance.
//!
//! Three sources, in this order of authority:
//!
//! 1. NetNewsWire's own asset catalog (`.netnewswire/Mac/Resources/
//!    Assets.xcassets/*.colorset`): `AccentColor` (#086AEE light, #5E9EF4
//!    dark) and `StarColor` (#EBA100, #F9C634).
//! 2. Apple's Human Interface Guidelines system-color table (the macOS 26
//!    values): orange, red, green.
//! 3. Everything else (window, sidebar and selection surfaces, the label
//!    grays) has no numeric value in Apple's documentation, so it is
//!    sampled from reference screenshots of NetNewsWire 7 on macOS 26
//!    (2x Retina PNGs, converted from Display P3 to sRGB), flat regions
//!    averaged, text measured at the glyph cores.
//!
//! The light sidebar measures neutral (#ECECEC); the dark one measures
//! warm (#292726) only because the desktop wallpaper shows through
//! Tahoe's glass, so the dark value here keeps just a hint of that warmth.

use vir_gtk::theme::Palette;

/// The fifteen vir-gtk palette slots, so the shared base sheet and
/// Viaduct's own `--c-*` rules (dialogs, menus, toasts, preferences) follow
/// this appearance too.
pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: "#1e1e1e",
            bg_window: "#2a2928",
            bg_view: "#1e1e1e",
            bg_header: "#2a2928",
            bg_card: "#2c2c2c",
            fg: "#e0e0e0",
            fg_dim: "#9c9c9c",
            heading: "#e0e0e0",
            accent: "#5e9ef4",
            on_accent: "#ffffff",
            grid: "#383838",
            warn: "#ff9230",
            err: "#ff4245",
            ok: "#30d158",
            bg_raised: "#3a3a3a",
        }
    } else {
        Palette {
            bg: "#ffffff",
            bg_window: "#ececec",
            bg_view: "#ffffff",
            bg_header: "#ececec",
            bg_card: "#ffffff",
            fg: "#262626",
            fg_dim: "#7f7f7f",
            heading: "#262626",
            accent: "#086aee",
            on_accent: "#ffffff",
            grid: "#e5e5e5",
            warn: "#ff8d28",
            err: "#ff383c",
            ok: "#34c759",
            bg_raised: "#f5f5f5",
        }
    }
}

/// The appearance's own custom properties, `--nnw-<name>`, as
/// `(name, light, dark)`. The sheet (`nnw.css`) references only these and
/// the palette's `--c-*` slots; a unit test holds it to that.
const PROPERTIES: &[(&str, &str, &str)] = &[
    // Surfaces.
    ("sidebar-bg", "#ececec", "#2a2928"),
    // Windowed, the dark timeline is a step lighter than the article
    // (#222222 against #1E1E1E); full screen they match.
    ("timeline-bg", "#ffffff", "#222222"),
    ("article-bg", "#ffffff", "#1e1e1e"),
    // The toolbar band over the timeline and the article: in dark mode
    // the sidebar's glass (#2B2A29 and #2A2928 measured over #232222 and
    // #1E1E1E panes), with a hairline under it; in light mode each pane's
    // own white shows through.
    ("band-bg", "transparent", "#2a2928"),
    ("band-line", "transparent", "rgba(255, 255, 255, 0.035)"),
    // Over what scrolls under a strip (nnw/scroll_edge.rs): the band's
    // color at 80%, measured in dark mode; the pane's white in light.
    (
        "scroll-edge-tint",
        "rgba(255, 255, 255, 0.8)",
        "rgba(42, 41, 40, 0.8)",
    ),
    // NetNewsWire's status bar: a light gradient from 0.97 to 0.95 white,
    // a flat 0.18 in dark mode (MainWindowStatusBarView.swift).
    ("status-top", "#f7f7f7", "#2e2e2e"),
    ("status-bottom", "#f2f2f2", "#2e2e2e"),
    (
        "separator",
        "rgba(0, 0, 0, 0.07)",
        "rgba(255, 255, 255, 0.07)",
    ),
    // A grouped form's box in a dialog (Tahoe's grouped Form): a lighter
    // panel on the window's glass.
    (
        "group-bg",
        "rgba(255, 255, 255, 0.55)",
        "rgba(255, 255, 255, 0.04)",
    ),
    (
        "status-line",
        "rgba(0, 0, 0, 0.10)",
        "rgba(255, 255, 255, 0.10)",
    ),
    // Text. Measured at the glyph cores: labelColor is 85 % black or
    // white, secondaryLabelColor 50 % black or 55 % white.
    ("label", "#262626", "#dddddd"),
    ("label-secondary", "#7f7f7f", "#9c9c9c"),
    ("label-sidebar", "#262626", "#ebebeb"),
    ("count", "#7e7f83", "#7b7c80"),
    ("section", "#858585", "#777573"),
    ("toolbar-title", "#4b4b4b", "#ebebeb"),
    ("toolbar-subtitle", "#848484", "#929292"),
    ("chevron", "#7f7f7f", "#9c9c9c"),
    // Selection: the timeline's emphasized fill, the sidebar's (which is
    // the accent itself), and the gray both fall back to without focus.
    ("selection", "#0055d1", "#3f79c8"),
    ("selection-sidebar", "#086aee", "#5e9ef4"),
    ("selection-unfocused", "#d6d6d6", "#464646"),
    ("on-selection", "#ffffff", "#ffffff"),
    // Secondary text on a focused selection (summary, feed name, date).
    (
        "on-selection-secondary",
        "rgba(255, 255, 255, 0.71)",
        "rgba(255, 255, 255, 0.71)",
    ),
    // `IconView`'s backdrop (tertiarySystemFill) behind feed icons that
    // leave their box uncovered or would vanish into the window.
    (
        "icon-bg",
        "rgba(0, 0, 0, 0.05)",
        "rgba(255, 255, 255, 0.05)",
    ),
    // Toolbar glass: round buttons, capsule groups, the search field.
    // Each has a hairline rim (dark in both modes), a lighter top edge
    // and a soft drop shadow; toolbar glyphs are full black or white.
    ("button-glass", "#f0f0f0", "#454343"),
    ("capsule-glass", "#f9f9f9", "#3e3e3e"),
    ("search-bg", "#fdfdfd", "#3c3c3c"),
    ("glass-border", "rgba(0, 0, 0, 0.12)", "rgba(0, 0, 0, 0.55)"),
    (
        "glass-highlight",
        "rgba(255, 255, 255, 0.70)",
        "rgba(255, 255, 255, 0.10)",
    ),
    ("glass-shadow", "rgba(0, 0, 0, 0.08)", "rgba(0, 0, 0, 0.35)"),
    (
        "glass-hover",
        "rgba(0, 0, 0, 0.05)",
        "rgba(255, 255, 255, 0.07)",
    ),
    (
        "glass-pressed",
        "rgba(0, 0, 0, 0.10)",
        "rgba(255, 255, 255, 0.13)",
    ),
    ("toolbar-icon", "#000000", "#ffffff"),
    // The search field's focus ring: the accent at 35 %.
    (
        "focus-ring",
        "rgba(8, 106, 238, 0.35)",
        "rgba(94, 158, 244, 0.35)",
    ),
    ("search-placeholder", "#7e7e7e", "#9d9d9d"),
    // The line under the article toolbar (#E5E5E5 on white; #3D3D3D
    // between the dark band and the article).
    (
        "toolbar-line",
        "rgba(0, 0, 0, 0.10)",
        "rgba(255, 255, 255, 0.065)",
    ),
    // The window's edge: a dark hairline outside (#090808 at 0.5pt in
    // dark mode), a light 1pt rim inside it over the glass (white at 10 %
    // in dark mode, `.nnw-rim`), and the soft drop shadow of an active
    // window, lighter while another window has the focus.
    ("window-rim", "rgba(0, 0, 0, 0.14)", "rgba(0, 0, 0, 0.55)"),
    (
        "glass-rim",
        "rgba(255, 255, 255, 0.45)",
        "rgba(255, 255, 255, 0.10)",
    ),
    (
        "window-shadow",
        "rgba(0, 0, 0, 0.32)",
        "rgba(0, 0, 0, 0.55)",
    ),
    (
        "window-shadow-backdrop",
        "rgba(0, 0, 0, 0.16)",
        "rgba(0, 0, 0, 0.35)",
    ),
    // Round window buttons, as GTK 4 draws them under GNOME: a circle of
    // the glyph's color at about 10 % (15 % under the pointer, 28 %
    // pressed).
    ("window-button-glyph", "#2e2e2e", "#e6e6e6"),
    (
        "window-button",
        "rgba(0, 0, 0, 0.08)",
        "rgba(255, 255, 255, 0.10)",
    ),
    (
        "window-button-hover",
        "rgba(0, 0, 0, 0.13)",
        "rgba(255, 255, 255, 0.15)",
    ),
    (
        "window-button-pressed",
        "rgba(0, 0, 0, 0.24)",
        "rgba(255, 255, 255, 0.28)",
    ),
    // Accents.
    // Sheets and their controls, measured from NetNewsWire's Add Feed and
    // Add Folder sheets in dark mode (the light values are AppKit's
    // window, text field and push button colors).
    ("sheet-bg", "#f0f0f0", "#282624"),
    ("field-bg", "#ffffff", "#1a1919"),
    (
        "field-border",
        "rgba(0, 0, 0, 0.14)",
        "rgba(255, 255, 255, 0.09)",
    ),
    ("control-bg", "#ffffff", "#393633"),
    ("control-hover", "#f7f7f7", "#423f3c"),
    ("control-pressed", "#e4e4e4", "#4c4946"),
    ("control-disabled", "#f6f6f6", "#2f2d2a"),
    (
        "control-shadow",
        "rgba(0, 0, 0, 0.18)",
        "rgba(0, 0, 0, 0.30)",
    ),
    (
        "label-disabled",
        "rgba(0, 0, 0, 0.26)",
        "rgba(255, 255, 255, 0.24)",
    ),
    ("sheet-label", "#262626", "#dcdcdc"),
    // Menus: Tahoe's menu material over a dark window measures #474644
    // (the + menu); its rim is a lighter hairline. Solid: GTK has no
    // blur, and text showing through unblurred reads as a glitch.
    ("menu-bg", "#f2f2f2", "#474644"),
    (
        "menu-rim",
        "rgba(0, 0, 0, 0.13)",
        "rgba(255, 255, 255, 0.16)",
    ),
    ("menu-label", "#1f1f1f", "#e3e3e3"),
    (
        "menu-separator",
        "rgba(0, 0, 0, 0.10)",
        "rgba(255, 255, 255, 0.11)",
    ),
    ("accent", "#086aee", "#5e9ef4"),
    ("unread-dot", "#086aee", "#5e9ef4"),
    ("star", "#eba100", "#f9c634"),
    ("today", "#ff8d28", "#ff9230"),
];

/// The `:root { --nnw-*: … }` block for the resolved light or dark state.
pub fn custom_properties(dark: bool) -> String {
    let mut css = String::from(":root {\n");
    for (name, light, dark_value) in PROPERTIES {
        let value = if dark { dark_value } else { light };
        css.push_str(&format!("  --nnw-{name}: {value};\n"));
    }
    css.push_str("}\n");
    css
}

/// The `--nnw-{name}` value in the light or dark state, for what draws
/// in code rather than from the sheet.
pub fn color(name: &str, dark: bool) -> Option<gtk::gdk::RGBA> {
    PROPERTIES
        .iter()
        .find(|(n, _, _)| *n == name)
        .and_then(|(_, light, dark_value)| {
            gtk::gdk::RGBA::parse(if dark { *dark_value } else { *light }).ok()
        })
}

/// Every `--nnw-*` name this module defines, for the sheet coverage test.
#[cfg(test)]
pub(crate) fn property_names() -> impl Iterator<Item = &'static str> {
    PROPERTIES.iter().map(|(name, _, _)| *name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_hex6(s: &str) -> bool {
        s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
    }

    #[test]
    fn palette_slots_are_strict_hex_in_both_modes() {
        // vir-gtk splices these into its base sheet as `#rrggbb` tokens.
        for dark in [false, true] {
            let p = palette(dark);
            for slot in [
                p.bg,
                p.bg_window,
                p.bg_view,
                p.bg_header,
                p.bg_card,
                p.fg,
                p.fg_dim,
                p.heading,
                p.accent,
                p.on_accent,
                p.grid,
                p.warn,
                p.err,
                p.ok,
                p.bg_raised,
            ] {
                assert!(is_hex6(slot), "{slot} is not #rrggbb");
            }
        }
    }

    #[test]
    fn accent_and_star_match_netnewswire_assets() {
        // AccentColor.colorset and StarColor.colorset, converted to hex.
        assert_eq!(palette(false).accent, "#086aee");
        assert_eq!(palette(true).accent, "#5e9ef4");
        let star = PROPERTIES.iter().find(|(n, _, _)| *n == "star").unwrap();
        assert_eq!((star.1, star.2), ("#eba100", "#f9c634"));
    }

    #[test]
    fn colors_parse_in_both_modes() {
        let tint = color("scroll-edge-tint", true).unwrap();
        assert!((tint.alpha() - 0.8).abs() < 1e-6);
        assert!(color("scroll-edge-tint", false).is_some());
        assert!(color("no-such-color", true).is_none());
    }

    #[test]
    fn custom_properties_cover_every_name_once() {
        let css = custom_properties(true);
        assert!(css.starts_with(":root {"));
        let mut seen = std::collections::HashSet::new();
        for name in property_names() {
            assert!(seen.insert(name), "--nnw-{name} defined twice");
            assert!(css.contains(&format!("--nnw-{name}: ")));
        }
    }
}
