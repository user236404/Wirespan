// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The choices the Settings window's Appearance and Timeline panes offer
//! for this look's own settings (`settings.rs`).

/// `(nick, label)` pairs for the window-buttons row.
/// The "mac" nick predates the round style; it keeps its name so the
/// setting carries over.
pub(crate) const WINDOW_BUTTONS: &[(&str, &str)] =
    &[("desktop", "Desktop"), ("mac", "Round, on the left")];

/// `(nick, label)` pairs for the thumbnails row, as NetNewsWire names them.
pub(crate) const THUMBNAILS: &[(&str, &str)] =
    &[("none", "None"), ("small", "Small"), ("large", "Large")];

#[cfg(test)]
mod tests {
    use super::super::keys;
    use gtk::gio;
    use gtk::prelude::*;

    /// Memory-backed settings, so nothing touches dconf.
    fn test_settings() -> Option<gio::Settings> {
        let source = gio::SettingsSchemaSource::from_directory(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()?
                .join("data"),
            None,
            true,
        )
        .ok()?;
        let schema = source.lookup(crate::preferences::APP_ID, true)?;
        Some(gio::Settings::new_full(
            &schema,
            Some(&gio::memory_settings_backend_new()),
            None,
        ))
    }

    #[test]
    fn schema_defaults() {
        let Some(settings) = test_settings() else {
            return;
        };
        assert!(
            settings
                .settings_schema()
                .is_some_and(|s| !s.has_key("appearance"))
        );
        assert_eq!(settings.string(keys::WINDOW_BUTTONS), "desktop");
        assert!(settings.boolean(keys::ROUNDED_CORNERS));
        assert!(settings.boolean(keys::SIDEBAR_GLOW));
        assert_eq!(settings.string(keys::TIMELINE_THUMBNAILS), "none");
        assert!(settings.boolean(keys::GLASS));
        assert_eq!(settings.string(keys::GLASS_WALLPAPER), "");
        assert!(settings.boolean(keys::SEE_THROUGH_TOOLBARS));
    }
}
