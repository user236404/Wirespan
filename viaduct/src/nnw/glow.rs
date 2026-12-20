// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! The sidebar glow. On macOS 26 the sidebar is glass, and the content
//! beside it reaches in under it: AppKit mirrors what sits next to a
//! sidebar into the space beneath it (a background extension) and the
//! glass blurs it. So the sidebar's edge takes on the colors of the
//! timeline beside it: blue next to the selected row, red next to a run
//! of red favicons, a photo's colors next to a large thumbnail.
//!
//! This draws the same thing from the timeline's own pixels. After a
//! frame in which the timeline changed, its picture (a `WidgetPaintable`,
//! which reuses the render nodes GTK already made) is rendered at an
//! eighth of its size. That small image is mirrored at the sidebar's
//! edge, blurred, and turned into a tint on the CPU, and the result is
//! drawn scaled up under the sidebar's content, so text and selections
//! draw over it. An eighth is plenty: the blur is 75 px, so nothing finer
//! survives it, and each capture touches only a few thousand pixels.
//!
//! What it costs, measured: about 2 ms a capture (most of it the render),
//! at most ten a second, and nothing while the timeline is still. The
//! capture renders in software (GSK's Cairo renderer): reading it back
//! from the GPU instead cost tens of megabytes and a dozen driver
//! threads. Between captures, scrolling slides the last layer along.
//!
//! Measured on the reference screenshots (taken at 2x; in points here):
//! - The blur's sigma is about 75pt. Beside a selected row 75pt tall,
//!   the tint is at half strength 50pt past the row and gone 150pt past.
//! - Across the sidebar it fades as exp(-d / 0.2w), d being the distance
//!   from the edge and w the sidebar's width; it is gone by 0.6w.
//! - In light mode mostly the content's color comes through: #ECECEC
//!   becomes #E1E7F9 beside the selection, while black icons darken the
//!   edge by a shade at most.
//! - In dark mode brighter content also lifts the edge a little: #2B2928
//!   becomes #292E38 beside the selection.
//!
//! The strengths below are fitted to those two colors with a realistic
//! selected row (white title lines and an icon over the blue, see the
//! tests): the text dilutes the blue, so a bare blue bar would come out
//! stronger than the screenshots.
//!
//! The `sidebar-glow` setting turns it off, live. It draws only in the
//! NetNewsWire appearance, whose sidebar color it is tuned against.

use std::cell::{Cell, RefCell};
use std::time::Instant;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

/// The capture's scale: an eighth of the timeline's size.
const SCALE: f32 = 1.0 / 8.0;
/// The blur's standard deviation, in points.
const SIGMA: f32 = 75.0;
/// The fade across the sidebar: exp(-d / (FALLOFF * width)).
const FALLOFF: f32 = 0.2;
/// How far across the sidebar the tint reaches, as a share of its width.
const EXTENT: f32 = 0.6;
/// Captures come at most this often. In between, scrolling slides the
/// last layer along with the timeline; a 75pt blur doesn't need more.
const MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// How the blurred timeline turns into a tint in one color scheme.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    /// The sidebar's background (palette `sidebar-bg`).
    base: [f32; 3],
    /// The timeline's background brightness (palette `timeline-bg`): the
    /// level content lifts or lowers the edge from.
    timeline: f32,
    /// How much of the content's color (its difference from gray) the
    /// glass lets through.
    chroma: f32,
    /// How much of the content's brightness, relative to the timeline's
    /// background, it lets through.
    lift: f32,
}

const LIGHT: Look = Look {
    // #ECECEC on #FFFFFF.
    base: [0.925, 0.925, 0.925],
    timeline: 1.0,
    chroma: 0.55,
    lift: 0.05,
};

const DARK: Look = Look {
    // #2A2928 on #222222.
    base: [0.165, 0.161, 0.157],
    timeline: 0.133,
    chroma: 0.65,
    lift: 0.14,
};

/// A premultiplied RGBA image, row by row.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Image {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) pixels: Vec<[f32; 4]>,
}

impl Image {
    pub(super) fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![[0.0; 4]; width * height],
        }
    }

    /// The pixel at (x, y); transparent outside the image.
    fn get(&self, x: isize, y: isize) -> [f32; 4] {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return [0.0; 4];
        }
        self.pixels[y as usize * self.width + x as usize]
    }
}

/// Where the timeline sits beside the sidebar, in the sidebar's
/// coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Geometry {
    /// The sidebar's size.
    width: f32,
    height: f32,
    /// The timeline list's top-left corner.
    list_x: f32,
    list_y: f32,
}

/// A normalized Gaussian kernel of standard deviation `sigma`, three
/// sigmas each way.
pub(super) fn kernel(sigma: f32) -> Vec<f32> {
    let radius = (3.0 * sigma).ceil().max(1.0) as isize;
    let weights: Vec<f32> = (-radius..=radius)
        .map(|k| (-((k * k) as f32) / (2.0 * sigma * sigma)).exp())
        .collect();
    let total: f32 = weights.iter().sum();
    weights.into_iter().map(|w| w / total).collect()
}

/// How strongly the tint shows at `d` points from the sidebar's edge:
/// exp(-d / (FALLOFF * width)), eased to nothing at EXTENT * width.
fn fade(d: f32, width: f32) -> f32 {
    let floor = (-EXTENT / FALLOFF).exp();
    (((-d / (FALLOFF * width)).exp() - floor) / (1.0 - floor)).max(0.0)
}

/// The color to draw over `base`, as premultiplied RGBA, that turns it
/// into `base + delta`. It uses the least opacity that can, so a sidebar
/// color a little off `base` is changed as little as possible.
pub(super) fn overlay(base: [f32; 3], delta: [f32; 3]) -> [f32; 4] {
    let mut alpha: f32 = 0.0;
    for i in 0..3 {
        let room = if delta[i] > 0.0 {
            1.0 - base[i]
        } else {
            base[i]
        };
        alpha = alpha.max(delta[i].abs() / room.max(1e-3));
    }
    let alpha = alpha.min(1.0);
    if alpha < 1e-4 {
        return [0.0; 4];
    }
    let [r, g, b] = [0, 1, 2].map(|i| (base[i] + delta[i] / alpha).clamp(0.0, 1.0));
    [r * alpha, g * alpha, b * alpha, alpha]
}

/// The glow layer for `capture` (the timeline list at SCALE,
/// premultiplied) beside a sidebar placed as `geometry`: an image at
/// SCALE whose right edge is the sidebar's right edge, EXTENT of its
/// width wide and as tall as the sidebar.
fn layer(capture: &Image, geometry: Geometry, look: Look) -> Image {
    let width = ((geometry.width * EXTENT * SCALE).ceil() as usize).max(1);
    let height = ((geometry.height * SCALE).ceil() as usize).max(1);
    let kernel = kernel(SIGMA * SCALE);
    let radius = kernel.len() / 2;
    // The list's left edge's distance from the sidebar's right edge, and
    // its top, in capture pixels.
    let gap = (geometry.list_x - geometry.width) * SCALE;
    let top = geometry.list_y * SCALE;

    // The mirrored timeline, with a blur radius of margin all round.
    // Column j's center lies j + 0.5 capture pixels in from the sidebar's
    // edge and shows the timeline as far out the other side; columns
    // left of zero lie past the edge, over the timeline itself.
    let span_w = width + 2 * radius;
    let span_h = height + 2 * radius;
    let mut source = Image::new(span_w, span_h);
    for row in 0..span_h {
        let y = (row as f32 - radius as f32 + 0.5 - top).floor() as isize;
        for col in 0..span_w {
            let d = (col as f32 - radius as f32 + 0.5).abs();
            let x = (d - gap).floor() as isize;
            source.pixels[row * span_w + col] = capture.get(x, y);
        }
    }

    // Blur across, then down.
    let mut across = Image::new(width, span_h);
    for row in 0..span_h {
        for j in 0..width {
            let mut sum = [0.0; 4];
            for (k, weight) in kernel.iter().enumerate() {
                let p = source.pixels[row * span_w + j + k];
                for c in 0..4 {
                    sum[c] += weight * p[c];
                }
            }
            across.pixels[row * width + j] = sum;
        }
    }
    let mut out = Image::new(width, height);
    for r in 0..height {
        for j in 0..width {
            let mut sum = [0.0; 4];
            for (k, weight) in kernel.iter().enumerate() {
                let p = across.pixels[(r + k) * width + j];
                for c in 0..4 {
                    sum[c] += weight * p[c];
                }
            }
            // The glass's tint: the blurred content's color, and in dark
            // mode its brightness over the timeline's background, faded
            // across the sidebar. Columns run from the edge inward, so
            // the image is flipped back here.
            let [red, green, blue, alpha] = sum;
            let mean = (red + green + blue) / 3.0;
            let lift = look.lift * (mean - alpha * look.timeline);
            let strength = fade((j as f32 + 0.5) / SCALE, geometry.width);
            let delta = [red, green, blue].map(|c| strength * (look.chroma * (c - mean) + lift));
            out.pixels[r * width + (width - 1 - j)] = overlay(look.base, delta);
        }
    }
    out
}

/// `image` as a texture.
pub(super) fn texture(image: &Image) -> gdk::Texture {
    let mut bytes = Vec::with_capacity(image.pixels.len() * 16);
    for pixel in &image.pixels {
        for channel in pixel {
            bytes.extend_from_slice(&channel.to_ne_bytes());
        }
    }
    gdk::MemoryTexture::new(
        image.width as i32,
        image.height as i32,
        gdk::MemoryFormat::R32g32b32a32FloatPremultiplied,
        &glib::Bytes::from_owned(bytes),
        image.width * 16,
    )
    .upcast()
}

/// `texture`'s pixels, premultiplied. Downloaded as 8-bit BGRA, which is
/// what the Cairo renderer makes, so GDK has nothing to convert (its
/// conversions run on a pool of threads).
fn pixels(texture: &gdk::Texture) -> Image {
    let mut downloader = gdk::TextureDownloader::new(texture);
    downloader.set_format(gdk::MemoryFormat::B8g8r8a8Premultiplied);
    let (bytes, stride) = downloader.download_bytes();
    let width = texture.width().max(0) as usize;
    let height = texture.height().max(0) as usize;
    let mut image = Image::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let at = y * stride + x * 4;
            let Some(&[b, g, r, a]) = bytes.get(at..at + 4) else {
                return Image::default();
            };
            image.pixels[y * width + x] = [r, g, b, a].map(|c| f32::from(c) / 255.0);
        }
    }
    image
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct SidebarGlow {
        /// The timeline list whose picture tints the sidebar.
        pub list: glib::WeakRef<gtk::ListView>,
        pub paintable: RefCell<Option<gtk::WidgetPaintable>>,
        /// The timeline (or the sidebar's size) changed since the last
        /// capture.
        pub dirty: Cell<bool>,
        /// The glow layer, the geometry it was made for and the
        /// timeline's scroll position then.
        pub layer: RefCell<Option<(gdk::Texture, Geometry, f64)>>,
        pub last_capture: Cell<Option<Instant>>,
        /// A capture is waiting for MIN_INTERVAL to pass.
        pub waiting: Cell<bool>,
        pub after_paint: RefCell<Option<(gdk::FrameClock, glib::SignalHandlerId)>>,
        /// A software renderer for the small capture, so it never has to
        /// be read back from the GPU.
        pub renderer: RefCell<Option<gsk::Renderer>>,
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
            self.dirty.set(true);
        }
    }

    impl WidgetImpl for SidebarGlow {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            // It takes whatever the sidebar has and asks for nothing.
            (0, 0, -1, -1)
        }

        fn realize(&self) {
            self.parent_realize();
            let obj = self.obj();
            if let Some(clock) = obj.frame_clock() {
                let glow = obj.downgrade();
                let handler = clock.connect_after_paint(move |_| {
                    if let Some(glow) = glow.upgrade() {
                        glow.imp().refresh();
                    }
                });
                self.after_paint.replace(Some((clock, handler)));
            }
        }

        fn unrealize(&self) {
            if let Some((clock, handler)) = self.after_paint.take() {
                clock.disconnect(handler);
            }
            self.layer.replace(None);
            if let Some(renderer) = self.renderer.take() {
                renderer.unrealize();
            }
            self.dirty.set(true);
            self.parent_unrealize();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if !super::active() {
                return;
            }
            let Some(geometry) = self.geometry() else {
                return;
            };
            let layer = self.layer.borrow();
            let Some((texture, made_for, scrolled)) = layer.as_ref() else {
                self.dirty.set(true);
                return;
            };
            // How far the timeline has scrolled since the capture: the
            // layer moves with it until the next one.
            let shift = (scrolled - self.scroll()) as f32;
            if *made_for != geometry {
                // Moved or resized: capture again once this frame is
                // painted, and meanwhile show the old layer.
                self.dirty.set(true);
            }
            let width = texture.width() as f32 / SCALE;
            let height = texture.height() as f32 / SCALE;
            snapshot.push_clip(&graphene::Rect::new(
                0.0,
                0.0,
                geometry.width,
                geometry.height,
            ));
            snapshot.append_scaled_texture(
                texture,
                gsk::ScalingFilter::Linear,
                &graphene::Rect::new(geometry.width - width, shift, width, height),
            );
            snapshot.pop();
        }
    }

    impl SidebarGlow {
        /// Where the timeline list sits, in this widget's coordinates.
        fn geometry(&self) -> Option<Geometry> {
            let obj = self.obj();
            let list = self.list.upgrade()?;
            let origin = list.compute_point(&*obj, &graphene::Point::zero())?;
            let (width, height) = (obj.width() as f32, obj.height() as f32);
            (width > 0.0 && height > 0.0).then_some(Geometry {
                width,
                height,
                list_x: origin.x(),
                list_y: origin.y(),
            })
        }

        /// The timeline's scroll position.
        fn scroll(&self) -> f64 {
            self.list
                .upgrade()
                .and_then(|list| list.vadjustment())
                .map_or(0.0, |adjustment| adjustment.value())
        }

        /// After a frame: capture the timeline again if it changed, and
        /// repaint with the new layer.
        fn refresh(&self) {
            let obj = self.obj();
            if !self.dirty.get() || !obj.is_drawable() || self.waiting.get() {
                return;
            }
            if let Some(since) = self.last_capture.get().map(|last| last.elapsed())
                && since < MIN_INTERVAL
            {
                // Too soon: draw again (and so come back here) once the
                // interval is up.
                self.waiting.set(true);
                let glow = obj.downgrade();
                glib::timeout_add_local_once(MIN_INTERVAL - since, move || {
                    if let Some(glow) = glow.upgrade() {
                        glow.imp().waiting.set(false);
                        glow.queue_draw();
                    }
                });
                return;
            }
            self.dirty.set(false);
            self.last_capture.set(Some(Instant::now()));
            let layer = if super::active() {
                self.capture()
            } else {
                None
            };
            self.layer.replace(layer);
            obj.queue_draw();
        }

        fn renderer(&self) -> Option<gsk::Renderer> {
            if let Some(renderer) = self.renderer.borrow().as_ref() {
                return Some(renderer.clone());
            }
            let renderer: gsk::Renderer = gsk::CairoRenderer::new().upcast();
            renderer
                .realize_for_display(&self.obj().display())
                .map_err(|e| tracing::debug!(%e, "glow: no capture renderer"))
                .ok()?;
            self.renderer.replace(Some(renderer.clone()));
            Some(renderer)
        }

        fn capture(&self) -> Option<(gdk::Texture, Geometry, f64)> {
            let geometry = self.geometry()?;
            let list = self.list.upgrade()?;
            let paintable = self.paintable.borrow().clone()?;
            let renderer = self.renderer()?;
            let (width, height) = (list.width() as f32, list.height() as f32);
            if width <= 0.0 || height <= 0.0 || !list.is_drawable() {
                return None;
            }
            let snapshot = gtk::Snapshot::new();
            snapshot.scale(SCALE, SCALE);
            paintable.snapshot(&snapshot, f64::from(width), f64::from(height));
            let node = snapshot.to_node()?;
            let viewport =
                graphene::Rect::new(0.0, 0.0, (width * SCALE).ceil(), (height * SCALE).ceil());
            let capture = pixels(&renderer.render_texture(&node, Some(&viewport)));
            let look = if crate::theme::is_dark() { DARK } else { LIGHT };
            Some((
                texture(&layer(&capture, geometry, look)),
                geometry,
                self.scroll(),
            ))
        }
    }
}

glib::wrapper! {
    pub struct SidebarGlow(ObjectSubclass<imp::SidebarGlow>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl SidebarGlow {
    /// Capture the timeline again after the next frame.
    fn invalidate(&self) {
        self.imp().dirty.set(true);
        self.queue_draw();
    }
}

/// Whether the glow draws: the `sidebar-glow` setting is on and the
/// NetNewsWire appearance is in use.
fn active() -> bool {
    super::enabled()
        && crate::preferences::settings()
            .map(|s| s.boolean(super::keys::SIDEBAR_GLOW))
            .unwrap_or(true)
}

/// Put the glow under the sidebar's content and keep it in step with the
/// timeline (whatever it draws), the setting and the color scheme.
pub fn install(sidebar: &impl IsA<gtk::Widget>, timeline: &gtk::ListView) {
    let glow: SidebarGlow = glib::Object::new();
    glow.imp().list.set(Some(timeline));
    // First child: the sidebar's BinLayout stacks its children, so this
    // draws over its background and under everything else.
    glow.insert_after(sidebar.as_ref(), None::<&gtk::Widget>);

    // Scrolling moves the layer along at once (see `snapshot`).
    if let Some(adjustment) = timeline.vadjustment() {
        let glow = glow.downgrade();
        adjustment.connect_value_changed(move |_| {
            if let Some(glow) = glow.upgrade() {
                glow.queue_draw();
            }
        });
    }

    // The timeline's picture says when the timeline redraws.
    let paintable = gtk::WidgetPaintable::new(Some(timeline));
    {
        let glow = glow.downgrade();
        paintable.connect_invalidate_contents(move |_| {
            if let Some(glow) = glow.upgrade() {
                glow.imp().dirty.set(true);
            }
        });
    }
    glow.imp().paintable.replace(Some(paintable));

    let invalidate = {
        let glow = glow.downgrade();
        move || {
            if let Some(glow) = glow.upgrade() {
                glow.invalidate();
            }
        }
    };
    if let Some(settings) = crate::preferences::settings() {
        let invalidate = invalidate.clone();
        settings.connect_changed(Some(super::keys::SIDEBAR_GLOW), move |_, _| invalidate());
    }
    {
        let invalidate = invalidate.clone();
        crate::theme::connect_dark_changed(&glow, move |_| invalidate());
    }
    super::connect_appearance_changed(invalidate);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sidebar 240 wide and 800 tall, with the timeline list 1 point
    /// past its edge (the split's separator) and 60 below its top (the
    /// timeline's toolbar), 340 by 740.
    const GEOMETRY: Geometry = Geometry {
        width: 240.0,
        height: 800.0,
        list_x: 241.0,
        list_y: 60.0,
    };
    const LIST: (f32, f32) = (340.0, 740.0);

    /// A capture of the list at SCALE with `rects` (x, y, w, h, opaque
    /// sRGB) painted on a transparent ground.
    fn capture(rects: &[(f32, f32, f32, f32, [u8; 3])]) -> Image {
        let width = (LIST.0 * SCALE).ceil() as usize;
        let height = (LIST.1 * SCALE).ceil() as usize;
        let mut image = Image::new(width, height);
        for y in 0..height {
            for x in 0..width {
                let (px, py) = ((x as f32 + 0.5) / SCALE, (y as f32 + 0.5) / SCALE);
                for &(rx, ry, rw, rh, rgb) in rects {
                    if px >= rx && px < rx + rw && py >= ry && py < ry + rh {
                        let [r, g, b] = rgb.map(|c| f32::from(c) / 255.0);
                        image.pixels[y * width + x] = [r, g, b, 1.0];
                    }
                }
            }
        }
        image
    }

    /// The sidebar's color at (x, y) with the layer drawn over `look`'s
    /// base, as sRGB bytes.
    fn sidebar_at(layer: &Image, look: Look, x: f32, y: f32) -> [u8; 3] {
        let left = GEOMETRY.width - layer.width as f32 / SCALE;
        let column = ((x - left) * SCALE).floor() as isize;
        let row = (y * SCALE).floor() as isize;
        let [r, g, b, a] = layer.get(column, row);
        let color = [r, g, b];
        [0, 1, 2].map(|i| ((look.base[i] * (1.0 - a) + color[i]) * 255.0).round() as u8)
    }

    fn close(a: [u8; 3], b: [u8; 3], tolerance: u8) -> bool {
        (0..3).all(|i| a[i].abs_diff(b[i]) <= tolerance)
    }

    fn base(look: Look) -> [u8; 3] {
        look.base.map(|c| (c * 255.0).round() as u8)
    }

    /// The selected row: 75 points tall, inset 10 from the list's sides,
    /// 140 points down the list (200 down the sidebar), with its title,
    /// summary and byline in white and a 48pt icon, half of it white.
    fn selection(color: [u8; 3]) -> Image {
        let white = [0xff, 0xff, 0xff];
        capture(&[
            (10.0, 140.0, 320.0, 75.0, color),
            (24.0, 150.0, 48.0, 24.0, white),
            (24.0, 174.0, 48.0, 24.0, [0x80, 0x80, 0x80]),
            (84.0, 146.0, 230.0, 9.0, white),
            (84.0, 163.0, 180.0, 9.0, white),
            (84.0, 180.0, 220.0, 9.0, white),
            (84.0, 199.0, 70.0, 8.0, white),
        ])
    }

    #[test]
    fn an_empty_timeline_adds_nothing() {
        let layer = layer(&capture(&[]), GEOMETRY, LIGHT);
        assert!(layer.pixels.iter().all(|p| *p == [0.0; 4]));
        assert_eq!(layer.width, (240.0 * EXTENT * SCALE).ceil() as usize);
        assert_eq!(layer.height, 100);
    }

    /// Black and gray content (text, monochrome icons) adds no color in
    /// light mode, and darkens the edge only a shade, as beside the black
    /// icons in the screenshots.
    #[test]
    fn gray_content_adds_no_color_in_light_mode() {
        let content = capture(&[
            (24.0, 10.0, 48.0, 48.0, [0, 0, 0]),
            (80.0, 10.0, 200.0, 14.0, [0x80, 0x80, 0x80]),
        ]);
        let layer = layer(&content, GEOMETRY, LIGHT);
        for y in (0..800).step_by(8) {
            for x in (100..240).step_by(4) {
                let [r, g, b] = sidebar_at(&layer, LIGHT, x as f32, y as f32);
                assert!(r.abs_diff(g) <= 1 && g.abs_diff(b) <= 1, "{x},{y}");
                assert!(236 - r <= 3, "{x},{y}: {r}");
            }
        }
    }

    /// Beside the selected row the edge comes out as measured on the
    /// reference screenshots, in both schemes.
    #[test]
    fn the_selection_glow_matches_the_screenshots() {
        let center = 200.0 + 37.5;
        let light = layer(&selection([0x00, 0x55, 0xd1]), GEOMETRY, LIGHT);
        let edge = sidebar_at(&light, LIGHT, 238.0, center);
        assert!(close(edge, [0xe1, 0xe7, 0xf9], 4), "light edge {edge:02x?}");
        let dark = layer(&selection([0x3f, 0x79, 0xc8]), GEOMETRY, DARK);
        let edge = sidebar_at(&dark, DARK, 238.0, center);
        assert!(close(edge, [0x29, 0x2e, 0x38], 4), "dark edge {edge:02x?}");
    }

    /// The blur spreads the selection's blue far above and below the
    /// row, as the screenshots show: about half strength 50 points past
    /// it, little 200 points past.
    #[test]
    fn the_glow_spreads_like_the_screenshots() {
        let light = layer(&selection([0x00, 0x55, 0xd1]), GEOMETRY, LIGHT);
        let blue = |y: f32| f32::from(sidebar_at(&light, LIGHT, 238.0, y)[2]) - 236.0;
        let peak = blue(237.5);
        let near = blue(275.0 + 50.0) / peak;
        let far = blue(275.0 + 200.0) / peak;
        assert!((0.4..0.75).contains(&near), "50 points below: {near}");
        assert!(far < 0.2, "200 points below: {far}");
        // Across: about exp(-1) a fifth of the way in, nothing past 0.6.
        let across = |x: f32| f32::from(sidebar_at(&light, LIGHT, x, 237.5)[2]) - 236.0;
        let fifth = across(240.0 - 0.2 * 240.0) / across(239.0);
        assert!((0.25..0.5).contains(&fifth), "a fifth in: {fifth}");
        assert_eq!(
            sidebar_at(&light, LIGHT, 240.0 - 0.65 * 240.0, 237.5),
            base(LIGHT)
        );
    }

    /// The timeline is mirrored at the edge: color at the list's left
    /// (favicons) tints the edge more than the same color further right.
    #[test]
    fn content_next_to_the_edge_counts_most() {
        let red = [0xe0, 0x20, 0x20];
        let near = layer(&capture(&[(24.0, 100.0, 48.0, 48.0, red)]), GEOMETRY, DARK);
        let far = layer(&capture(&[(260.0, 100.0, 48.0, 48.0, red)]), GEOMETRY, DARK);
        let redness = |layer: &Image| {
            let [r, g, _] = sidebar_at(layer, DARK, 238.0, 184.0);
            i32::from(r) - i32::from(g)
        };
        assert!(
            redness(&near) > redness(&far) + 2,
            "{} vs {}",
            redness(&near),
            redness(&far)
        );
    }

    /// In dark mode bright content (white text) lifts the edge a little;
    /// it never brightens the sidebar much.
    #[test]
    fn dark_mode_lifts_a_little() {
        let text: Vec<_> = (0..12)
            .map(|i| {
                (
                    80.0,
                    20.0 + i as f32 * 60.0,
                    240.0,
                    12.0,
                    [0xf0, 0xf0, 0xf0],
                )
            })
            .collect();
        let layer = layer(&capture(&text), GEOMETRY, DARK);
        let edge = sidebar_at(&layer, DARK, 238.0, 400.0);
        let lift = i32::from(edge[1]) - i32::from(base(DARK)[1]);
        assert!((1..=6).contains(&lift), "lift {lift}");
    }

    #[test]
    fn overlay_reaches_the_target_with_the_least_opacity() {
        let base = [0.5, 0.5, 0.5];
        assert_eq!(overlay(base, [0.0; 3]), [0.0; 4]);
        let [r, g, b, a] = overlay(base, [0.1, -0.05, 0.0]);
        assert!((a - 0.2).abs() < 1e-5);
        let expect = [0.6, 0.45, 0.5];
        for (i, c) in [r, g, b].into_iter().enumerate() {
            assert!((base[i] * (1.0 - a) + c - expect[i]).abs() < 1e-5);
        }
    }

    #[test]
    fn the_kernel_is_normalized() {
        let k = kernel(SIGMA * SCALE);
        assert!((k.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        assert_eq!(k.len() % 2, 1);
    }

    /// The looks are tuned against the appearance's own sidebar and
    /// timeline colors.
    #[test]
    fn the_looks_match_the_palette() {
        fn value(css: &str, name: &str) -> [f32; 3] {
            let key = format!("--nnw-{name}: #");
            let at = css.find(&key).unwrap() + key.len();
            let hex = &css[at..at + 6];
            [0, 2, 4].map(|i| f32::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap()) / 255.0)
        }
        for (look, dark) in [(LIGHT, false), (DARK, true)] {
            let css = super::super::palette::custom_properties(dark);
            let sidebar = value(&css, "sidebar-bg");
            assert!(
                (0..3).all(|i| (sidebar[i] - look.base[i]).abs() < 0.003),
                "{sidebar:?}"
            );
            let timeline = value(&css, "timeline-bg");
            assert!((timeline[0] - look.timeline).abs() < 0.003);
        }
    }
}
