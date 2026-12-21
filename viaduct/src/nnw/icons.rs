// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The appearance's glyphs: Phosphor Icons v2.0.8 (MIT), standing in for
//! the SF Symbols NetNewsWire names (no Apple artwork is used). Bundled in
//! the icon GResource (`data/icons/viaduct.gresource.xml`, files in
//! `data/icons/nnw/`); the `nnw-` prefix keeps icon themes from
//! overriding them.
//!
//! Each constant notes the SF Symbol it replaces. Most toolbar and status
//! bar glyphs use Phosphor's bold weight, closest to the stroke of SF
//! Symbols at toolbar size (1.5pt); the denser ones (the reader view page,
//! the sidebar toggle) and the sidebar's use the regular and fill weights.

/// `sidebar.left`
pub const TOGGLE_SIDEBAR: &str = "nnw-sidebar-simple-symbolic";
/// `arrow.clockwise`
pub const REFRESH: &str = "nnw-arrow-clockwise-symbolic";
/// `plus`
pub const ADD: &str = "nnw-plus-symbolic";
/// `chevron.down` (menus' disclosure)
pub const CHEVRON_DOWN: &str = "nnw-caret-down-symbolic";
/// `chevron.up.chevron.down` (pop-up buttons)
pub const CHEVRON_UP_DOWN: &str = "nnw-caret-up-down-symbolic";
/// `checkmark.circle` (mark all as read)
pub const MARK_ALL_READ: &str = "nnw-check-circle-symbolic";
/// `line.3.horizontal.decrease` (hide read articles)
pub const FILTER: &str = "nnw-funnel-simple-symbolic";
/// `circle` (mark unread: the article is read)
pub const READ: &str = "nnw-circle-symbolic";
/// `largecircle.fill.circle` (mark read: the article is unread)
pub const UNREAD: &str = "nnw-record-symbolic";
/// `star`
pub const STAR: &str = "nnw-star-symbolic";
/// `star.fill`
pub const STAR_FILL: &str = "nnw-star-fill-symbolic";
/// `chevron.down.circle` (next unread)
pub const NEXT_UNREAD: &str = "nnw-caret-circle-down-symbolic";
/// `doc.richtext` (reader view)
pub const READER_VIEW: &str = "nnw-article-symbolic";
/// `square.and.arrow.up` (share)
pub const SHARE: &str = "nnw-export-symbolic";
/// `safari` (open in browser)
pub const OPEN_IN_BROWSER: &str = "nnw-compass-symbolic";
/// `magnifyingglass`
pub const SEARCH: &str = "nnw-magnifying-glass-symbolic";
/// `gearshape.fill` (status bar menu)
pub const GEAR: &str = "nnw-gear-fill-symbolic";
/// `sun.max.fill` (Today)
pub const TODAY: &str = "nnw-sun-fill-symbolic";
/// `largecircle.fill.circle` (All Unread)
pub const ALL_UNREAD: &str = "nnw-radio-button-fill-symbolic";
/// `folder`
pub const FOLDER: &str = "nnw-folder-simple-symbolic";
/// `chevron.right` (disclosure)
pub const CHEVRON_RIGHT: &str = "nnw-caret-right-symbolic";
/// `minus`: the theme menu's steppers.
pub const WINDOW_MINIMIZE: &str = "nnw-minus-symbolic";
/// `gearshape` (Settings: General)
pub const SETTINGS_GENERAL: &str = "nnw-gear-symbolic";
/// NetNewsWire's own Appearance glyph (Settings: Appearance)
pub const SETTINGS_APPEARANCE: &str = "nnw-palette-symbolic";
/// `list.bullet.rectangle` (Settings: Timeline)
pub const SETTINGS_TIMELINE: &str = "nnw-list-bullets-symbolic";
/// `gearshape.2` (Settings: Advanced)
pub const SETTINGS_ADVANCED: &str = "nnw-sliders-horizontal-symbolic";
/// `at` (Settings: Accounts)
pub const SETTINGS_ACCOUNTS: &str = "nnw-at-symbolic";

#[cfg(test)]
pub(crate) const ALL: &[&str] = &[
    TOGGLE_SIDEBAR,
    REFRESH,
    ADD,
    CHEVRON_DOWN,
    CHEVRON_UP_DOWN,
    MARK_ALL_READ,
    FILTER,
    READ,
    UNREAD,
    STAR,
    STAR_FILL,
    NEXT_UNREAD,
    READER_VIEW,
    SHARE,
    OPEN_IN_BROWSER,
    SEARCH,
    GEAR,
    TODAY,
    ALL_UNREAD,
    FOLDER,
    CHEVRON_RIGHT,
    WINDOW_MINIMIZE,
    SETTINGS_GENERAL,
    SETTINGS_APPEARANCE,
    SETTINGS_TIMELINE,
    SETTINGS_ADVANCED,
    SETTINGS_ACCOUNTS,
];

#[cfg(test)]
mod tests {
    use super::*;

    fn data(path: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../data/icons")
            .join(path)
    }

    /// Every glyph the appearance names is in the bundle, every `nnw-`
    /// alias in the bundle is one it names, and each file exists.
    #[test]
    fn every_glyph_is_bundled_and_every_bundled_glyph_is_named() {
        let manifest =
            std::fs::read_to_string(data("viaduct.gresource.xml")).expect("manifest readable");
        for name in ALL {
            let entry =
                format!("alias=\"{name}.svg\" preprocess=\"xml-stripblanks\">nnw/{name}.svg<");
            assert!(manifest.contains(&entry), "bundle must carry {name}");
            assert!(
                data(&format!("nnw/{name}.svg")).is_file(),
                "{name}.svg missing"
            );
        }
        assert_eq!(manifest.matches("alias=\"nnw-").count(), ALL.len());
    }
}
