// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Timeline thumbnails, as NetNewsWire for Mac draws them (Settings ›
//! Timeline › Thumbnails: None, Small or Large; `timeline-thumbnails`).
//!
//! - Small: a 76pt square at the right of the text, lined up with the
//!   title (`TimelineCellAppearance.thumbnailMaximumDimension`), decoded so
//!   the shorter side is 256 px and cropped to a square from the bottom
//!   and sides, never the top, so faces are less likely to be cut.
//! - Large: under the text and icon, 180pt tall across the row, the image
//!   aspect-fit and centred, decoded at most 1200 px wide and 360 px tall.
//!
//! [`super::image_finder`] picks the image. It is downloaded through
//! Wirespan's size-capped image cache and decoded off the main thread; an
//! image that won't download or decode, or that turns out too small or
//! too narrow, is remembered and the next candidate tried, as
//! `ArticleThumbnailFinder` does. Decoded thumbnails stay in a small
//! byte-capped cache so scrolling back doesn't decode them again.
//! A placeholder fill (`thumbnailPlaceholder`) shows until the image
//! arrives.
//!
//! Memory: gdk-pixbuf (2.44, through glycin) decodes an image at full
//! size and then scales it, where `CGImageSource` decodes straight to the
//! thumbnail size. So the size is read from the image's header first:
//! images in flight share a budget of [`DECODE_BUDGET_MEGAPIXELS`] (about
//! 96 MB of pixels), one larger than the whole budget is skipped (the
//! next candidate is tried), and one too small to be a thumbnail isn't
//! decoded at all. At most four images download and two decode at once,
//! and only while their row still wants them, so a fast scroll doesn't
//! queue work for rows long gone.

use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gdk_pixbuf, gio, glib, graphene, gsk};

use super::image_finder;
use crate::network::ImageCache;

/// `thumbnailMaximumDimension`, `thumbnailMarginLeft`.
pub const SMALL_SIDE: i32 = 76;
pub const SMALL_MARGIN: i32 = 8;
/// `largeThumbnailHeight`, `largeThumbnailMarginTop`.
pub const LARGE_HEIGHT: i32 = 180;
pub const LARGE_MARGIN: i32 = 8;
/// `thumbnailCornerRadius`.
const CORNER_RADIUS: f32 = 4.0;

/// `ThumbnailDownloader`'s decode sizes.
const SMALL_PIXEL_SIZE: u32 = 256;
const LARGE_MAX_PIXEL_SIZE: u32 = 1200;
const LARGE_MAX_PIXEL_HEIGHT: u32 = 360;
/// Decoded thumbnails kept, by bytes.
const CACHE_BYTE_LIMIT: usize = 32 * 1024 * 1024;
/// Images downloading, and decoding, at once.
static DOWNLOADS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
static DECODES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
/// Megapixels decoding at once, at full size: about 96 MB of RGBA.
pub const DECODE_BUDGET_MEGAPIXELS: u32 = 24;
static DECODE_BUDGET: tokio::sync::Semaphore =
    tokio::sync::Semaphore::const_new(DECODE_BUDGET_MEGAPIXELS as usize);
/// What an image whose header can't be read counts for.
const UNKNOWN_MEGAPIXELS: u32 = 8;

/// How thumbnails show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Small,
    Large,
}

/// The `timeline-thumbnails` setting; `None` when thumbnails are off.
pub fn mode() -> Option<Mode> {
    let settings = crate::preferences::settings()?;
    match settings.string(super::keys::TIMELINE_THUMBNAILS).as_str() {
        "small" => Some(Mode::Small),
        "large" => Some(Mode::Large),
        _ => None,
    }
}

/// The first of an article's candidates that hasn't failed.
pub fn url_for(candidates: &[String]) -> Option<&String> {
    FAILED.with_borrow(|failed| candidates.iter().find(|url| !failed.contains(*url)))
}

thread_local! {
    /// URLs that wouldn't download or decode, or aren't thumbnail-sized.
    static FAILED: RefCell<HashSet<String>> = RefCell::default();
    /// Decoded thumbnails, most recently used last.
    static CACHE: RefCell<TextureCache> = RefCell::default();
}

#[derive(Default)]
struct TextureCache {
    entries: VecDeque<((Mode, String), gdk::Texture, usize)>,
    bytes: usize,
}

impl TextureCache {
    fn get(&mut self, key: &(Mode, String)) -> Option<gdk::Texture> {
        let index = self.entries.iter().position(|(k, _, _)| k == key)?;
        let entry = self.entries.remove(index)?;
        let texture = entry.1.clone();
        self.entries.push_back(entry);
        Some(texture)
    }

    fn insert(&mut self, key: (Mode, String), texture: gdk::Texture) {
        let size = texture.width() as usize * texture.height() as usize * 4;
        self.bytes += size;
        self.entries.push_back((key, texture, size));
        while self.bytes > CACHE_BYTE_LIMIT
            && let Some((_, _, size)) = self.entries.pop_front()
        {
            self.bytes -= size;
        }
    }
}

/// Load the first usable thumbnail among `candidates` and hand it to
/// `done`, or `None` when none works out. Gives up, without calling
/// `done`, once `wanted` says the row has moved on.
pub fn request(
    cache: &Arc<ImageCache>,
    candidates: Vec<String>,
    mode: Mode,
    wanted: impl Fn() -> bool + 'static,
    done: impl FnOnce(Option<gdk::Texture>) + 'static,
) {
    if let Some(url) = url_for(&candidates)
        && let Some(texture) = CACHE.with_borrow_mut(|c| c.get(&(mode, url.clone())))
    {
        done(Some(texture));
        return;
    }
    let cache = cache.clone();
    let hold = super::launch::hold_picture("thumbnail");
    glib::spawn_future_local(async move {
        let _hold = hold;
        for url in candidates {
            if FAILED.with_borrow(|failed| failed.contains(&url)) {
                continue;
            }
            let key = (mode, url.clone());
            if let Some(texture) = CACHE.with_borrow_mut(|c| c.get(&key)) {
                done(Some(texture));
                return;
            }
            let Ok(download) = DOWNLOADS.acquire().await else {
                return;
            };
            if !wanted() {
                return;
            }
            let bytes = image_bytes(&cache, &url).await;
            drop(download);
            let Some(bytes) = bytes else {
                FAILED.with_borrow_mut(|failed| failed.insert(url));
                continue;
            };
            let megapixels = match header_size(&bytes) {
                Some((width, height)) => {
                    if !image_finder::has_significant_dimensions(Some(width), Some(height)) {
                        FAILED.with_borrow_mut(|failed| failed.insert(url));
                        continue;
                    }
                    (u64::from(width) * u64::from(height)).div_ceil(1_000_000) as u32
                }
                None => UNKNOWN_MEGAPIXELS,
            };
            if megapixels > DECODE_BUDGET_MEGAPIXELS {
                tracing::debug!(%url, megapixels, "nnw thumbnail: too large to decode");
                FAILED.with_borrow_mut(|failed| failed.insert(url));
                continue;
            }
            let Ok(turn) = DECODES.acquire().await else {
                return;
            };
            let Ok(budget) = DECODE_BUDGET.acquire_many(megapixels.max(1)).await else {
                return;
            };
            if !wanted() {
                return;
            }
            let decoded = gio::spawn_blocking(move || decode(&bytes, mode))
                .await
                .unwrap_or(Err(Rejected));
            drop((turn, budget));
            match decoded.map(Decoded::texture) {
                Ok(texture) => {
                    CACHE.with_borrow_mut(|c| c.insert(key, texture.clone()));
                    done(Some(texture));
                    return;
                }
                Err(Rejected) => {
                    tracing::debug!(%url, "nnw thumbnail: unusable");
                    FAILED.with_borrow_mut(|failed| failed.insert(url));
                }
            }
        }
        done(None);
    });
}

/// The image's bytes: read with GIO from Wirespan's image disk cache when
/// the file is there, otherwise fetched through the image cache, which
/// downloads it and stores it on disk.
///
/// Not `ImageCache::image` every time: it reads files on tokio's blocking
/// threads, keeps a copy in its in-memory cache and hands back another,
/// freed on this thread, and mimalloc keeps the memory freed across
/// threads. Scrolling through a few hundred thumbnails that way left the
/// process some 250 MB larger; GLib's reads (glibc memory, freed in one
/// piece) leave nothing behind.
async fn image_bytes(cache: &ImageCache, url: &str) -> Option<glib::Bytes> {
    if let Ok(dir) = crate::paths::image_cache_dir() {
        let path = dir.join(crate::network::cache::cache_filename(url));
        if let Ok((bytes, _)) = gio::File::for_path(path).load_bytes_future().await {
            return Some(bytes);
        }
    }
    cache
        .image(url)
        .await
        .map(|bytes| glib::Bytes::from(&bytes[..]))
}

/// An image's pixel size from its header: PNG, JPEG, GIF and WebP.
fn header_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let be16 = |at: usize| {
        Some(u32::from(u16::from_be_bytes(
            bytes.get(at..at + 2)?.try_into().ok()?,
        )))
    };
    let le16 = |at: usize| {
        Some(u32::from(u16::from_le_bytes(
            bytes.get(at..at + 2)?.try_into().ok()?,
        )))
    };
    let be32 = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let le24 = |at: usize| {
        let b = bytes.get(at..at + 3)?;
        Some(u32::from(b[0]) | u32::from(b[1]) << 8 | u32::from(b[2]) << 16)
    };
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.get(12..16) == Some(b"IHDR") {
        return Some((be32(16)?, be32(20)?));
    }
    if bytes.starts_with(b"GIF8") {
        return Some((le16(6)?, le16(8)?));
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return match bytes.get(12..16)? {
            b"VP8 " => Some((le16(26)? & 0x3fff, le16(28)? & 0x3fff)),
            b"VP8L" => {
                let bits = u32::from_le_bytes(bytes.get(21..25)?.try_into().ok()?);
                Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
            }
            b"VP8X" => Some((le24(24)? + 1, le24(27)? + 1)),
            _ => None,
        };
    }
    if bytes.starts_with(&[0xff, 0xd8]) {
        // Segments up to the first start-of-frame (SOF0–SOF15 but DHT,
        // JPG and DAC): length, precision, height, width.
        let mut at = 2;
        while at + 4 <= bytes.len() {
            if bytes[at] != 0xff {
                return None;
            }
            let marker = bytes[at + 1];
            if marker == 0xff {
                at += 1;
                continue;
            }
            if matches!(marker, 0x01 | 0xd0..=0xd9) {
                at += 2;
                continue;
            }
            if matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
                return Some((be16(at + 7)?, be16(at + 5)?));
            }
            at += 2 + be16(at + 2)? as usize;
        }
    }
    None
}

/// The image wouldn't decode or isn't thumbnail-sized.
#[derive(Debug)]
struct Rejected;

/// Pixels decoded off the main thread.
struct Decoded {
    bytes: glib::Bytes,
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
}

impl Decoded {
    fn texture(self) -> gdk::Texture {
        let format = if self.alpha {
            gdk::MemoryFormat::R8g8b8a8
        } else {
            gdk::MemoryFormat::R8g8b8
        };
        gdk::MemoryTexture::new(self.width, self.height, format, &self.bytes, self.stride).upcast()
    }
}

/// The decoded size for an image `width`×`height`: for small mode the
/// shorter side becomes 256 (never scaled up); for large mode the image
/// fits in 1200 px and is at most 360 px tall.
fn decode_size(width: u32, height: u32, mode: Mode) -> (u32, u32) {
    let (w, h) = (f64::from(width), f64::from(height));
    let scale = match mode {
        Mode::Small => f64::from(SMALL_PIXEL_SIZE) / w.min(h),
        Mode::Large => {
            (f64::from(LARGE_MAX_PIXEL_SIZE) / w.max(h)).min(f64::from(LARGE_MAX_PIXEL_HEIGHT) / h)
        }
    }
    .min(1.0);
    (
        ((w * scale).round() as u32).max(1),
        ((h * scale).round() as u32).max(1),
    )
}

/// The square `decodedSquareImage` keeps of a `width`×`height` image:
/// `(x, y, side)`, centred across and anchored at the top.
fn square_crop(width: u32, height: u32) -> (u32, u32, u32) {
    let side = width.min(height);
    ((width - side) / 2, 0, side)
}

fn decode(bytes: &[u8], mode: Mode) -> Result<Decoded, Rejected> {
    let loader = gdk_pixbuf::PixbufLoader::new();
    let original = std::rc::Rc::new(Cell::new((0u32, 0u32)));
    {
        let original = original.clone();
        loader.connect_size_prepared(move |loader, width, height| {
            let (width, height) = (width.max(1) as u32, height.max(1) as u32);
            original.set((width, height));
            let (w, h) = decode_size(width, height, mode);
            loader.set_size(w as i32, h as i32);
        });
    }
    // The size is known only once the loader has all the data (gdk-pixbuf
    // 2.44 decodes through glycin), so it's checked after closing.
    let written = loader.write(bytes).and_then(|()| loader.close());
    let (width, height) = original.get();
    if written.is_err() || !image_finder::has_significant_dimensions(Some(width), Some(height)) {
        let _ = loader.close();
        return Err(Rejected);
    }
    let mut pixbuf = loader.pixbuf().ok_or(Rejected)?;
    if let Some(rotated) = pixbuf.apply_embedded_orientation() {
        pixbuf = rotated;
    }
    if mode == Mode::Small {
        let (x, y, side) = square_crop(pixbuf.width() as u32, pixbuf.height() as u32);
        pixbuf = pixbuf
            .new_subpixbuf(x as i32, y as i32, side as i32, side as i32)
            .copy()
            .ok_or(Rejected)?;
    }
    let channels = pixbuf.n_channels();
    if pixbuf.bits_per_sample() != 8 || !(channels == 3 || channels == 4) {
        return Err(Rejected);
    }
    Ok(Decoded {
        bytes: pixbuf.read_pixel_bytes(),
        width: pixbuf.width(),
        height: pixbuf.height(),
        stride: pixbuf.rowstride() as usize,
        alpha: pixbuf.has_alpha(),
    })
}

// ---- ThumbnailView ---------------------------------------------------

mod imp {
    use super::*;

    pub struct ThumbnailView {
        pub texture: RefCell<Option<gdk::Texture>>,
        pub mode: Cell<Mode>,
    }

    impl Default for ThumbnailView {
        fn default() -> Self {
            Self {
                texture: RefCell::default(),
                mode: Cell::new(Mode::Small),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ThumbnailView {
        const NAME: &'static str = "NnwThumbnailView";
        type Type = super::ThumbnailView;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("nnw-thumbnail");
        }
    }

    impl ObjectImpl for ThumbnailView {}

    impl WidgetImpl for ThumbnailView {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let size = match (self.mode.get(), orientation) {
                (Mode::Small, _) => SMALL_SIDE,
                (Mode::Large, gtk::Orientation::Vertical) => LARGE_HEIGHT,
                (Mode::Large, _) => 0,
            };
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(texture) = self.texture.borrow().clone() else {
                // The CSS background is the placeholder.
                return;
            };
            let widget = self.obj();
            let rect = aspect_fit(
                (texture.width() as f32, texture.height() as f32),
                (widget.width() as f32, widget.height() as f32),
            );
            let corner = graphene::Size::new(CORNER_RADIUS, CORNER_RADIUS);
            snapshot
                .push_rounded_clip(&gsk::RoundedRect::new(rect, corner, corner, corner, corner));
            snapshot.append_scaled_texture(&texture, gsk::ScalingFilter::Trilinear, &rect);
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct ThumbnailView(ObjectSubclass<imp::ThumbnailView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ThumbnailView {
    pub fn new(mode: Mode) -> Self {
        let view: Self = glib::Object::new();
        view.imp().mode.set(mode);
        view.add_css_class(match mode {
            Mode::Small => "nnw-thumbnail-small",
            Mode::Large => "nnw-thumbnail-large",
        });
        view.set_visible(false);
        view
    }

    /// The image, or `None` for the placeholder.
    pub fn set_texture(&self, texture: Option<&gdk::Texture>) {
        self.imp().texture.replace(texture.cloned());
        if texture.is_some() {
            self.add_css_class("nnw-loaded");
        } else {
            self.remove_css_class("nnw-loaded");
        }
        self.queue_draw();
    }
}

/// `CGRect.aspectFitRect(for:)`: the image scaled to fit `view` and
/// centred, its sides rounded.
fn aspect_fit(image: (f32, f32), view: (f32, f32)) -> graphene::Rect {
    if image.0 <= 0.0 || image.1 <= 0.0 {
        return graphene::Rect::new(0.0, 0.0, view.0, view.1);
    }
    let scale = (view.0 / image.0).min(view.1 / image.1);
    let (w, h) = ((image.0 * scale).round(), (image.1 * scale).round());
    graphene::Rect::new(
        ((view.0 - w) / 2.0).floor(),
        ((view.1 - h) / 2.0).floor(),
        w,
        h,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_thumbnails_decode_with_a_256_pixel_shorter_side() {
        assert_eq!(decode_size(1600, 900, Mode::Small), (455, 256));
        assert_eq!(decode_size(900, 1600, Mode::Small), (256, 455));
        // Never scaled up.
        assert_eq!(decode_size(200, 120, Mode::Small), (200, 120));
    }

    #[test]
    fn large_thumbnails_fit_1200_wide_and_360_tall() {
        assert_eq!(decode_size(2400, 1200, Mode::Large), (720, 360));
        assert_eq!(decode_size(4000, 500, Mode::Large), (1200, 150));
        assert_eq!(decode_size(300, 200, Mode::Large), (300, 200));
    }

    #[test]
    fn squares_are_cut_from_the_sides_and_bottom_never_the_top() {
        assert_eq!(square_crop(455, 256), (99, 0, 256));
        assert_eq!(square_crop(256, 455), (0, 0, 256));
    }

    fn encoded(width: i32, height: i32, format: &str) -> Vec<u8> {
        let pixbuf =
            gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, width, height).unwrap();
        pixbuf.fill(0x3366_99ff);
        pixbuf.save_to_bufferv(format, &[]).unwrap()
    }

    #[test]
    fn header_sizes_read_without_decoding() {
        assert_eq!(header_size(&encoded(1600, 900, "png")), Some((1600, 900)));
        assert_eq!(header_size(&encoded(1600, 900, "jpeg")), Some((1600, 900)));
        let mut gif = b"GIF89a".to_vec();
        gif.extend([0x40, 0x06, 0x84, 0x03]);
        assert_eq!(header_size(&gif), Some((1600, 900)));
        let webp = |chunk: &[u8; 4], payload: &[u8]| {
            let mut bytes = b"RIFF\0\0\0\0WEBP".to_vec();
            bytes.extend(chunk);
            bytes.extend([0; 4]);
            bytes.extend(payload);
            bytes
        };
        // VP8: frame tag, start code, 14-bit width and height.
        let lossy = webp(
            b"VP8 ",
            &[0, 0, 0, 0x9d, 0x01, 0x2a, 0x40, 0x06, 0x84, 0x03],
        );
        assert_eq!(header_size(&lossy), Some((1600, 900)));
        // VP8L: signature, then width − 1 and height − 1 in 14 bits each.
        let bits: u32 = (1600 - 1) | ((900 - 1) << 14);
        let mut payload = vec![0x2f];
        payload.extend(bits.to_le_bytes());
        assert_eq!(header_size(&webp(b"VP8L", &payload)), Some((1600, 900)));
        // VP8X: flags, reserved, then canvas width − 1 and height − 1.
        let extended = webp(b"VP8X", &[0, 0, 0, 0, 0x3f, 0x06, 0, 0x83, 0x03, 0]);
        assert_eq!(header_size(&extended), Some((1600, 900)));
        assert_eq!(header_size(b"not an image"), None);
    }

    #[test]
    fn decoding_scales_crops_and_rejects() {
        for format in ["png", "jpeg"] {
            let small = decode(&encoded(1600, 900, format), Mode::Small)
                .unwrap_or_else(|_| panic!("{format} small"));
            assert_eq!((small.width, small.height), (256, 256), "{format}");
            let large = decode(&encoded(1600, 900, format), Mode::Large)
                .unwrap_or_else(|_| panic!("{format} large"));
            assert_eq!((large.width, large.height), (640, 360), "{format}");
            // Too small, and too narrow, to be a thumbnail.
            assert!(decode(&encoded(40, 40, format), Mode::Small).is_err());
            assert!(decode(&encoded(700, 100, format), Mode::Small).is_err());
        }
        assert!(decode(b"not an image", Mode::Small).is_err());
    }

    /// `GeometryTests.aspectFitRectCentersALandscapeImageInAWiderRect`.
    #[test]
    fn aspect_fit_centres_the_image() {
        let rect = aspect_fit((1500.0, 1000.0), (400.0, 180.0));
        assert_eq!(
            (rect.x(), rect.y(), rect.width(), rect.height()),
            (65.0, 0.0, 270.0, 180.0)
        );
    }

    #[test]
    fn the_texture_cache_drops_the_least_recently_used_past_its_limit() {
        let texture = |side: i32| -> gdk::Texture {
            let bytes = glib::Bytes::from_owned(vec![0u8; (side * side * 4) as usize]);
            gdk::MemoryTexture::new(
                side,
                side,
                gdk::MemoryFormat::R8g8b8a8,
                &bytes,
                side as usize * 4,
            )
            .upcast()
        };
        let mut cache = TextureCache::default();
        // Each is 1024 × 1024 × 4 = 4 MiB: eight fill the 32 MiB cap.
        for i in 0..8 {
            cache.insert((Mode::Large, i.to_string()), texture(1024));
        }
        assert!(cache.get(&(Mode::Large, "0".into())).is_some());
        cache.insert((Mode::Large, "8".into()), texture(1024));
        assert!(
            cache.get(&(Mode::Large, "0".into())).is_some(),
            "recently used"
        );
        assert!(
            cache.get(&(Mode::Large, "1".into())).is_none(),
            "least recent"
        );
        assert_eq!(cache.bytes, CACHE_BYTE_LIMIT);
    }
}
