// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! The sidebar glow. On macOS 26 the timeline runs on under the sidebar's
//! glass, so the sidebar's edge picks up a soft tint from the timeline
//! rows beside it: blue next to the selected row, a favicon's color next
//! to its article.
//!
//! This is the lightweight version: no capture of the timeline, no blur.
//! A layer under the sidebar's content (so text and selections draw over
//! it) paints, for each visible timeline row, a radial gradient from the
//! sidebar's right edge at that row's height, in the row's color: the
//! selection's when the row is selected in a focused timeline, otherwise
//! the dominant color of its feed icon. Gray icons add nothing.
//!
//! The tint keeps the sidebar's own lightness and takes the source's hue
//! (glass shifts the hue more than the brightness). Measured beside the
//! selected row in the reference screenshots: #EDECED becomes #E4E9F7 at
//! the edge in light mode, #292727 becomes #282C36 in dark, fading out
//! about a third of the way across. The `sidebar-glow` setting turns it
//! off, live.

use std::cell::RefCell;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

use super::timeline::TimelineRow;

/// How far across the sidebar the tint reaches, as a share of its width.
const REACH: f32 = 0.42;
/// How far above and below a row's center its tint reaches, in rows: the
/// selection's band reaches further than a 48pt icon's.
const SELECTED_SPREAD: f32 = 1.4;
const ICON_SPREAD: f32 = 1.0;
/// Sources less saturated than this (gray or black-and-white icons) add
/// no tint.
const MIN_SATURATION: f32 = 0.2;

/// How the tint is drawn in one color scheme.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    /// The sidebar's background lightness (HSL).
    lightness: f32,
    /// Lightness added to the tint over the background's.
    lift: f32,
    /// The tint's saturation for a fully saturated source.
    saturation: f32,
    /// Opacity at the edge beside the selected row.
    selected_alpha: f32,
    /// Opacity at the edge beside a row's icon.
    icon_alpha: f32,
}

const LIGHT: Look = Look {
    // #ECECEC.
    lightness: 0.925,
    lift: 0.0,
    saturation: 1.0,
    selected_alpha: 0.5,
    icon_alpha: 0.22,
};

const DARK: Look = Look {
    // #2A2928.
    lightness: 0.161,
    lift: 0.12,
    saturation: 0.6,
    selected_alpha: 0.25,
    icon_alpha: 0.12,
};

/// The selection colors (palette `selection`), the glow's source beside
/// the selected row.
const SELECTION_LIGHT: [u8; 3] = [0x00, 0x55, 0xd1];
const SELECTION_DARK: [u8; 3] = [0x3f, 0x79, 0xc8];

fn hsl(rgb: [u8; 3]) -> (f32, f32, f32) {
    let [r, g, b] = rgb.map(|c| f32::from(c) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d == 0.0 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, s.min(1.0), l)
}

fn from_hsl(h: f32, s: f32, l: f32) -> [f32; 3] {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r + m, g + m, b + m]
}

/// The tint for `source` in `look`, or `None` for a gray source.
fn tint(source: [u8; 3], look: Look) -> Option<[f32; 3]> {
    let (h, s, l) = hsl(source);
    // Near-black and near-white sources read as gray whatever their
    // nominal saturation.
    if s < MIN_SATURATION || !(0.08..=0.92).contains(&l) {
        return None;
    }
    let lightness = (look.lightness + look.lift).min(1.0);
    Some(from_hsl(h, (s * 1.1).min(1.0) * look.saturation, lightness))
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct SidebarGlow {
        /// The timeline whose rows tint the sidebar.
        pub list: glib::WeakRef<gtk::ListView>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SidebarGlow {
        const NAME: &'static str = "NnwSidebarGlow";
        type Type = super::SidebarGlow;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("nnw-glow");
        }
    }

    impl ObjectImpl for SidebarGlow {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_can_target(false);
            obj.set_can_focus(false);
            obj.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl WidgetImpl for SidebarGlow {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            // It takes whatever the sidebar has and asks for nothing.
            (0, 0, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            if !super::enabled() {
                return;
            }
            let Some(list) = self.list.upgrade() else {
                return;
            };
            let width = obj.width() as f32;
            let height = obj.height() as f32;
            if width <= 0.0 || height <= 0.0 {
                return;
            }
            let dark = crate::theme::is_dark();
            let look = if dark { DARK } else { LIGHT };
            let selection = if dark {
                SELECTION_DARK
            } else {
                SELECTION_LIGHT
            };
            let focused = list.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN);

            // Rows count only while they are in the timeline's viewport.
            let viewport = list
                .parent()
                .and_then(|scroller| scroller.compute_bounds(&*obj));
            let (top, bottom) = viewport
                .map(|r| (r.y(), r.y() + r.height()))
                .unwrap_or((0.0, height));

            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, width, height));
            let mut child = list.first_child();
            while let Some(item) = child {
                child = item.next_sibling();
                let Some(row) = item.first_child().and_downcast::<TimelineRow>() else {
                    continue;
                };
                let Some(bounds) = item.compute_bounds(&*obj) else {
                    continue;
                };
                let center = bounds.y() + bounds.height() / 2.0;
                if center < top || center > bottom {
                    continue;
                }
                let selected = focused && item.state_flags().contains(gtk::StateFlags::SELECTED);
                let (source, alpha, spread) = if selected {
                    (Some(selection), look.selected_alpha, SELECTED_SPREAD)
                } else {
                    (row.glow_color(), look.icon_alpha, ICON_SPREAD)
                };
                let Some(color) = source.and_then(|source| tint(source, look)) else {
                    continue;
                };
                draw(
                    snapshot,
                    width,
                    center,
                    bounds.height() * spread,
                    color,
                    alpha,
                );
            }
            snapshot.pop();
        }
    }
}

/// One row's tint: a radial gradient centered on the sidebar's right
/// edge at the row's height, reaching `v_radius` above and below.
fn draw(
    snapshot: &gtk::Snapshot,
    width: f32,
    center: f32,
    v_radius: f32,
    color: [f32; 3],
    alpha: f32,
) {
    let h_radius = width * REACH;
    let [r, g, b] = color;
    let at = |a: f32| gdk::RGBA::new(r, g, b, alpha * a);
    // A smooth falloff: most of the tint near the edge, a long soft tail.
    let stops = [
        gsk::ColorStop::new(0.0, at(1.0)),
        gsk::ColorStop::new(0.35, at(0.55)),
        gsk::ColorStop::new(0.7, at(0.15)),
        gsk::ColorStop::new(1.0, at(0.0)),
    ];
    let bounds = graphene::Rect::new(
        width - h_radius,
        center - v_radius,
        h_radius,
        2.0 * v_radius,
    );
    snapshot.append_radial_gradient(
        &bounds,
        &graphene::Point::new(width, center),
        h_radius,
        v_radius,
        0.0,
        1.0,
        &stops,
    );
}

glib::wrapper! {
    pub struct SidebarGlow(ObjectSubclass<imp::SidebarGlow>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

thread_local! {
    static INSTANCE: RefCell<glib::WeakRef<SidebarGlow>> = RefCell::default();
}

/// Whether the `sidebar-glow` setting is on.
fn enabled() -> bool {
    crate::preferences::settings()
        .map(|s| s.boolean(super::keys::SIDEBAR_GLOW))
        .unwrap_or(true)
}

/// Repaint the glow (a row's icon or color changed).
pub(crate) fn invalidate() {
    INSTANCE.with(|instance| {
        if let Some(glow) = instance.borrow().upgrade() {
            glow.queue_draw();
        }
    });
}

/// Put the glow under the sidebar's content and keep it in step with the
/// timeline: scrolling, selection, focus, the setting and the color
/// scheme.
pub fn install(sidebar: &impl IsA<gtk::Widget>, timeline: &gtk::ListView) {
    let glow: SidebarGlow = glib::Object::new();
    glow.imp().list.set(Some(timeline));
    // First child: the sidebar's BinLayout stacks its children, so this
    // draws over its background and under everything else.
    glow.insert_after(sidebar.as_ref(), None::<&gtk::Widget>);
    INSTANCE.with(|instance| instance.borrow().set(Some(&glow)));

    let redraw = {
        let glow = glow.downgrade();
        move || {
            if let Some(glow) = glow.upgrade() {
                glow.queue_draw();
            }
        }
    };
    if let Some(adjustment) = timeline.vadjustment() {
        let redraw = redraw.clone();
        adjustment.connect_value_changed(move |_| redraw());
    }
    if let Some(model) = timeline.model() {
        let redraw_selection = redraw.clone();
        model.connect_selection_changed(move |_, _, _| redraw_selection());
        let redraw_items = redraw.clone();
        model.connect_items_changed(move |_, _, _, _| redraw_items());
    }
    {
        let redraw = redraw.clone();
        timeline.connect_state_flags_changed(move |_, _| redraw());
    }
    if let Some(settings) = crate::preferences::settings() {
        let redraw = redraw.clone();
        settings.connect_changed(Some(super::keys::SIDEBAR_GLOW), move |_, _| redraw());
    }
    {
        // Repaint in the other scheme's tint.
        let redraw = redraw.clone();
        crate::theme::connect_dark_changed(&glow, move |_| redraw());
    }
    super::connect_appearance_changed(redraw);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_u8(color: [f32; 3]) -> [u8; 3] {
        color.map(|c| (c * 255.0).round() as u8)
    }

    fn over(base: [u8; 3], tint: [f32; 3], alpha: f32) -> [u8; 3] {
        let tint = to_u8(tint);
        [0, 1, 2].map(|i| {
            (f32::from(base[i]) * (1.0 - alpha) + f32::from(tint[i]) * alpha).round() as u8
        })
    }

    fn close(a: [u8; 3], b: [u8; 3], tolerance: u8) -> bool {
        (0..3).all(|i| a[i].abs_diff(b[i]) <= tolerance)
    }

    #[test]
    fn hsl_round_trips() {
        for rgb in [[0x00, 0x55, 0xd1], [0xff, 0x8d, 0x28], [0x12, 0x34, 0x56]] {
            let (h, s, l) = hsl(rgb);
            assert!(close(to_u8(from_hsl(h, s, l)), rgb, 1), "{rgb:?}");
        }
    }

    /// Beside the selected row the edge comes out as measured in the
    /// reference screenshots.
    #[test]
    fn the_selection_tint_matches_the_screenshots() {
        let light = tint(SELECTION_LIGHT, LIGHT).unwrap();
        let edge = over([0xec, 0xec, 0xec], light, LIGHT.selected_alpha);
        assert!(close(edge, [0xe4, 0xe9, 0xf7], 4), "light edge {edge:02x?}");
        let dark = tint(SELECTION_DARK, DARK).unwrap();
        let edge = over([0x2a, 0x29, 0x28], dark, DARK.selected_alpha);
        assert!(close(edge, [0x28, 0x2c, 0x36], 4), "dark edge {edge:02x?}");
    }

    #[test]
    fn gray_and_extreme_sources_add_nothing() {
        assert!(tint([0x80, 0x80, 0x80], LIGHT).is_none());
        assert!(tint([0x00, 0x00, 0x00], LIGHT).is_none());
        assert!(tint([0xff, 0xff, 0xff], DARK).is_none());
        assert!(tint([0xe0, 0x20, 0x20], DARK).is_some());
    }

    /// The tint keeps the sidebar's lightness (lifted in dark mode), so a
    /// glow never darkens or brightens the sidebar much.
    #[test]
    fn the_tint_keeps_the_sidebars_lightness() {
        for source in [[0xe0, 0x20, 0x20], [0x20, 0xa0, 0x40], SELECTION_LIGHT] {
            let (_, _, l) = hsl(to_u8(tint(source, LIGHT).unwrap()));
            assert!((l - LIGHT.lightness).abs() < 0.02, "{source:?}: {l}");
            let (_, _, l) = hsl(to_u8(tint(source, DARK).unwrap()));
            assert!(
                (l - (DARK.lightness + DARK.lift)).abs() < 0.02,
                "{source:?}: {l}"
            );
        }
    }
}
