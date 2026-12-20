// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Preferences rows for the appearance: the Style choice (added to the
//! dialog's existing Appearance group) and a group of options that apply
//! only while this appearance is selected.

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use super::keys;
use crate::ui::rows;

/// `(nick, label)` pairs for the Style row.
pub(crate) const APPEARANCES: &[(&str, &str)] = &[
    ("viaduct", "Viaduct"),
    (super::APPEARANCE_NNW, "NetNewsWire (macOS)"),
];

/// `(nick, label)` pairs for the window-buttons row.
/// The "mac" nick predates the round style; it keeps its name so the
/// setting carries over.
pub(crate) const WINDOW_BUTTONS: &[(&str, &str)] =
    &[("mac", "Round, on the left"), ("desktop", "Desktop")];

/// `(nick, label)` pairs for the thumbnails row, as NetNewsWire names them.
pub(crate) const THUMBNAILS: &[(&str, &str)] =
    &[("none", "None"), ("small", "Small"), ("large", "Large")];

/// The Style row: Viaduct's own design or this one.
pub fn appearance_row(settings: &gio::Settings) -> gtk::ListBoxRow {
    enum_row(
        settings,
        keys::APPEARANCE,
        "Style",
        "Viaduct's own design, or NetNewsWire 7 on macOS. Colors change now; the layout changes the next time viaduct starts.",
        APPEARANCES,
    )
}

/// The group of options that only this appearance reads. Dimmed while
/// another style is selected.
pub fn group(settings: &gio::Settings) -> rows::Group {
    let group = rows::group(
        Some("NetNewsWire appearance"),
        Some("These apply when Style is NetNewsWire (macOS)."),
    );
    group.add(&enum_row(
        settings,
        keys::WINDOW_BUTTONS,
        "Window buttons",
        "Round close, minimize and maximize buttons on the left, or your desktop's own buttons.",
        WINDOW_BUTTONS,
    ));
    group.add(&switch_row(
        settings,
        keys::SIDEBAR_GLOW,
        "Sidebar glow",
        "Tint the sidebar's edge with the colors of the timeline beside it.",
    ));
    group.add(&switch_row(
        settings,
        keys::GLASS,
        "Glass",
        "Let light from your wallpaper through the sidebar and toolbar, as through frosted glass.",
    ));
    group.add(&super::glass::wallpaper_row(settings));
    group.add(&enum_row(
        settings,
        keys::TIMELINE_THUMBNAILS,
        "Thumbnails",
        "Each article's image in the timeline: small at the right of the text, or large under it.",
        THUMBNAILS,
    ));

    let widget = group.widget().clone();
    let sync = move |s: &gio::Settings| {
        widget.set_sensitive(s.string(keys::APPEARANCE) == super::APPEARANCE_NNW);
    };
    sync(settings);
    settings.connect_changed(Some(keys::APPEARANCE), move |s, _| sync(s));
    group
}

/// A drop-down row over an enum key: writes the chosen nick, and follows
/// writes made elsewhere (the same shape as the dialog's color-scheme row).
fn enum_row(
    settings: &gio::Settings,
    key: &'static str,
    title: &str,
    subtitle: &str,
    choices: &'static [(&'static str, &'static str)],
) -> gtk::ListBoxRow {
    let labels: Vec<&str> = choices.iter().map(|(_, label)| *label).collect();
    let (row, drop_down) = rows::combo_row(title, Some(subtitle), &labels);
    let index_of =
        move |nick: &str| choices.iter().position(|(n, _)| *n == nick).unwrap_or(0) as u32;
    drop_down.set_selected(index_of(&settings.string(key)));

    let settings_for_row = settings.clone();
    drop_down.connect_selected_notify(move |drop_down| {
        let Some((nick, _)) = choices.get(drop_down.selected() as usize) else {
            return;
        };
        if settings_for_row.string(key).as_str() != *nick
            && let Err(e) = settings_for_row.set_string(key, nick)
        {
            tracing::warn!(?e, key, "failed to write setting");
        }
    });

    settings.connect_changed(
        Some(key),
        glib::clone!(
            #[weak]
            drop_down,
            move |s, _| drop_down.set_selected(index_of(&s.string(key)))
        ),
    );
    row
}

fn switch_row(settings: &gio::Settings, key: &str, title: &str, subtitle: &str) -> gtk::ListBoxRow {
    let (row, switch) = rows::switch_row(title, Some(subtitle));
    settings.bind(key, &switch, "active").build();
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dialog tests' memory-backed settings, so nothing touches dconf.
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

    fn drop_down_in(row: &gtk::ListBoxRow) -> gtk::DropDown {
        fn find(widget: &gtk::Widget) -> Option<gtk::DropDown> {
            let mut next = widget.first_child();
            while let Some(child) = next {
                if let Ok(found) = child.clone().downcast::<gtk::DropDown>() {
                    return Some(found);
                }
                if let Some(found) = find(&child) {
                    return Some(found);
                }
                next = child.next_sibling();
            }
            None
        }
        find(row.upcast_ref()).expect("row has a DropDown")
    }

    #[test]
    fn schema_defaults_keep_viaducts_own_design() {
        let Some(settings) = test_settings() else {
            return;
        };
        assert_eq!(settings.string(keys::APPEARANCE), "viaduct");
        assert_eq!(settings.string(keys::WINDOW_BUTTONS), "mac");
        assert!(settings.boolean(keys::SIDEBAR_GLOW));
        assert_eq!(settings.string(keys::TIMELINE_THUMBNAILS), "none");
        assert!(settings.boolean(keys::GLASS));
        assert_eq!(settings.string(keys::GLASS_WALLPAPER), "");
    }

    #[gtk::test]
    fn style_row_writes_and_follows_the_setting() {
        let Some(settings) = test_settings() else {
            return;
        };
        let row = appearance_row(&settings);
        let drop_down = drop_down_in(&row);
        assert_eq!(drop_down.selected(), 0);

        drop_down.set_selected(1);
        assert_eq!(
            settings.string(keys::APPEARANCE),
            super::super::APPEARANCE_NNW
        );

        settings.set_string(keys::APPEARANCE, "viaduct").unwrap();
        assert_eq!(drop_down.selected(), 0);
    }

    #[gtk::test]
    fn group_is_dimmed_unless_this_style_is_selected() {
        let Some(settings) = test_settings() else {
            return;
        };
        let group = group(&settings);
        assert!(!group.widget().is_sensitive());
        settings
            .set_string(keys::APPEARANCE, super::super::APPEARANCE_NNW)
            .unwrap();
        assert!(group.widget().is_sensitive());
    }
}
