// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! Glass. On macOS the sidebar and the toolbar are glass over the
//! desktop: light from the wallpaper behind the window comes through
//! them, blurred, as through frosted glass. It shows most at the top of
//! the sidebar, which takes on the colors of the wallpaper behind it (a
//! blue sky turns it blue) and fades back to the sidebar's own color
//! within its first 150 points. Lower down only the wallpaper's broadest
//! light and shade come through, a few levels either way. The toolbar
//! strips over the timeline and the article are the same glass, each a
//! sheet thicker than the one to its left.
//!
//! A Linux app can't see behind its window, so this draws the same thing
//! from the wallpaper itself: the picture GNOME, KDE or Windows shows, or one
//! chosen in Preferences (the only way a Flatpak can see it). It is
//! decoded small, blurred twice (lightly for the top light, broadly for
//! the rest) and drawn under the sidebar, the toolbar band and the video
//! window, placed as the desktop places it on the monitor. Where the
//! window is on the monitor nobody tells an app on Wayland, so a window
//! is taken to be centered on it. The blurs are wide, so a wrong guess
//! only moves where the colors fall.
//!
//! Measured on dark reference screenshots (taken at 2x; in points
//! here), with a sky-blue wallpaper behind the window's top:
//! - The sidebar's top edge is #303444 over a #292726 body: the light
//!   adds (7, 13, 30) there. Blue falls to 23 levels 12pt down, 15 at
//!   32pt, 8 at 72pt, 3 at 132pt and 1 at 172pt.
//! - That is two lights: a sharp one at the edge, mostly brightness,
//!   fading as exp(-d / 20pt), and a broad glow, mostly the wallpaper's
//!   color, fading as exp(-d / 70pt), d being the distance from the
//!   window's top. Red, which the sky has least of, is gone first.
//! - The glow is 36 % of the wallpaper's color (its difference from
//!   gray) plus 6.5 % of its brightness; the edge light 3.5 % of its
//!   brightness and a little of its color.
//! - The toolbar band over the timeline and the article is the sidebar's
//!   color (#2B2A29 and #2A2928), not the panes' (palette `band-bg`).
//!   It takes the same top light, weaker away from the sidebar. macOS
//!   fades it across the band; here it goes down in steps, one for each
//!   pane ([`Surface::light`]), so the window reads as three sheets of
//!   glass, the clearest on the left and the darkest on the right.
//! - The window's edge is a dark hairline outside and, inside it, a 1pt
//!   light rim (white at 10 %) over the glass (`.nnw-rim`).
//!
//! The body is flat in the screenshot; here it follows the wallpaper by
//! a few levels, and a faint grain (one level either way) keeps the top
//! light's gradient from banding and gives the surface its texture.
//!
//! A window that fills the screen, fullscreen or maximized, shows no
//! light: nothing of the desktop is around it, as in a macOS full-screen
//! space. Maximized counts too because the third window button, which
//! sits where the Mac's full-screen button does, maximizes.
//!
//! The `glass` setting turns it off, live, and `glass-wallpaper` names a
//! picture to use instead of the desktop's.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk};

use super::glow::{Image, kernel, overlay, texture};
use super::keys;

/// The wallpaper is decoded this wide, in pixels: the finer blur is
/// eight of them across, so nothing finer would survive it.
const DECODE_WIDTH: i32 = 320;
/// The blurs' standard deviations as shares of the wallpaper's width:
/// about 40pt and 160pt on a screen 1500pt wide.
const NEAR_BLUR: f32 = 0.027;
const FAR_BLUR: f32 = 0.1;
/// Each part of the top light is gone (under 1 % of its strength) this
/// many of its falloffs down.
const TOP_EXTENT: f32 = 5.0;
/// The grain's tile, in points.
const GRAIN_TILE: i32 = 128;
/// How much of the sidebar's light the toolbar strips over the timeline
/// and the article let through: even steps down, the same all along a
/// strip, so each pane shows a level of its own.
const TIMELINE_LIGHT: f32 = 0.6;
const ARTICLE_LIGHT: f32 = 0.2;
/// How much each strip dims what is behind it in dark mode, as another
/// sheet of glass would: without it, a wallpaper that is dark itself
/// leaves the panes alike.
const TIMELINE_DIM: f32 = 0.07;
const ARTICLE_DIM: f32 = 0.14;
/// The strips' share of that light on white, in light mode. White shows
/// all of the light's color and the sidebar's gray only what fits over it,
/// so at the same strength the first two panes looked alike.
const ON_WHITE: f32 = 0.75;

/// One part of the light at the window's top: at the edge, how much of
/// the lightly blurred wallpaper's color (its difference from gray) and
/// of its brightness comes through, fading as exp(-d / falloff).
#[derive(Clone, Copy, Debug, PartialEq)]
struct TopLight {
    chroma: f32,
    lift: f32,
    falloff: f32,
}

/// How the wallpaper's light comes through in one color scheme.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    /// The surface under the glass (palette `sidebar-bg`).
    base: [f32; 3],
    /// Everywhere: how much of the broadly blurred wallpaper's color
    /// comes through, and how much of its brightness relative to the
    /// whole picture's.
    body_chroma: f32,
    body_lift: f32,
    /// The broad glow and the sharp edge light.
    top: [TopLight; 2],
    /// The grain's amplitude.
    grain: f32,
}

const DARK: Look = Look {
    // #2A2928.
    base: [0.165, 0.161, 0.157],
    body_chroma: 0.04,
    body_lift: 0.025,
    top: [
        TopLight {
            chroma: 0.36,
            lift: 0.065,
            falloff: 70.0,
        },
        TopLight {
            chroma: 0.07,
            lift: 0.035,
            falloff: 20.0,
        },
    ],
    grain: 1.0 / 255.0,
};

/// Light mode has no reference screenshot: the same glass, with the top
/// light tinting rather than brightening a sidebar that is nearly white.
const LIGHT: Look = Look {
    // #ECECEC.
    base: [0.925, 0.925, 0.925],
    body_chroma: 0.06,
    body_lift: 0.03,
    top: [
        TopLight {
            chroma: 0.25,
            lift: 0.0,
            falloff: 70.0,
        },
        TopLight {
            chroma: 0.05,
            lift: 0.02,
            falloff: 20.0,
        },
    ],
    grain: 1.0 / 255.0,
};

/// How the desktop fits its picture to the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fit {
    /// Scaled to cover the screen, centered (GNOME's "zoom", the usual).
    Cover,
    /// Stretched to the screen's shape.
    Stretch,
}

/// Where the glass's light comes from.
#[derive(Clone, Debug, PartialEq)]
enum Source {
    File(PathBuf, Fit),
    /// The desktop shows a plain color.
    Color([f32; 3]),
}

/// An sRGB picture, 0 to 1, row by row.
#[derive(Clone, Debug, Default, PartialEq)]
struct Picture {
    width: usize,
    height: usize,
    pixels: Vec<[f32; 3]>,
}

impl Picture {
    fn mean(&self) -> [f32; 3] {
        let mut sum = [0.0; 3];
        for pixel in &self.pixels {
            for c in 0..3 {
                sum[c] += pixel[c];
            }
        }
        let n = self.pixels.len().max(1) as f32;
        sum.map(|c| c / n)
    }

    /// Blurred with a Gaussian of standard deviation `sigma` pixels, the
    /// edges extended (a wallpaper doesn't darken toward its edges).
    fn blurred(&self, sigma: f32) -> Picture {
        let (w, h) = (self.width, self.height);
        if w == 0 || h == 0 {
            return self.clone();
        }
        let kernel = kernel(sigma);
        let radius = (kernel.len() / 2) as isize;
        let pass = |source: &[[f32; 3]], step: usize, len: usize, lines: usize, stride: usize| {
            let mut out = vec![[0.0; 3]; source.len()];
            for line in 0..lines {
                for i in 0..len {
                    let mut sum = [0.0; 3];
                    for (k, weight) in kernel.iter().enumerate() {
                        let j = (i as isize + k as isize - radius).clamp(0, len as isize - 1);
                        let p = source[line * stride + j as usize * step];
                        for c in 0..3 {
                            sum[c] += weight * p[c];
                        }
                    }
                    out[line * stride + i * step] = sum;
                }
            }
            out
        };
        let across = pass(&self.pixels, 1, w, h, w);
        // Down: each column is a line whose pixels lie a row apart.
        let mut down = vec![[0.0; 3]; across.len()];
        for x in 0..w {
            let column: Vec<[f32; 3]> = (0..h).map(|y| across[y * w + x]).collect();
            let blurred = pass(&column, 1, h, 1, h);
            for y in 0..h {
                down[y * w + x] = blurred[y];
            }
        }
        Picture {
            width: w,
            height: h,
            pixels: down,
        }
    }
}

/// The wallpaper as the glass uses it.
#[derive(Clone, Debug, PartialEq)]
struct Wallpaper {
    /// Lightly blurred: the top light's colors.
    near: Picture,
    /// Broadly blurred: the body's.
    far: Picture,
    /// The whole picture's average.
    mean: [f32; 3],
    fit: Fit,
}

impl Wallpaper {
    fn new(picture: &Picture, fit: Fit) -> Self {
        let width = picture.width as f32;
        Self {
            near: picture.blurred(width * NEAR_BLUR),
            far: picture.blurred(width * FAR_BLUR),
            mean: picture.mean(),
            fit,
        }
    }
}

fn gray(c: [f32; 3]) -> f32 {
    (c[0] + c[1] + c[2]) / 3.0
}

/// What the body adds over `look.base` where the broadly blurred
/// wallpaper is `far`.
fn body_delta(far: [f32; 3], mean: [f32; 3], look: Look) -> [f32; 3] {
    let g = gray(far);
    let lift = look.body_lift * (g - gray(mean));
    far.map(|c| look.body_chroma * (c - g) + lift)
}

/// What `light` adds at the window's top edge where the lightly blurred
/// wallpaper is `near`.
fn top_delta(near: [f32; 3], light: TopLight) -> [f32; 3] {
    let g = gray(near);
    near.map(|c| light.chroma * (c - g) + light.lift * g)
}

/// `light`'s strength `d` points below the window's top.
fn top_light(d: f32, light: TopLight) -> f32 {
    (-d.max(0.0) / light.falloff).exp()
}

/// Everything the top light adds `d` points below the window's top.
#[cfg(test)]
fn top_total(near: [f32; 3], look: Look, d: f32) -> [f32; 3] {
    let mut sum = [0.0; 3];
    for light in look.top {
        let delta = top_delta(near, light);
        for c in 0..3 {
            sum[c] += top_light(d, light) * delta[c];
        }
    }
    sum
}

/// `delta` moved down until `base` has room for it: white glass can't get
/// any brighter, so there the light's color shows as what is missing from
/// the white.
fn fitted(base: [f32; 3], delta: [f32; 3]) -> [f32; 3] {
    let over = (0..3).fold(0.0_f32, |over, c| over.max(base[c] + delta[c] - 1.0));
    delta.map(|d| d - over)
}

/// `picture` turned, pixel by pixel, into what to draw over `base` to add
/// `delta` of it (premultiplied; see `glow::overlay`). Drawn at a
/// fraction of its opacity it adds that fraction of the delta.
fn layer(picture: &Picture, base: [f32; 3], delta: impl Fn([f32; 3]) -> [f32; 3]) -> Image {
    let mut image = Image::new(picture.width, picture.height);
    for (out, pixel) in image.pixels.iter_mut().zip(&picture.pixels) {
        *out = overlay(base, delta(*pixel));
    }
    image
}

/// A tile of grain `size` pixels square: each pixel a level or less
/// lighter or darker than `look.base`. The same every time.
fn grain(size: usize, look: Look) -> Image {
    let mut image = Image::new(size, size);
    let mut state: u32 = 0x9e37_79b9;
    for pixel in &mut image.pixels {
        // xorshift32: plenty for a texture nobody can see the pattern of.
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let noise = (state as f32 / u32::MAX as f32) * 2.0 - 1.0;
        *pixel = overlay(look.base, [noise * look.grain; 3]);
    }
    image
}

/// The wallpaper's rectangle on a monitor `monitor` points in size, for a
/// picture `size` pixels in size fitted as `fit`: (x, y, width, height).
fn wallpaper_rect(size: (usize, usize), fit: Fit, monitor: (f32, f32)) -> [f32; 4] {
    let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
    match fit {
        Fit::Stretch => [0.0, 0.0, monitor.0, monitor.1],
        Fit::Cover => {
            let scale = (monitor.0 / w).max(monitor.1 / h);
            let (sw, sh) = (w * scale, h * scale);
            [(monitor.0 - sw) / 2.0, (monitor.1 - sh) / 2.0, sw, sh]
        }
    }
}

/// Where a window sits on its monitor, in points: the monitor's size and
/// the window's top left corner, taken to be centered.
fn window_corner(monitor: (f32, f32), window: (f32, f32)) -> (f32, f32) {
    (
        ((monitor.0 - window.0) / 2.0).max(0.0),
        ((monitor.1 - window.1) / 2.0).max(0.0),
    )
}

/// Whether a window fills its screen, so that no light comes through.
fn fills_screen(window: &gtk::Window) -> bool {
    window.is_fullscreen() || window.is_maximized()
}

// ---- Finding the wallpaper ----------------------------------------------

#[cfg(not(windows))]
const GNOME_BACKGROUND: &str = "org.gnome.desktop.background";

/// GNOME's background settings, where the schema is installed.
#[cfg(not(windows))]
fn gnome_settings() -> Option<(gio::Settings, gio::SettingsSchema)> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(GNOME_BACKGROUND, true)?;
    let settings = gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None);
    Some((settings, schema))
}

#[cfg(not(windows))]
fn parse_color(text: &str) -> Option<[f32; 3]> {
    let rgba = gdk::RGBA::parse(text).ok()?;
    Some([rgba.red(), rgba.green(), rgba.blue()])
}

/// The picture GNOME shows (its dark-style one in dark mode), or its plain
/// color where it shows none.
#[cfg(not(windows))]
fn gnome_wallpaper(
    settings: &gio::Settings,
    schema: &gio::SettingsSchema,
    dark: bool,
) -> Option<Source> {
    let color = || parse_color(&settings.string("primary-color")).map(Source::Color);
    let options = settings.string("picture-options");
    if options == "none" {
        return color();
    }
    let fit = if options == "stretched" {
        Fit::Stretch
    } else {
        Fit::Cover
    };
    let dark_uri = (dark && schema.has_key("picture-uri-dark"))
        .then(|| settings.string("picture-uri-dark"))
        .filter(|uri| !uri.is_empty());
    let uri = dark_uri.unwrap_or_else(|| settings.string("picture-uri"));
    // A slideshow (an XML file) has no one picture to show.
    let path = gio::File::for_uri(&uri)
        .path()
        .filter(|p| p.is_file() && p.extension().is_none_or(|e| e != "xml"));
    match path {
        Some(path) => Some(Source::File(path, fit)),
        None => color(),
    }
}

/// The first wallpaper image in Plasma's desktop config: the `Image=` of
/// a `[...][Wallpaper][org.kde.image][General]` group.
#[cfg(any(test, not(windows)))]
fn kde_image(config: &str) -> Option<String> {
    let mut in_group = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            in_group = line.ends_with("[Wallpaper][org.kde.image][General]");
        } else if in_group
            && let Some(value) = line.strip_prefix("Image=")
            && !value.is_empty()
        {
            return Some(value.to_owned());
        }
    }
    None
}

/// A Plasma wallpaper package's largest picture, from its dark set in
/// dark mode where it has one.
#[cfg(not(windows))]
fn kde_package_image(package: &Path, dark: bool) -> Option<PathBuf> {
    let contents = package.join("contents");
    let dark_set = contents.join("images_dark");
    let set = if dark && dark_set.is_dir() {
        dark_set
    } else {
        contents.join("images")
    };
    std::fs::read_dir(set)
        .ok()?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.is_file())
        .max_by_key(|path| std::fs::metadata(path).map_or(0, |m| m.len()))
}

#[cfg(not(windows))]
fn kde_wallpaper(dark: bool) -> Option<Source> {
    let config = glib::user_config_dir().join("plasma-org.kde.plasma.desktop-appletsrc");
    let image = kde_image(&std::fs::read_to_string(config).ok()?)?;
    let path = PathBuf::from(image.strip_prefix("file://").unwrap_or(&image));
    let path = if path.is_dir() {
        kde_package_image(&path, dark)?
    } else {
        path
    };
    path.is_file().then_some(Source::File(path, Fit::Cover))
}

/// The desktop's own wallpaper, where it can be found.
#[cfg(not(windows))]
fn desktop_source(dark: bool) -> Option<Source> {
    let gnome = STATE
        .with_borrow(|state| state.desktop.clone())
        .or_else(gnome_settings);
    gnome
        .and_then(|(settings, schema)| gnome_wallpaper(&settings, &schema, dark))
        .or_else(|| kde_wallpaper(dark))
}

/// The picture Windows shows, or its plain color where it shows none.
#[cfg(windows)]
fn desktop_source(_dark: bool) -> Option<Source> {
    use windows::Win32::Graphics::Gdi::{COLOR_DESKTOP, GetSysColor};
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };

    let mut path = [0u16; 1024];
    // SAFETY: Windows writes at most that many characters.
    let known = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            path.len() as u32,
            Some(path.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    let length = path.iter().position(|c| *c == 0).unwrap_or(path.len());
    let path = PathBuf::from(String::from_utf16_lossy(&path[..length]));
    if known.is_ok() && path.is_file() {
        // 2 is "Stretch". The others cover the screen, nearly so or often.
        let style = crate::win32::registry_text("Control Panel\\Desktop", "WallpaperStyle");
        let fit = if style.as_deref() == Some("2") {
            Fit::Stretch
        } else {
            Fit::Cover
        };
        return Some(Source::File(path, fit));
    }
    // SAFETY: a plain call.
    let color = unsafe { GetSysColor(COLOR_DESKTOP) };
    let part = |shift: u32| f32::from((color >> shift) as u8) / 255.0;
    Some(Source::Color([part(0), part(8), part(16)]))
}

/// Where the light comes from now: the chosen picture, else the desktop's.
fn current_source(dark: bool) -> Option<Source> {
    let chosen = crate::preferences::settings()
        .map(|s| s.string(keys::GLASS_WALLPAPER))
        .filter(|path| !path.is_empty());
    match chosen {
        Some(path) => Some(Source::File(PathBuf::from(path.as_str()), Fit::Cover)),
        None => desktop_source(dark),
    }
}

/// `pixbuf`'s pixels, alpha ignored.
fn picture(pixbuf: &gtk::gdk_pixbuf::Pixbuf) -> Option<Picture> {
    let width = pixbuf.width().max(0) as usize;
    let height = pixbuf.height().max(0) as usize;
    let channels = pixbuf.n_channels().max(0) as usize;
    let stride = pixbuf.rowstride().max(0) as usize;
    if width == 0 || height == 0 || channels < 3 {
        return None;
    }
    let bytes = pixbuf.read_pixel_bytes();
    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let at = y * stride + x * channels;
            let rgb = bytes.get(at..at + 3)?;
            pixels.push([rgb[0], rgb[1], rgb[2]].map(|c| f32::from(c) / 255.0));
        }
    }
    Some(Picture {
        width,
        height,
        pixels,
    })
}

/// A chosen picture is kept this wide: plenty for blurs this wide, and
/// small enough to load in a moment.
const KEPT_WIDTH: i32 = 1280;

/// Decode and blur `source`. Slow (tens of milliseconds): off the main
/// thread.
fn load(source: &Source) -> Option<Wallpaper> {
    let (picture, fit) = match source {
        Source::Color(rgb) => (
            Picture {
                width: 1,
                height: 1,
                pixels: vec![*rgb],
            },
            Fit::Stretch,
        ),
        Source::File(path, fit) => (picture(&decode_small(path)?)?, *fit),
    };
    Some(Wallpaper::new(&picture, fit))
}

/// Shrunk copies of wallpapers kept in the cache folder (light and dark
/// pictures, and a few recent changes).
const SMALL_COPIES_KEPT: usize = 4;

/// Where the shrunk copy of `path` is kept: named for the file's path,
/// size and modification time, so a changed picture gets a new copy.
fn small_copy_path(path: &Path) -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let mut hasher = std::hash::DefaultHasher::new();
    (path, meta.len(), modified, DECODE_WIDTH).hash(&mut hasher);
    let dir = wirespan_core::paths::cache_dir().ok()?.join("glass");
    Some(dir.join(format!("{:016x}.png", hasher.finish())))
}

/// `path` decoded `DECODE_WIDTH` wide.
///
/// PNG can't be decoded small: a 5K wallpaper is decoded whole (30 MB of
/// pixels, about a quarter of a second) and then scaled. The result is
/// kept in the cache folder, so only the first launch with a picture
/// pays that; later launches read a 320-pixel copy.
fn decode_small(path: &Path) -> Option<gtk::gdk_pixbuf::Pixbuf> {
    let small = small_copy_path(path);
    if let Some(pixbuf) = small
        .as_deref()
        .and_then(|small| gtk::gdk_pixbuf::Pixbuf::from_file(small).ok())
    {
        return Some(pixbuf);
    }
    let pixbuf = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(path, DECODE_WIDTH, -1, true)
        .map_err(|e| tracing::info!(%e, path = %path.display(), "glass: can't read the wallpaper"))
        .ok()?;
    if let Some(small) = small {
        keep_small_copy(&pixbuf, &small);
    }
    Some(pixbuf)
}

/// Save `pixbuf` at `small`, keeping only the newest few copies.
fn keep_small_copy(pixbuf: &gtk::gdk_pixbuf::Pixbuf, small: &Path) {
    let Some(dir) = small.parent() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    // Written beside it, then renamed, so a copy is never seen half saved.
    let partial = small.with_extension("part");
    if pixbuf.savev(&partial, "png", &[]).is_err() || std::fs::rename(&partial, small).is_err() {
        let _ = std::fs::remove_file(&partial);
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut copies: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "png"))
        .filter_map(|path| Some((std::fs::metadata(&path).ok()?.modified().ok()?, path)))
        .collect();
    copies.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (_, old) in copies.into_iter().skip(SMALL_COPIES_KEPT) {
        let _ = std::fs::remove_file(old);
    }
}

// ---- State --------------------------------------------------------------

/// The light over a surface of one color, at full strength.
struct Sheet {
    body: gdk::Texture,
    /// Each part of the top light, with its fade.
    top: Vec<(gdk::Texture, TopLight)>,
}

impl Sheet {
    fn new(wallpaper: &Wallpaper, look: Look, base: [f32; 3]) -> Self {
        let body = layer(&wallpaper.far, base, |far| {
            fitted(base, body_delta(far, wallpaper.mean, look))
        });
        let top = look.top.map(|light| {
            let image = layer(&wallpaper.near, base, |near| {
                fitted(base, top_delta(near, light))
            });
            (texture(&image), light)
        });
        Self {
            body: texture(&body),
            top: top.into(),
        }
    }
}

/// The textures for one color scheme.
struct Layers {
    dark: bool,
    /// Over the sidebar's color.
    sidebar: Rc<Sheet>,
    /// Over the toolbar strips' color.
    strip: Rc<Sheet>,
    /// The wallpaper's size in pixels, and its fit.
    size: (usize, usize),
    fit: Fit,
}

/// GNOME's background settings.
#[cfg(not(windows))]
type Desktop = (gio::Settings, gio::SettingsSchema);
#[cfg(windows)]
type Desktop = gio::FileMonitor;

#[derive(Default)]
struct State {
    started: bool,
    /// Kept to hear when the desktop's wallpaper changes.
    desktop: Option<Desktop>,
    /// What is showing, or loading.
    source: Option<Source>,
    wallpaper: Option<Rc<Wallpaper>>,
    layers: Option<Rc<Layers>>,
    /// The grain, by scale factor and scheme.
    grain: Vec<(i32, bool, gdk::Texture)>,
    /// Counts loads, so a slow one can't replace a newer one.
    loads: u64,
    surfaces: Vec<glib::WeakRef<GlassLayer>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// Whether the glass draws: the `glass` setting is on.
pub fn active() -> bool {
    crate::preferences::settings()
        .map(|s| s.boolean(keys::GLASS))
        .unwrap_or(true)
}

fn redraw_all() {
    let surfaces: Vec<GlassLayer> = STATE.with_borrow_mut(|state| {
        state.surfaces.retain(|weak| weak.upgrade().is_some());
        state
            .surfaces
            .iter()
            .filter_map(|weak| weak.upgrade())
            .collect()
    });
    for surface in surfaces {
        surface.queue_draw();
    }
}

/// Look for the wallpaper again, and load it if it changed.
fn refresh() {
    let source = if active() {
        current_source(crate::theme::is_dark())
    } else {
        None
    };
    let unchanged = STATE.with_borrow(|state| state.source == source);
    if unchanged {
        redraw_all();
        return;
    }
    let generation = STATE.with_borrow_mut(|state| {
        state.source = source.clone();
        state.loads += 1;
        if source.is_none() {
            state.wallpaper = None;
            state.layers = None;
        }
        state.loads
    });
    let Some(source) = source else {
        redraw_all();
        return;
    };
    // A small copy of the wallpaper is kept. Without one, this reads the
    // whole picture, too long for the window to wait.
    let hold = super::launch::hold_picture("glass");
    glib::spawn_future_local(async move {
        let _hold = hold;
        let wallpaper = gio::spawn_blocking(move || load(&source))
            .await
            .ok()
            .flatten();
        let current = STATE.with_borrow_mut(|state| {
            if state.loads != generation {
                return false;
            }
            // A picture that can't be read leaves the plain surface.
            state.wallpaper = wallpaper.map(Rc::new);
            state.layers = None;
            true
        });
        if current {
            redraw_all();
        }
    });
}

/// Hear about everything that changes the glass. Once, with the first
/// surface.
fn start() {
    if STATE.with_borrow(|state| state.started) {
        return;
    }
    STATE.with_borrow_mut(|state| state.started = true);
    follow_desktop();
    if let Some(settings) = crate::preferences::settings() {
        settings.connect_changed(Some(keys::GLASS), |_, _| refresh());
        settings.connect_changed(Some(keys::GLASS_WALLPAPER), |_, _| refresh());
    }
    refresh();
}

/// Hear when the desktop's wallpaper changes.
#[cfg(not(windows))]
fn follow_desktop() {
    let desktop = gnome_settings();
    if let Some((settings, _)) = &desktop {
        settings.connect_changed(None, |_, key| {
            if key.starts_with("picture-") || key == "primary-color" {
                refresh();
            }
        });
    }
    STATE.with_borrow_mut(|state| state.desktop = desktop);
}

/// Windows writes the wallpaper it shows into one file, and that is what
/// changes.
#[cfg(windows)]
fn follow_desktop() {
    let Some(roaming) = std::env::var_os("APPDATA") else {
        return;
    };
    let themes = Path::new(&roaming).join("Microsoft\\Windows\\Themes");
    let shown = gio::File::for_path(themes.join("TranscodedWallpaper"));
    match shown.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
        Ok(monitor) => {
            monitor.connect_changed(|_, _, _, event| {
                if event == gio::FileMonitorEvent::ChangesDoneHint {
                    refresh();
                }
            });
            STATE.with_borrow_mut(|state| state.desktop = Some(monitor));
        }
        Err(error) => tracing::debug!(%error, "a new wallpaper won't be noticed"),
    }
}

/// The textures for the current wallpaper in one scheme, made the first
/// time they are needed.
fn layers(dark: bool) -> Option<Rc<Layers>> {
    STATE.with_borrow_mut(|state| {
        if let Some(layers) = state.layers.as_ref().filter(|l| l.dark == dark) {
            return Some(layers.clone());
        }
        let wallpaper = state.wallpaper.clone()?;
        let look = if dark { DARK } else { LIGHT };
        let sidebar = Rc::new(Sheet::new(&wallpaper, look, look.base));
        // In dark mode the strips are the sidebar's color, in light mode
        // the panes' white.
        let strip = if dark {
            sidebar.clone()
        } else {
            Rc::new(Sheet::new(&wallpaper, look, [1.0; 3]))
        };
        let layers = Rc::new(Layers {
            dark,
            sidebar,
            strip,
            size: (wallpaper.near.width, wallpaper.near.height),
            fit: wallpaper.fit,
        });
        state.layers = Some(layers.clone());
        Some(layers)
    })
}

fn grain_texture(scale: i32, dark: bool) -> gdk::Texture {
    STATE.with_borrow_mut(|state| {
        if let Some((_, _, texture)) = state
            .grain
            .iter()
            .find(|(s, d, _)| *s == scale && *d == dark)
        {
            return texture.clone();
        }
        let look = if dark { DARK } else { LIGHT };
        let tile = texture(&grain((GRAIN_TILE * scale.max(1)) as usize, look));
        state.grain.push((scale, dark, tile.clone()));
        tile
    })
}

/// `light`'s fade as gradient stops over its extent, `strength` of it at
/// the top.
fn top_light_stops(light: TopLight, strength: f32) -> Vec<gsk::ColorStop> {
    const STEPS: usize = 12;
    (0..=STEPS)
        .map(|i| {
            let t = i as f32 / STEPS as f32;
            let alpha = if i == STEPS {
                0.0
            } else {
                strength * top_light(t * TOP_EXTENT * light.falloff, light)
            };
            gsk::ColorStop::new(t, gdk::RGBA::new(1.0, 1.0, 1.0, alpha))
        })
        .collect()
}

// ---- The widget ---------------------------------------------------------

/// Which surface a layer of glass sits under.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Surface {
    /// The sidebar, from the window's top to its bottom: lit at the top.
    #[default]
    Sidebar,
    /// The toolbar strip over the timeline: a second sheet of glass.
    Timeline,
    /// The toolbar strip over the article: a third.
    Article,
    /// A whole window (the video window): lit at the top.
    Frame,
}

impl Surface {
    /// How much of the wallpaper's light it lets through.
    fn light(self) -> f32 {
        match self {
            Self::Sidebar | Self::Frame => 1.0,
            Self::Timeline => TIMELINE_LIGHT,
            Self::Article => ARTICLE_LIGHT,
        }
    }

    /// How much of what is behind it it takes away, in dark mode.
    fn dim(self) -> f32 {
        match self {
            Self::Sidebar | Self::Frame => 0.0,
            Self::Timeline => TIMELINE_DIM,
            Self::Article => ARTICLE_DIM,
        }
    }

    fn is_strip(self) -> bool {
        matches!(self, Self::Timeline | Self::Article)
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct GlassLayer {
        pub surface: Cell<Surface>,
        /// Where the layer was in its window when last drawn: what it
        /// draws depends on it.
        pub drawn_at: Cell<Option<(f32, f32)>>,
        /// Its window, and the handlers that redraw it when the window
        /// starts or stops filling the screen.
        pub watched: RefCell<Option<(glib::WeakRef<gtk::Window>, [glib::SignalHandlerId; 2])>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GlassLayer {
        const NAME: &'static str = "NnwGlassLayer";
        type Type = super::GlassLayer;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("nnw-glass-layer");
        }
    }

    impl ObjectImpl for GlassLayer {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_can_target(false);
            obj.set_can_focus(false);
            obj.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl WidgetImpl for GlassLayer {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            // It takes whatever its parent has and asks for nothing.
            (0, 0, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.draw(snapshot);
        }

        fn root(&self) {
            self.parent_root();
            let obj = self.obj();
            let Some(window) = obj.root().and_downcast::<gtk::Window>() else {
                return;
            };
            let redraw = {
                let layer = obj.downgrade();
                move |_: &gtk::Window| {
                    if let Some(layer) = layer.upgrade() {
                        layer.queue_draw();
                    }
                }
            };
            let handlers = [
                window.connect_fullscreened_notify(redraw.clone()),
                window.connect_maximized_notify(redraw),
            ];
            self.watched.replace(Some((window.downgrade(), handlers)));
        }

        fn unroot(&self) {
            if let Some((window, handlers)) = self.watched.take()
                && let Some(window) = window.upgrade()
            {
                for handler in handlers {
                    window.disconnect(handler);
                }
            }
            self.parent_unroot();
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            // GTK keeps a moved widget's drawing, but the glass shows the
            // part of the wallpaper behind it: draw again once it moves
            // (a toolbar strip as the sidebar or a divider moves).
            let obj = self.obj();
            let at = obj.root().and_then(|root| {
                obj.compute_point(&root, &graphene::Point::zero())
                    .map(|point| (point.x(), point.y()))
            });
            if at.is_some() && at != self.drawn_at.get() {
                obj.queue_draw();
            }
        }
    }

    impl GlassLayer {
        fn draw(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let surface = self.surface.get();
            let dark = crate::theme::is_dark();
            if !active() {
                return;
            }
            let (width, height) = (obj.width() as f32, obj.height() as f32);
            let Some(window) = obj.root().and_downcast::<gtk::Window>() else {
                return;
            };
            // Filling the screen, nothing of the desktop is around the
            // window, as in a macOS full-screen space: no light comes
            // through.
            if fills_screen(&window) {
                return;
            }
            let Some(origin) = obj.compute_point(&window, &graphene::Point::zero()) else {
                return;
            };
            self.drawn_at.set(Some((origin.x(), origin.y())));
            let Some(monitor) = window
                .surface()
                .and_then(|s| WidgetExt::display(&window).monitor_at_surface(&s))
            else {
                return;
            };
            let Some(layers) = layers(dark) else {
                return;
            };
            if width <= 0.0 || height <= 0.0 {
                return;
            }
            let geometry = monitor.geometry();
            let screen = (geometry.width() as f32, geometry.height() as f32);
            let corner = window_corner(screen, (window.width() as f32, window.height() as f32));
            // The wallpaper, in this widget's coordinates.
            let [x, y, w, h] = wallpaper_rect(layers.size, layers.fit, screen);
            let picture =
                graphene::Rect::new(x - corner.0 - origin.x(), y - corner.1 - origin.y(), w, h);

            let whole = graphene::Rect::new(0.0, 0.0, width, height);
            snapshot.push_clip(&whole);
            if dark && surface.is_strip() {
                snapshot.append_color(&gdk::RGBA::new(0.0, 0.0, 0.0, surface.dim()), &whole);
            }
            let strength = surface.light()
                * if surface.is_strip() && !dark {
                    ON_WHITE
                } else {
                    1.0
                };
            let sheet = if surface.is_strip() {
                &layers.strip
            } else {
                &layers.sidebar
            };
            snapshot.push_opacity(f64::from(strength));
            snapshot.append_scaled_texture(&sheet.body, gsk::ScalingFilter::Linear, &picture);
            snapshot.pop();
            for (texture, light) in &sheet.top {
                let top = -origin.y();
                let extent = TOP_EXTENT * light.falloff;
                if top + extent <= 0.0 {
                    continue;
                }
                let lit = graphene::Rect::new(0.0, 0.0, width, (top + extent).min(height));
                snapshot.push_mask(gsk::MaskMode::Alpha);
                snapshot.append_linear_gradient(
                    &lit,
                    &graphene::Point::new(0.0, top),
                    &graphene::Point::new(0.0, top + extent),
                    &top_light_stops(*light, strength),
                );
                snapshot.pop();
                snapshot.append_scaled_texture(texture, gsk::ScalingFilter::Linear, &picture);
                snapshot.pop();
            }
            // The grain, lined up with the window so surfaces side by
            // side show one sheet of glass.
            let tile = GRAIN_TILE as f32;
            let cell = graphene::Rect::new(
                -origin.x().rem_euclid(tile),
                -origin.y().rem_euclid(tile),
                tile,
                tile,
            );
            snapshot.push_repeat(&graphene::Rect::new(0.0, 0.0, width, height), Some(&cell));
            snapshot.append_scaled_texture(
                &grain_texture(obj.scale_factor(), dark),
                gsk::ScalingFilter::Nearest,
                &cell,
            );
            snapshot.pop();
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct GlassLayer(ObjectSubclass<imp::GlassLayer>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl GlassLayer {
    fn new(surface: Surface) -> Self {
        let layer: Self = glib::Object::new();
        layer.imp().surface.set(surface);
        STATE.with_borrow_mut(|state| state.surfaces.push(layer.downgrade()));
        // The scheme picks the look, and GNOME may show another picture.
        crate::theme::connect_dark_changed(&layer, |_| refresh());
        start();
        layer
    }
}

/// Put glass under `widget`'s other children. `widget` must stack them
/// (a `BinLayout`: the sidebar, a toolbar strip's `WindowHandle`). A
/// strip's handle takes the band's color (`.nnw-band`), under the glass.
pub fn underlay(widget: &impl IsA<gtk::Widget>, surface: Surface) {
    let widget = widget.as_ref();
    if surface.is_strip() {
        widget.add_css_class("nnw-band");
    }
    let layer = GlassLayer::new(surface);
    layer.insert_after(widget, None::<&gtk::Widget>);
    // The parent doesn't know about it, so it won't unparent it.
    let layer = layer.downgrade();
    widget.connect_destroy(move |_| {
        if let Some(layer) = layer.upgrade() {
            layer.unparent();
        }
    });
}

// ---- Preferences ----------------------------------------------------------

/// Keep a small copy of the picture at `original` in wirespan's data
/// folder and have the glass show it. A copy, so the choice outlives the
/// file and works in a Flatpak, which sees a chosen file only once.
fn keep_copy(original: PathBuf, settings: gio::Settings) {
    let Ok(dir) = wirespan_core::paths::data_dir() else {
        return;
    };
    let copy = dir.join("glass-wallpaper.png");
    glib::spawn_future_local(async move {
        let saved = {
            let copy = copy.clone();
            gio::spawn_blocking(move || -> Result<(), String> {
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(&original, KEPT_WIDTH, -1, true)
                    .and_then(|pixbuf| pixbuf.savev(&copy, "png", &[]))
                    .map_err(|e| e.to_string())
            })
            .await
        };
        match saved {
            Ok(Ok(())) => {
                // The same path as last time doesn't change the setting:
                // load it again regardless.
                STATE.with_borrow_mut(|state| state.source = None);
                if let Err(e) = settings.set_string(keys::GLASS_WALLPAPER, &copy.to_string_lossy())
                {
                    tracing::warn!(?e, "glass: couldn't save the wallpaper setting");
                }
                refresh();
            }
            Ok(Err(e)) => tracing::warn!(%e, "glass: couldn't keep the chosen picture"),
            Err(_) => tracing::warn!("glass: keeping the chosen picture failed"),
        }
    });
}

/// The glass picture's controls: "Use Desktop's" (while a chosen picture
/// is in use) and "Choose…", added to `buttons`, with `status` kept
/// saying which picture the glass shows.
pub fn wallpaper_picker(settings: &gio::Settings, buttons: &gtk::Box, status: &gtk::Label) {
    let choose = gtk::Button::with_label("Choose…");
    let reset = gtk::Button::with_label("Use Desktop's");
    buttons.append(&reset);
    buttons.append(&choose);

    let sync = {
        let reset = reset.downgrade();
        let subtitle = status.downgrade();
        move |settings: &gio::Settings| {
            let (Some(reset), Some(subtitle)) = (reset.upgrade(), subtitle.upgrade()) else {
                return;
            };
            let chosen = !settings.string(keys::GLASS_WALLPAPER).is_empty();
            reset.set_visible(chosen);
            subtitle.set_text(if chosen {
                "A picture you chose."
            } else if desktop_source(crate::theme::is_dark()).is_some() {
                "Your desktop's wallpaper."
            } else {
                "Your desktop's wallpaper can't be found from here: choose the picture it shows."
            });
        }
    };
    sync(settings);
    settings.connect_changed(Some(keys::GLASS_WALLPAPER), move |s, _| sync(s));

    {
        let settings = settings.clone();
        choose.connect_clicked(move |button| {
            let pictures = gtk::FileFilter::new();
            pictures.set_name(Some("Pictures"));
            pictures.add_pixbuf_formats();
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&pictures);
            let dialog = gtk::FileDialog::builder()
                .title("Choose the Picture for the Glass")
                .modal(true)
                .filters(&filters)
                .build();
            let window = button.root().and_downcast::<gtk::Window>();
            let settings = settings.clone();
            dialog.open(window.as_ref(), None::<&gio::Cancellable>, move |result| {
                if let Some(path) = result.ok().and_then(|file| file.path()) {
                    keep_copy(path, settings);
                }
            });
        });
    }
    {
        let settings = settings.clone();
        reset.connect_clicked(move |_| {
            if let Err(e) = settings.set_string(keys::GLASS_WALLPAPER, "") {
                tracing::warn!(?e, "glass: couldn't save the wallpaper setting");
            }
        });
    }
}

/// The window's light rim, drawn over everything (`.nnw-rim`).
fn rim() -> gtk::Box {
    let rim = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    rim.add_css_class("nnw-rim");
    rim.set_can_target(false);
    rim.set_can_focus(false);
    rim
}

/// Glass under the main window's sidebar, and its rim. The toolbar band
/// gets its glass in `toolbar.rs`, with its strips.
pub fn install(window: &crate::ui::window::WirespanWindow) {
    let imp = window.imp();
    underlay(&imp.sidebar_view.get(), Surface::Sidebar);
    imp.toast_overlay.get().add_overlay(&rim());
}

/// The video window in this look: the player inset in a sheet of glass,
/// with the window's buttons and title on the glass above it.
pub fn frame_video(dialog: &gtk::Window, player: &impl IsA<gtk::Widget>) {
    super::toolbar::detach(player);
    let well = gtk::Box::new(gtk::Orientation::Vertical, 0);
    well.add_css_class("nnw-video-well");
    well.set_overflow(gtk::Overflow::Hidden);
    well.append(player);

    let title = gtk::Label::new(dialog.title().as_deref());
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&glass_bar(&title)));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("nnw-video-frame");
    content.append(&handle);
    content.append(&well);
    glass_window(dialog, &content);
}

/// The bar across the top of a glass window: its buttons, as the
/// `window-buttons` setting places them, either side of `title`.
pub fn glass_bar(title: &gtk::Label) -> gtk::CenterBox {
    let start = super::toolbar::window_controls(gtk::PackType::Start);
    let end = super::toolbar::window_controls(gtk::PackType::End);
    super::toolbar::follow_window_buttons_setting(&start, &end);
    title.add_css_class("nnw-glass-title");
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let bar = gtk::CenterBox::new();
    bar.add_css_class("nnw-glass-bar");
    bar.set_start_widget(Some(&start));
    bar.set_center_widget(Some(title));
    bar.set_end_widget(Some(&end));
    bar
}

/// Make `content` the whole of `window`, on a sheet of the sidebar's
/// glass with the light rim over it, and no title bar of GTK's.
pub fn glass_window(window: &gtk::Window, content: &impl IsA<gtk::Widget>) {
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&GlassLayer::new(Surface::Frame)));
    overlay.add_overlay(content);
    overlay.set_measure_overlay(content, true);
    overlay.add_overlay(&rim());

    window.add_css_class("nnw-glass-window");
    window.set_titlebar(Some(&super::sheet::no_titlebar()));
    window.set_child(Some(&overlay));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 3], b: [f32; 3], tolerance: f32) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() <= tolerance)
    }

    fn bytes(c: [u8; 3]) -> [f32; 3] {
        c.map(|v| f32::from(v) / 255.0)
    }

    /// The color drawn over `base` where `pixel` (premultiplied) lands.
    fn over(base: [f32; 3], pixel: [f32; 4], strength: f32) -> [f32; 3] {
        let [r, g, b, a] = pixel.map(|c| c * strength);
        let color = [r, g, b];
        [0, 1, 2].map(|i| base[i] * (1.0 - a) + color[i])
    }

    /// The reference's sky behind the window's top, blurred.
    const SKY: [u8; 3] = [153, 171, 208];

    /// Down the sidebar's top, as measured: (d points from the window's
    /// top, what the light adds to the body there).
    const MEASURED: &[(f32, [f32; 3])] = &[
        (1.0, [7.0, 13.0, 30.0]),
        (4.0, [6.0, 12.0, 27.0]),
        (12.0, [4.0, 9.0, 23.0]),
        (32.0, [3.0, 6.0, 15.0]),
        (52.0, [1.0, 4.0, 11.0]),
        (72.0, [1.0, 3.0, 8.0]),
        (92.0, [1.0, 2.0, 6.0]),
        (112.0, [0.0, 2.0, 5.0]),
        (132.0, [0.0, 1.0, 3.0]),
        (152.0, [0.0, 1.0, 2.0]),
        (172.0, [0.0, 1.0, 1.0]),
    ];

    /// Three sheets of glass, each letting in less than the one to its
    /// left by the same step.
    #[test]
    fn each_pane_lets_in_less_than_the_one_before() {
        let [sidebar, timeline, article] =
            [Surface::Sidebar, Surface::Timeline, Surface::Article].map(Surface::light);
        assert!(sidebar > timeline && timeline > article && article > 0.0);
        assert!(((sidebar - timeline) - (timeline - article)).abs() < 1e-6);
    }

    /// White glass takes the light's color by losing the rest of it, and
    /// a surface with room takes the light as it is.
    #[test]
    fn white_glass_shows_the_lights_color() {
        let blue = [-0.02, -0.01, 0.03];
        assert_eq!(fitted([0.5; 3], blue), blue);
        let on_white = fitted([1.0; 3], blue);
        assert!(close(on_white, [-0.05, -0.04, 0.0], 1e-6), "{on_white:?}");
        // Light alone, with no color, leaves white white.
        assert!(close(fitted([1.0; 3], [0.02; 3]), [0.0; 3], 1e-6));
    }

    /// The sky gives the sidebar's top the measured colors all the way
    /// down, and none past the glow's extent.
    #[test]
    fn the_top_light_matches_the_screenshots() {
        for &(d, want) in MEASURED {
            let got = top_total(bytes(SKY), DARK, d).map(|c| c * 255.0);
            assert!(close(got, want, 2.0), "{d}pt: {got:?} vs {want:?}");
        }
        let gone = top_total(bytes(SKY), DARK, TOP_EXTENT * 70.0);
        assert!(gone.iter().all(|c| c * 255.0 < 0.3), "{gone:?}");
    }

    /// A changed picture at the same path gets a new shrunk copy, and the
    /// copy reads back with the pixels it was saved with.
    #[test]
    fn small_copies_follow_the_picture() {
        let dir = std::env::temp_dir().join(format!("wirespan-glass-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wall.png");
        let pixbuf =
            gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 4, 2).unwrap();
        pixbuf.fill(0x336699ff);
        pixbuf.savev(&path, "png", &[]).unwrap();
        let first = small_copy_path(&path).unwrap();
        assert_eq!(small_copy_path(&path), Some(first.clone()));
        std::fs::write(&path, b"changed").unwrap();
        assert_ne!(small_copy_path(&path), Some(first));

        let small = dir.join("small").join("copy.png");
        keep_small_copy(&pixbuf, &small);
        let back = gtk::gdk_pixbuf::Pixbuf::from_file(&small).unwrap();
        assert_eq!((back.width(), back.height()), (4, 2));
        assert_eq!(&back.read_pixel_bytes()[..3], &[0x33, 0x66, 0x99]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_fades_run_from_full_to_nothing() {
        for light in DARK.top {
            for strength in [1.0, 0.5] {
                let stops = top_light_stops(light, strength);
                assert_eq!(stops.first().map(|s| s.offset()), Some(0.0));
                assert_eq!(stops.first().map(|s| s.color().alpha()), Some(strength));
                assert_eq!(stops.last().map(|s| s.color().alpha()), Some(0.0));
            }
        }
    }

    /// Drawn through the fade, the layer adds that share of the light.
    #[test]
    fn a_faded_layer_adds_that_share_of_the_light() {
        let sky = Picture {
            width: 1,
            height: 1,
            pixels: vec![bytes(SKY)],
        };
        let light = DARK.top[0];
        let image = layer(&sky, DARK.base, |near| top_delta(near, light));
        let edge = over(DARK.base, image.pixels[0], 1.0);
        let half = over(DARK.base, image.pixels[0], 0.5);
        let want = top_delta(sky.pixels[0], light);
        for c in 0..3 {
            assert!((edge[c] - DARK.base[c] - want[c]).abs() < 1e-4);
            assert!((half[c] - DARK.base[c] - want[c] / 2.0).abs() < 1e-4);
        }
    }

    /// The body moves only a few levels whatever the wallpaper, and a
    /// gray wallpaper as bright as the whole picture moves it not at all.
    #[test]
    fn the_body_stays_subtle() {
        let mean = bytes([150, 140, 125]);
        assert!(close(body_delta([0.5; 3], [0.5; 3], DARK), [0.0; 3], 1e-6));
        for look in [DARK, LIGHT] {
            for far in [[0.0; 3], [1.0; 3], bytes(SKY), bytes([49, 44, 46])] {
                let delta = body_delta(far, mean, look).map(|c| c * 255.0);
                assert!(delta.iter().all(|c| c.abs() <= 7.0), "{delta:?}");
            }
        }
    }

    #[test]
    fn the_grain_is_a_level_either_way_and_the_same_each_time() {
        let tile = grain(64, DARK);
        assert_eq!(tile, grain(64, DARK));
        let mut lighter = 0;
        for pixel in &tile.pixels {
            let color = over(DARK.base, *pixel, 1.0);
            let step = (color[0] - DARK.base[0]) * 255.0;
            assert!(step.abs() <= 1.01, "{step}");
            if step > 0.0 {
                lighter += 1;
            }
        }
        // About half lighter, half darker.
        assert!((1500..2600).contains(&lighter), "{lighter}");
    }

    #[test]
    fn a_blur_keeps_flat_color_flat_and_spreads_a_spot() {
        let flat = Picture {
            width: 20,
            height: 10,
            pixels: vec![[0.2, 0.4, 0.6]; 200],
        };
        let blurred = flat.blurred(3.0);
        assert!(
            blurred
                .pixels
                .iter()
                .all(|p| close(*p, [0.2, 0.4, 0.6], 1e-5))
        );

        let mut spot = Picture {
            width: 21,
            height: 21,
            pixels: vec![[0.0; 3]; 441],
        };
        spot.pixels[10 * 21 + 10] = [1.0; 3];
        let blurred = spot.blurred(2.0);
        let total: f32 = blurred.pixels.iter().map(|p| p[0]).sum();
        assert!((total - 1.0).abs() < 1e-3, "{total}");
        assert!(blurred.pixels[10 * 21 + 10][0] < 0.1);
        assert!(blurred.pixels[10 * 21 + 12][0] > 0.0);
        assert!(blurred.pixels[12 * 21 + 10][0] > 0.0);
    }

    #[test]
    fn the_wallpaper_covers_the_monitor_centered() {
        // A 4:3 picture on a 16:10 monitor: as wide as it, cropped top
        // and bottom.
        let [x, y, w, h] = wallpaper_rect((400, 300), Fit::Cover, (1600.0, 1000.0));
        assert_eq!((x, w), (0.0, 1600.0));
        assert_eq!(h, 1200.0);
        assert_eq!(y, -100.0);
        assert_eq!(
            wallpaper_rect((400, 300), Fit::Stretch, (1600.0, 1000.0)),
            [0.0, 0.0, 1600.0, 1000.0]
        );
    }

    #[test]
    fn a_window_is_taken_to_be_centered() {
        assert_eq!(
            window_corner((1600.0, 1000.0), (1200.0, 800.0)),
            (200.0, 100.0)
        );
        assert_eq!(
            window_corner((1600.0, 1000.0), (1800.0, 900.0)),
            (0.0, 50.0)
        );
    }

    #[test]
    fn plasmas_wallpaper_is_found_in_its_config() {
        let config = "\
[Containments][1]\n\
plugin=org.kde.panel\n\
\n\
[Containments][2][Wallpaper][org.kde.color][General]\n\
Color=0,0,0\n\
\n\
[Containments][2][Wallpaper][org.kde.image][General]\n\
Image=file:///home/me/Pictures/coast.jpg\n\
SlidePaths=/usr/share/wallpapers/\n";
        assert_eq!(
            kde_image(config).as_deref(),
            Some("file:///home/me/Pictures/coast.jpg")
        );
        assert_eq!(kde_image("[General]\nImage=elsewhere.png\n"), None);
    }

    /// The looks are tuned against the appearance's own sidebar color.
    #[test]
    fn the_looks_match_the_palette() {
        for (look, dark) in [(LIGHT, false), (DARK, true)] {
            let css = super::super::palette::custom_properties(dark);
            let key = "--nnw-sidebar-bg: #";
            let at = css.find(key).unwrap() + key.len();
            let hex = &css[at..at + 6];
            let sidebar = [0, 2, 4]
                .map(|i| f32::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap()) / 255.0);
            assert!(close(sidebar, look.base, 0.003), "{sidebar:?}");
        }
    }
}
