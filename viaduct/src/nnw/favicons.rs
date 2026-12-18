// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Feed icons for the timeline rows (and, later, the sidebar glow): each
//! feed's icon decoded once into a texture, plus the facts NetNewsWire
//! derives from its pixels.
//!
//! - Preference order follows `IconImageCache.colorIconImage(for:)`: the
//!   feed's own icon, then its favicon.
//! - [`Luminance`] ports `CGImage.calculateLuminanceType()` (RSCore): a
//!   20 × 20 nearest-neighbour sample, Rec. 601 luma, dark under 40, bright
//!   over 180. `IconView` puts a backdrop behind icons that would vanish
//!   against the window (dark ones in dark mode, bright ones in light).
//! - `color` is the icon's dominant color, for the sidebar glow.
//!
//! Textures are kept per feed for the session (favicons are small); a
//! feed with no icon yet is retried after a short while, because a first
//! refresh discovers favicons after the timeline has bound its rows.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use crate::database::accounts::Account;
use crate::network::ImageCache;

/// How long a feed with no usable icon waits before the next attempt.
const RETRY_AFTER: Duration = Duration::from_secs(30);

/// Side of the nearest-neighbour sample grid (RSCore uses 20 × 20).
const SAMPLE: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Luminance {
    Dark,
    Regular,
    Bright,
}

#[derive(Clone)]
pub struct FeedIcon {
    pub texture: gdk::Texture,
    pub luminance: Luminance,
    /// Dominant sRGB color of the visible pixels; `None` when the icon
    /// has none.
    pub color: Option<[u8; 3]>,
}

type Waiter = Box<dyn FnOnce(Option<&FeedIcon>)>;

enum Slot {
    Loading(Vec<Waiter>),
    Ready(FeedIcon),
    Missing(Instant),
}

thread_local! {
    static ICONS: RefCell<HashMap<String, Slot>> = RefCell::new(HashMap::new());
}

/// The feed's icon if it has already loaded.
pub fn cached(feed_id: &str) -> Option<FeedIcon> {
    ICONS.with_borrow(|icons| match icons.get(feed_id) {
        Some(Slot::Ready(icon)) => Some(icon.clone()),
        _ => None,
    })
}

/// Call `done` with the feed's icon: at once when it is loaded (or known
/// to be missing), otherwise when the load finishes.
pub fn request(
    account: &Arc<Account>,
    cache: &Arc<ImageCache>,
    feed_id: &str,
    done: impl FnOnce(Option<&FeedIcon>) + 'static,
) {
    let mut done: Option<Waiter> = Some(Box::new(done));
    let (answer, start) = ICONS.with_borrow_mut(|icons| match icons.get_mut(feed_id) {
        Some(Slot::Ready(icon)) => (Some(Some(icon.clone())), false),
        Some(Slot::Missing(when)) if when.elapsed() < RETRY_AFTER => (Some(None), false),
        Some(Slot::Loading(waiters)) => {
            waiters.extend(done.take());
            (None, false)
        }
        _ => {
            icons.insert(
                feed_id.to_owned(),
                Slot::Loading(done.take().into_iter().collect()),
            );
            (None, true)
        }
    });
    if let (Some(icon), Some(done)) = (answer, done) {
        done(icon.as_ref());
    }
    if start {
        let (account, cache, feed_id) = (account.clone(), cache.clone(), feed_id.to_owned());
        glib::spawn_future_local(async move {
            let icon = load(&account, &cache, &feed_id).await;
            let slot = match &icon {
                Some(icon) => Slot::Ready(icon.clone()),
                None => Slot::Missing(Instant::now()),
            };
            let waiters = ICONS.with_borrow_mut(|icons| match icons.insert(feed_id, slot) {
                Some(Slot::Loading(waiters)) => waiters,
                _ => Vec::new(),
            });
            for waiter in waiters {
                waiter(icon.as_ref());
            }
        });
    }
}

async fn load(account: &Account, cache: &ImageCache, feed_id: &str) -> Option<FeedIcon> {
    let settings = match account.fetch_feed_settings(feed_id.to_owned()).await {
        Ok(Some(settings)) => settings,
        Ok(None) => return None,
        Err(e) => {
            tracing::debug!(?e, "nnw icon: settings fetch failed");
            return None;
        }
    };
    for url in [settings.icon_url, settings.favicon_url]
        .into_iter()
        .flatten()
    {
        let Some(bytes) = cache.favicon(&url).await else {
            continue;
        };
        match gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)) {
            Ok(texture) => {
                let (luminance, color) = analyze_texture(&texture);
                return Some(FeedIcon {
                    texture,
                    luminance,
                    color,
                });
            }
            Err(e) => tracing::debug!(?e, %url, "nnw icon: decode failed"),
        }
    }
    None
}

fn analyze_texture(texture: &gdk::Texture) -> (Luminance, Option<[u8; 3]>) {
    let mut downloader = gdk::TextureDownloader::new(texture);
    downloader.set_format(gdk::MemoryFormat::R8g8b8a8Premultiplied);
    let (bytes, stride) = downloader.download_bytes();
    let (width, height) = (texture.width() as usize, texture.height() as usize);
    analyze(&sample(&bytes, width, height, stride))
}

/// Nearest-neighbour `SAMPLE` × `SAMPLE` grid of premultiplied RGBA pixels.
fn sample(rgba: &[u8], width: usize, height: usize, stride: usize) -> Vec<[u8; 4]> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(SAMPLE * SAMPLE);
    for sy in 0..SAMPLE {
        let y = sy * height / SAMPLE;
        for sx in 0..SAMPLE {
            let x = sx * width / SAMPLE;
            let i = y * stride + x * 4;
            if let Some(p) = rgba.get(i..i + 4) {
                out.push([p[0], p[1], p[2], p[3]]);
            }
        }
    }
    out
}

/// Luminance class and dominant color of premultiplied RGBA samples.
fn analyze(samples: &[[u8; 4]]) -> (Luminance, Option<[u8; 3]>) {
    let quarter = samples.len() / 4;
    let mut luminance_class = None;
    let mut total_luminance = 0.0;
    let mut visible = 0usize;
    // Color: visible pixels weighted toward saturated ones, so a logo's
    // brand color wins over its white or black ground.
    let (mut r_sum, mut g_sum, mut b_sum, mut weight_sum) = (0.0, 0.0, 0.0, 0.0);

    for &[r, g, b, a] in samples {
        if a == 0 {
            continue;
        }
        let alpha = f64::from(a);
        let (r, g, b) = (
            f64::from(r) * 255.0 / alpha,
            f64::from(g) * 255.0 / alpha,
            f64::from(b) * 255.0 / alpha,
        );
        total_luminance += 0.299 * r + 0.587 * g + 0.114 * b;
        visible += 1;
        if luminance_class.is_none() && visible == quarter {
            let average = total_luminance / visible as f64;
            if average < 30.0 {
                luminance_class = Some(Luminance::Dark);
            } else if average > 190.0 {
                luminance_class = Some(Luminance::Bright);
            }
        }

        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let saturation = if max > 0.0 { (max - min) / max } else { 0.0 };
        let weight = (alpha / 255.0) * (0.1 + saturation * saturation);
        r_sum += r * weight;
        g_sum += g * weight;
        b_sum += b * weight;
        weight_sum += weight;
    }

    if visible == 0 {
        return (Luminance::Regular, None);
    }
    let luminance = luminance_class.unwrap_or_else(|| {
        let average = total_luminance / visible as f64;
        if average < 40.0 {
            Luminance::Dark
        } else if average > 180.0 {
            Luminance::Bright
        } else {
            Luminance::Regular
        }
    });
    let channel = |sum: f64| (sum / weight_sum).round().clamp(0.0, 255.0) as u8;
    let color = [channel(r_sum), channel(g_sum), channel(b_sum)];
    (luminance, Some(color))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(rgba: [u8; 4], n: usize) -> Vec<[u8; 4]> {
        vec![rgba; n]
    }

    #[test]
    fn luminance_classes_follow_rscore_thresholds() {
        assert_eq!(analyze(&solid([0, 0, 0, 255], 400)).0, Luminance::Dark);
        assert_eq!(
            analyze(&solid([255, 255, 255, 255], 400)).0,
            Luminance::Bright
        );
        assert_eq!(
            analyze(&solid([128, 128, 128, 255], 400)).0,
            Luminance::Regular
        );
    }

    #[test]
    fn transparent_pixels_carry_no_color() {
        // A white glyph on a transparent ground is bright, not regular.
        let mut samples = solid([0, 0, 0, 0], 300);
        samples.extend(solid([255, 255, 255, 255], 100));
        assert_eq!(analyze(&samples).0, Luminance::Bright);
        assert_eq!(
            analyze(&solid([0, 0, 0, 0], 400)),
            (Luminance::Regular, None)
        );
    }

    #[test]
    fn premultiplied_channels_are_recovered() {
        // Half-transparent pure red is still red.
        let (_, color) = analyze(&solid([128, 0, 0, 128], 400));
        assert_eq!(color, Some([255, 0, 0]));
    }

    #[test]
    fn dominant_color_favors_the_saturated_mark_over_its_ground() {
        // An orange mark covering a quarter of a white icon.
        let mut samples = solid([255, 255, 255, 255], 300);
        samples.extend(solid([255, 102, 0, 255], 100));
        let [r, g, b] = analyze(&samples).1.unwrap();
        assert!(r > 250 && g < 160 && b < 90, "got {r},{g},{b}");
    }

    #[test]
    fn sample_reads_a_grid_from_strided_rows() {
        // 2 × 2 image, stride padded to 12 bytes.
        let mut rgba = vec![0u8; 24];
        rgba[0..4].copy_from_slice(&[255, 0, 0, 255]);
        rgba[12..16].copy_from_slice(&[0, 0, 255, 255]);
        let grid = sample(&rgba, 2, 2, 12);
        assert_eq!(grid.len(), SAMPLE * SAMPLE);
        assert_eq!(grid[0], [255, 0, 0, 255]);
        assert_eq!(grid[SAMPLE * (SAMPLE - 1)], [0, 0, 255, 255]);
    }
}
