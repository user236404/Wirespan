// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! Very large article pictures, shrunk before WebKit draws them.
//!
//! An X post's picture (`name=orig`) is often 4096 px across, and the
//! article column shows it at 600 to 700 px. WebKitGTK scales a picture
//! that much smaller by sampling it, not by averaging it, so fine detail
//! and edges come out jagged and glittering, where NetNewsWire's
//! WKWebView smooths them. So a picture wider or taller than the widest
//! the article column gets ([`COLUMN_MAX`] points, times the screen's
//! scale, so a HiDPI screen keeps its detail) is scaled to fit that here
//! first, with gdk-pixbuf's best filter, and WebKit gets that copy.
//! It is never shrunk below [`MIN_SIDE`], where WebKit's own smoothing
//! takes over cleanly.
//! The cached download stays the original.
//!
//! Shrunk copies are kept in a small byte-capped cache, so reopening an
//! article doesn't scale its pictures again.

use std::cell::RefCell;

use gtk::gdk_pixbuf;
use gtk::gdk_pixbuf::prelude::*;
use gtk::glib;

/// The widest the article column gets, in points: the themes cap their
/// text at about 44em, some 1000 points at the largest text size.
pub const COLUMN_MAX: i32 = 1200;
/// The smallest size a picture is shrunk to, in pixels. WebKit shrinks
/// from here through its own half-size copies, which came out cleaner
/// in testing than a picture shrunk to just over the column's width.
const MIN_SIDE: i32 = 2048;
/// Pictures smaller than this, in bytes, aren't decoded to check: none
/// of them is large enough to matter.
const MIN_BYTES: usize = 256 * 1024;
/// Shrunk copies kept, by bytes.
const CACHE_BYTES: usize = 24 * 1024 * 1024;

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
}

/// Most recently used last.
#[derive(Default)]
struct Cache {
    entries: Vec<(String, glib::Bytes)>,
    bytes: usize,
}

impl Cache {
    fn get(&mut self, url: &str) -> Option<glib::Bytes> {
        let i = self.entries.iter().position(|(u, _)| u == url)?;
        let entry = self.entries.remove(i);
        let bytes = entry.1.clone();
        self.entries.push(entry);
        Some(bytes)
    }

    fn insert(&mut self, url: String, bytes: glib::Bytes) {
        self.bytes += bytes.len();
        self.entries.push((url, bytes));
        while self.bytes > CACHE_BYTES && self.entries.len() > 1 {
            let (_, old) = self.entries.remove(0);
            self.bytes -= old.len();
        }
    }
}

/// A copy already shrunk for `url`, if there is one. Main thread.
pub fn cached(url: &str) -> Option<glib::Bytes> {
    CACHE.with_borrow_mut(|cache| cache.get(url))
}

/// Keep `bytes`, shrunk for `url`. Main thread.
pub fn remember(url: &str, bytes: glib::Bytes) {
    CACHE.with_borrow_mut(|cache| cache.insert(url.to_owned(), bytes));
}

/// The picture scaled to fit `max_side` pixels, re-encoded (JPEG, or PNG
/// where it has transparency); `None` when it already fits, isn't a
/// still JPEG, PNG or WebP, or won't decode. Slow for a large picture:
/// call off the main thread.
pub fn shrink(bytes: &[u8], mime: &str, max_side: i32) -> Option<Vec<u8>> {
    if bytes.len() < MIN_BYTES || !matches!(mime, "image/jpeg" | "image/png" | "image/webp") {
        return None;
    }
    let loader = gdk_pixbuf::PixbufLoader::new();
    loader.write(bytes).ok()?;
    loader.close().ok()?;
    let mut pixbuf = loader.pixbuf()?;
    if let Some(rotated) = pixbuf.apply_embedded_orientation() {
        pixbuf = rotated;
    }
    let (width, height) = fit(pixbuf.width(), pixbuf.height(), max_side.max(MIN_SIDE))?;
    let scaled = pixbuf.scale_simple(width, height, gdk_pixbuf::InterpType::Hyper)?;
    let encoded = if scaled.has_alpha() {
        scaled.save_to_bufferv("png", &[])
    } else {
        scaled.save_to_bufferv("jpeg", &[("quality", "92")])
    };
    encoded.ok()
}

/// The size `width`×`height` shrinks to so its longest side is
/// `max_side`; `None` when it already fits.
fn fit(width: i32, height: i32, max_side: i32) -> Option<(i32, i32)> {
    let longest = width.max(height);
    if longest <= max_side || width <= 0 || height <= 0 || max_side <= 0 {
        return None;
    }
    let scale = f64::from(max_side) / f64::from(longest);
    Some((
        ((f64::from(width) * scale).round() as i32).max(1),
        ((f64::from(height) * scale).round() as i32).max(1),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_large_pictures_shrink() {
        assert_eq!(fit(2048, 1152, 2400), None);
        assert_eq!(fit(1200, 800, 1200), None);
        assert_eq!(fit(4096, 2304, 2048), Some((2048, 1152)));
        assert_eq!(fit(1000, 6000, 1200), Some((200, 1200)));
    }

    #[test]
    fn a_large_jpeg_comes_back_smaller() {
        let pixbuf =
            gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, 4096, 2304).unwrap();
        // Noise, so the JPEG is well over MIN_BYTES.
        let mut seed = 1u32;
        let mut pixels = vec![0u8; (pixbuf.rowstride() * 2304) as usize];
        for p in &mut pixels {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *p = (seed >> 16) as u8;
        }
        let pixbuf = gdk_pixbuf::Pixbuf::from_mut_slice(
            pixels,
            gdk_pixbuf::Colorspace::Rgb,
            false,
            8,
            4096,
            2304,
            pixbuf.rowstride(),
        );
        let jpeg = pixbuf
            .save_to_bufferv("jpeg", &[("quality", "90")])
            .unwrap();
        assert!(jpeg.len() > MIN_BYTES);
        let small = shrink(&jpeg, "image/jpeg", 2048).unwrap();
        let loader = gdk_pixbuf::PixbufLoader::new();
        loader.write(&small).unwrap();
        loader.close().unwrap();
        let out = loader.pixbuf().unwrap();
        assert_eq!((out.width(), out.height()), (2048, 1152));
        assert_eq!(shrink(&small[..], "image/gif", 1024), None);
    }
}
