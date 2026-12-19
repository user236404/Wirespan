// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The appearance's stylesheet, on its own rung of vir-gtk's provider
//! ladder: `USER + 3`, above vir-gtk's base sheet (`USER + 1`) and
//! Viaduct's `APP_SHEET` (`USER + 2`), below vir-gtk's style-scope rung
//! (`USER + 4`). Both lower sheets stay installed underneath and take this
//! appearance's palette, so anything the sheet doesn't restate (dialogs,
//! menus, preferences) still follows it.

use vir_gtk::style::StyleManager;

/// The sheet itself. Sizes are NetNewsWire's points written as CSS px
/// (GTK's `pt` is 4/3 px). No `font-family` here: the family comes from
/// `preferences.rs`'s font provider (house rule, spec.md §12.4).
const SHEET: &str = include_str!("nnw.css");

fn rung() -> StyleManager {
    StyleManager::at_priority(gtk::STYLE_PROVIDER_PRIORITY_USER + 3)
}

/// The full sheet for a resolved light or dark state: the `--nnw-*`
/// custom properties, then the rules.
pub fn sheet(dark: bool) -> String {
    format!("{}{}", super::palette::custom_properties(dark), SHEET)
}

/// Install the sheet when the appearance is selected, remove it when not.
/// Called from `theme.rs::apply` on startup, on every dark/light flip, and
/// on every appearance change.
pub fn apply(dark: bool) {
    if super::enabled() {
        rung().install(&sheet(dark));
    } else {
        rung().remove();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `var(--prefix-name)` reference in `css`.
    fn var_refs<'a>(css: &'a str, prefix: &str) -> Vec<&'a str> {
        let needle = format!("var(--{prefix}-");
        css.match_indices(&needle)
            .map(|(i, _)| {
                let rest = &css[i + needle.len()..];
                let end = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
                    .unwrap_or(rest.len());
                &rest[..end]
            })
            .collect()
    }

    /// GTK parses the whole sheet, in both modes, without one error: a
    /// declaration GTK rejects is dropped silently at run time.
    #[gtk::test]
    fn sheet_parses_cleanly() {
        if gtk::init().is_err() {
            return; // no display to test against
        }
        for dark in [false, true] {
            let provider = gtk::CssProvider::new();
            let errors = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            {
                let errors = errors.clone();
                provider.connect_parsing_error(move |_, section, error| {
                    errors
                        .borrow_mut()
                        .push(format!("{}: {error}", section.to_str()));
                });
            }
            provider.load_from_string(&sheet(dark));
            assert!(errors.borrow().is_empty(), "{:#?}", errors.borrow());
        }
    }

    #[test]
    fn sheet_sets_no_font_family() {
        assert!(!SHEET.contains("font-family"));
    }

    #[test]
    fn every_nnw_variable_is_defined() {
        let defined: Vec<&str> = crate::nnw::palette::property_names().collect();
        for name in var_refs(SHEET, "nnw") {
            assert!(
                defined.contains(&name),
                "--nnw-{name} is used but not defined"
            );
        }
    }

    #[test]
    fn every_palette_variable_is_a_vir_gtk_slot() {
        let props = crate::nnw::palette::palette(false).to_css_custom_properties();
        for name in var_refs(SHEET, "c") {
            assert!(
                props.contains(&format!("--c-{name}:")),
                "--c-{name} is not a vir-gtk palette slot"
            );
        }
    }

    // `#[gtk::test]`: parsing needs an initialized GTK (see `ui::rows`).
    #[gtk::test]
    fn sheet_parses_without_errors_in_both_modes() {
        for dark in [false, true] {
            let errors = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let provider = gtk::CssProvider::new();
            let sink = errors.clone();
            provider.connect_parsing_error(move |_, section, error| {
                sink.borrow_mut()
                    .push(format!("{}: {}", section.to_str(), error.message()));
            });
            provider.load_from_string(&sheet(dark));
            assert!(
                errors.borrow().is_empty(),
                "CSS errors: {:?}",
                errors.borrow()
            );
        }
    }
}
