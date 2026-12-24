// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The appearance's stylesheets, in two layers over whatever the desktop
//! and its GTK theme bring: `base.css` draws GTK's own widgets as AppKit
//! draws its, and `nnw.css` shapes NetNewsWire's parts on top.
//!
//! GTK asks its style providers in the order of their priority, and the
//! first to set a property wins, however exact the others' selectors are.
//! So `base.css` can state everything about a plain button without ever
//! getting in the way of a toolbar's.

use std::cell::Cell;

use gtk::prelude::*;

/// Over the desktop's own `gtk.css`, which GTK reads at `USER`.
const BASE_PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER + 1;
const SHEET_PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER + 2;

/// GTK's own widgets. No `font-family` in either sheet: the family comes
/// from `preferences.rs`'s font provider (house rule, spec.md §12.4).
const BASE: &str = include_str!("base.css");

/// NetNewsWire's parts. Sizes are its points written as CSS px (GTK's `pt`
/// is 4/3 px).
const SHEET: &str = include_str!("nnw.css");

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

/// The X that closes a window, 10 px wide instead of 8. On Windows the
/// icon is GTK's own, whose X is smaller than the two signs beside it.
/// The button around it keeps its size.
#[cfg(windows)]
const CLOSE: &str = "
.nnw-toolbar windowcontrols:not(.nnw-round) > button.close > image,
window.nnw-dialog windowcontrols:not(.nnw-round) > button.close > image {
  -gtk-icon-size: 20px;
}
";
#[cfg(not(windows))]
const CLOSE: &str = "";

/// The lower layer: the colors for light or dark, then `base.css`.
fn base(dark: bool) -> String {
    super::palette::custom_properties(dark) + BASE
}

/// The upper layer: `nnw.css`, [`CLOSE`], then [`SQUARE`] unless `rounded`.
fn sheet(rounded: bool) -> String {
    let square = if rounded { "" } else { SQUARE };
    format!("{SHEET}{CLOSE}{square}")
}

/// Whether windows and panels draw rounded: the `rounded-corners`
/// setting, on when there are no settings.
pub fn rounded() -> bool {
    crate::preferences::settings()
        .map(|s| s.boolean(super::keys::ROUNDED_CORNERS))
        .unwrap_or(true)
}

/// The two layers' providers, on the display since the first [`apply`].
struct Layers {
    base: gtk::CssProvider,
    sheet: gtk::CssProvider,
    /// What each carries now, so that only the one that changes is read
    /// again.
    dark: Cell<Option<bool>>,
    rounded: Cell<Option<bool>>,
}

impl Layers {
    fn on(display: &gtk::gdk::Display) -> Self {
        let layer = |priority| {
            let provider = gtk::CssProvider::new();
            gtk::style_context_add_provider_for_display(display, &provider, priority);
            provider
        };
        Self {
            base: layer(BASE_PRIORITY),
            sheet: layer(SHEET_PRIORITY),
            dark: Cell::new(None),
            rounded: Cell::new(None),
        }
    }
}

/// Dress the display for light or dark, with round or square corners.
fn apply() {
    thread_local! {
        static LAYERS: std::cell::OnceCell<Layers> = const { std::cell::OnceCell::new() };
    }
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    LAYERS.with(|layers| {
        let layers = layers.get_or_init(|| Layers::on(&display));
        let (dark, rounded) = (crate::theme::is_dark(), rounded());
        if layers.rounded.replace(Some(rounded)) != Some(rounded) {
            layers.sheet.load_from_string(&sheet(rounded));
        }
        if layers.dark.replace(Some(dark)) != Some(dark) {
            layers.base.load_from_string(&base(dark));
        }
    });
}

/// Put the sheets on the display, and keep them in step with the desktop's
/// light or dark and with the `rounded-corners` setting. Called once, at
/// startup, after [`crate::theme::init`].
pub fn install() {
    apply();
    let settings = gtk::Settings::default().expect("GtkSettings requires a display");
    crate::theme::connect_dark_changed(&settings, |_| apply());
    if let Some(settings) = crate::preferences::settings() {
        settings.connect_changed(Some(super::keys::ROUNDED_CORNERS), |_, _| apply());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GTK parses both sheets, in every state, without one error: a
    /// declaration GTK rejects is dropped silently at run time.
    #[gtk::test]
    fn the_sheets_parse_cleanly() {
        for css in [base(false), base(true), sheet(true), sheet(false)] {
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
            provider.load_from_string(&css);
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
        assert_eq!(sheet(true), format!("{SHEET}{CLOSE}"));
        assert!(sheet(false).starts_with(SHEET));
        assert!(sheet(false).ends_with(SQUARE));
    }

    #[test]
    fn the_sheets_set_no_font_family() {
        assert!(!BASE.contains("font-family"));
        assert!(!SHEET.contains("font-family"));
    }

    /// Every color comes from the palette, so nothing is left behind in
    /// dark or in light.
    #[test]
    fn every_variable_is_in_the_palette() {
        let defined: Vec<&str> = crate::nnw::palette::property_names().collect();
        for css in [BASE, SHEET] {
            for reference in css.split("var(--").skip(1) {
                let name = reference.split(')').next().unwrap_or_default();
                let known = name
                    .strip_prefix("nnw-")
                    .is_some_and(|name| defined.contains(&name));
                assert!(known, "--{name} is used but not defined");
            }
        }
        // The plain widgets have no color of their own at all.
        let rules: String = BASE
            .split("*/")
            .filter_map(|part| part.split("/*").next())
            .collect();
        assert!(!rules.contains('#') && !rules.contains("rgb"));
    }
}
