// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The appearance's stylesheet, on its own rung of vir-gtk's provider
//! ladder: `USER + 3`, above vir-gtk's base sheet (`USER + 1`) and
//! Viaduct's `APP_SHEET` (`USER + 2`), below vir-gtk's style-scope rung
//! (`USER + 4`). Both lower sheets stay installed underneath and take this
//! appearance's palette, so anything the sheet doesn't restate (dialogs,
//! menus, preferences) still follows it.

use gtk::prelude::SettingsExt;
use vir_gtk::style::StyleManager;

/// The sheet itself. Sizes are NetNewsWire's points written as CSS px
/// (GTK's `pt` is 4/3 px). No `font-family` here: the family comes from
/// `preferences.rs`'s font provider (house rule, spec.md §12.4).
const SHEET: &str = include_str!("nnw.css");

fn rung() -> StyleManager {
    StyleManager::at_priority(gtk::STYLE_PROVIDER_PRIORITY_USER + 3)
}

/// With the `rounded-corners` setting off: square corners on what the
/// sheet rounds as a window or a panel (windows, sheets, dialogs, the
/// glass rim, menus and pop-up panels, grouped lists, toasts, the video
/// well). Controls keep their shapes: buttons, fields, the selection,
/// badges and avatars. Each selector restates one in [`SHEET`] at the same
/// specificity, so coming after it wins.
const SQUARE: &str = "
window.nnw.csd,
window.nnw-sheet.csd,
window.nnw-dialog.csd,
window.nnw-dialog.nnw-glass-window.csd,
.nnw-rim,
popover > contents,
popover.menu > contents,
dropdown > popover > contents,
popover.nnw-menu > contents,
list.boxed-list,
.card,
.toast,
window.nnw-dialog list.boxed-list,
.nnw-video-well {
  border-radius: 0;
}
";

/// The full sheet for a resolved light or dark state: the `--nnw-*`
/// custom properties, then the rules, then [`SQUARE`] unless `rounded`.
pub fn sheet(dark: bool, rounded: bool) -> String {
    let square = if rounded { "" } else { SQUARE };
    format!(
        "{}{}{}",
        super::palette::custom_properties(dark),
        SHEET,
        square
    )
}

/// Whether windows and panels draw rounded: the `rounded-corners`
/// setting, on when there are no settings.
pub fn rounded() -> bool {
    crate::preferences::settings()
        .map(|s| s.boolean(super::keys::ROUNDED_CORNERS))
        .unwrap_or(true)
}

/// Install the sheet. Called from `theme.rs::apply` on startup and on
/// every dark/light flip.
pub fn apply(dark: bool) {
    rung().install(&sheet(dark, rounded()));
}

/// Re-install the sheet when `rounded-corners` changes, so open windows
/// square or round their corners at once. Called once, at startup.
pub fn follow_rounded_corners() {
    if let Some(settings) = crate::preferences::settings() {
        settings.connect_changed(Some(super::keys::ROUNDED_CORNERS), |_, _| {
            apply(crate::theme::is_dark())
        });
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
        for (dark, rounded) in [(false, true), (true, true), (false, false), (true, false)] {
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
            provider.load_from_string(&sheet(dark, rounded));
            assert!(errors.borrow().is_empty(), "{:#?}", errors.borrow());
        }
    }

    /// The selectors [`SQUARE`] restates, one per line.
    fn square_selectors() -> Vec<&'static str> {
        SQUARE
            .lines()
            .map(|line| {
                line.trim()
                    .trim_end_matches(',')
                    .trim_end_matches('{')
                    .trim()
            })
            .filter(|line| !line.is_empty() && !line.contains(':') && *line != "}")
            .collect()
    }

    /// Every selector [`SQUARE`] squares is one the sheet rounds, written
    /// the same way, so the square rule keeps matching (and winning) when
    /// the sheet changes.
    #[test]
    fn square_restates_rounded_rules() {
        let selectors = square_selectors();
        assert!(selectors.len() >= 10, "{selectors:?}");
        for selector in selectors {
            let rounded = SHEET.split('}').any(|rule| {
                let Some((head, body)) = rule.split_once('{') else {
                    return false;
                };
                let head_has = head
                    .lines()
                    .filter(|l| {
                        !l.trim_start().starts_with("/*") && !l.trim_start().starts_with('*')
                    })
                    .flat_map(|l| l.split(','))
                    .any(|s| s.trim() == selector);
                head_has && body.contains("border-radius") && !body.contains("border-radius: 0;")
            });
            assert!(rounded, "{selector} rounds nothing in nnw.css");
        }
    }

    /// Controls keep their shapes with corners off: no button, field,
    /// selection row, badge or avatar is squared.
    #[test]
    fn square_leaves_controls_alone() {
        for selector in square_selectors() {
            for control in [
                "button", "entry", "row", "badge", "avatar", "check", "slider",
            ] {
                assert!(!selector.contains(control), "{selector} squares a control");
            }
        }
    }

    /// Off appends the square rules after everything else; on leaves the
    /// sheet as it is.
    #[test]
    fn rounded_setting_picks_the_sheet() {
        for dark in [false, true] {
            assert!(!sheet(dark, true).contains(SQUARE));
            assert!(sheet(dark, false).ends_with(SQUARE));
            assert!(sheet(dark, false).starts_with(&sheet(dark, true)));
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
        for (dark, rounded) in [(false, true), (true, true), (false, false), (true, false)] {
            let errors = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let provider = gtk::CssProvider::new();
            let sink = errors.clone();
            provider.connect_parsing_error(move |_, section, error| {
                sink.borrow_mut()
                    .push(format!("{}: {}", section.to_str(), error.message()));
            });
            provider.load_from_string(&sheet(dark, rounded));
            assert!(
                errors.borrow().is_empty(),
                "CSS errors: {:?}",
                errors.borrow()
            );
        }
    }
}
