// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Async favicon + image cache.
//!
//! Two storage layers:
//!   * **Disk**: `$XDG_CACHE_HOME/wirespan/{favicons,images}/<md5>`. Survives restarts.
//!   * **Memory**: one LRU per kind keyed by URL, holds the encoded bytes.
//!
//! Linux has no reliable low-memory broadcast (NNW relies on iOS / macOS pressure
//! signals), so each LRU is bounded by **bytes** (`ByteLru`), and a cap on each
//! download stops any single body from blowing the 600 MB peak-RSS envelope.
//! Decode-to-`gdk::Texture` happens at the call site; the bytes are shared
//! (`Arc<[u8]>`), so a memory hit copies nothing.
//!
//! A URL is loaded by one task at a time, whoever else asks waits for it, and a
//! URL that failed isn't asked for again for a while.

use lru::LruCache;
use md5::{Digest, Md5};
use reqwest::Client;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::OnceCell;
use tracing::{debug, warn};

/// v2.8.0: per-download response-size caps. A single body can't exceed
/// these no matter what a server streams. Article `<img>` loads route
/// through here via the `wirespan-img://` scheme handler, so without a cap a
/// pathological image could blow the "supreme" 600 MB peak envelope on its
/// own. Generous enough that no real favicon / inline image hits them.
const FAVICON_MAX_BYTES: usize = 1024 * 1024; // 1 MB
const IMAGE_MAX_BYTES: usize = 20 * 1024 * 1024; // 20 MB

/// v2.8.0: ceilings on the *total* bytes each LRU holds, together a small
/// slice of the 400–500 MB idle band (spec §10).
const FAVICON_CACHE_BYTES: usize = 16 * 1024 * 1024; // 16 MB
const IMAGE_CACHE_BYTES: usize = 64 * 1024 * 1024; // 64 MB

/// How long a URL the server refused (or that isn't an image) is left
/// alone. Without it every timeline scroll asked for a missing favicon again.
const RETRY_REFUSED_AFTER: Duration = Duration::from_secs(30 * 60);

/// The same for a server that couldn't be reached: short, since the usual
/// reason is that this computer is offline.
const RETRY_UNREACHABLE_AFTER: Duration = Duration::from_secs(30);

/// Failed URLs remembered at most; expired ones are dropped when it is full.
const MAX_FAILURES: usize = 2000;

/// The clean-up at start-up deletes images nobody used for some weeks and
/// goes by the file's modification time. Using one renews that time, at
/// most once in this long.
const TOUCH_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// An encoded image, shared by everyone who shows it.
pub type ImageBytes = Arc<[u8]>;

/// Byte-bounded LRU. The stock `lru::LruCache` caps entry *count*; we cap
/// *total bytes* instead so the in-memory image cache has a hard
/// resident-size ceiling regardless of entry-size mix. Backed by an
/// unbounded `LruCache` (count never binds) with manual byte-accounted
/// eviction so the running total stays exact.
struct ByteLru {
    inner: LruCache<String, ImageBytes>,
    bytes: usize,
    max_bytes: usize,
}

impl ByteLru {
    fn new(max_bytes: usize) -> Self {
        Self {
            inner: LruCache::unbounded(),
            bytes: 0,
            max_bytes,
        }
    }

    fn get(&mut self, key: &str) -> Option<&ImageBytes> {
        self.inner.get(key)
    }

    fn put(&mut self, key: String, value: ImageBytes) {
        let added = value.len();
        if let Some(old) = self.inner.put(key, value) {
            self.bytes = self.bytes.saturating_sub(old.len());
        }
        self.bytes += added;
        // Evict LRU until back under the ceiling. Keep at least the entry we
        // just inserted, so a single item larger than the ceiling is still
        // served once rather than evicting into emptiness.
        while self.bytes > self.max_bytes && self.inner.len() > 1 {
            match self.inner.pop_lru() {
                Some((_, evicted)) => self.bytes = self.bytes.saturating_sub(evicted.len()),
                None => break,
            }
        }
    }

    fn clear(&mut self) {
        self.inner.clear();
        self.bytes = 0;
    }
}

/// Cheap to clone; clones share everything.
#[derive(Clone)]
pub struct ImageCache {
    client: Client,
    favicons: Arc<Store>,
    images: Arc<Store>,
}

/// One kind of image: its directory on disk, its size limits, and what is
/// known about it in memory.
struct Store {
    dir: PathBuf,
    max_download: usize,
    state: Mutex<State>,
}

struct State {
    memory: ByteLru,
    /// The loads that are running, by URL.
    loading: HashMap<String, Arc<OnceCell<Option<ImageBytes>>>>,
    /// URLs that failed, and when to try them again.
    failed: HashMap<String, Instant>,
}

impl ImageCache {
    pub fn new(favicon_dir: PathBuf, image_dir: PathBuf) -> Self {
        let client = crate::network::http::build_default_client()
            .expect("Failed to build reqwest client for ImageCache");
        Self {
            client,
            favicons: Arc::new(Store::new(
                favicon_dir,
                FAVICON_MAX_BYTES,
                FAVICON_CACHE_BYTES,
            )),
            images: Arc::new(Store::new(image_dir, IMAGE_MAX_BYTES, IMAGE_CACHE_BYTES)),
        }
    }

    /// The underlying reqwest `Client`, for callers that want the same
    /// connection pool (feed discovery in the Add Feed dialog).
    pub fn client(&self) -> Client {
        self.client.clone()
    }

    /// Drop the images held in memory and forget past failures. The disk
    /// cache is untouched, so this costs no downloads. Used when the window
    /// hides to run in the background (Phase 17).
    pub fn clear_memory(&self) {
        for store in [&self.favicons, &self.images] {
            let mut state = store.state();
            state.memory.clear();
            state.failed.clear();
        }
    }

    /// Fetch a favicon by URL. Memory hit → disk hit → network fetch → cache.
    /// Returns `None` on any failure; callers show their own fallback.
    pub async fn favicon(&self, url: &str) -> Option<ImageBytes> {
        self.fetch(&self.favicons, url).await
    }

    /// Fetch an inline article image by URL.
    pub async fn image(&self, url: &str) -> Option<ImageBytes> {
        self.fetch(&self.images, url).await
    }

    /// The load runs on the library's runtime, so this can be awaited from
    /// the GTK main loop, and it finishes (and is kept) even if the caller
    /// goes away.
    async fn fetch(&self, store: &Arc<Store>, url: &str) -> Option<ImageBytes> {
        if let Some(bytes) = store.state().memory.get(url) {
            return Some(bytes.clone());
        }
        let (store, client, url) = (store.clone(), self.client.clone(), url.to_string());
        crate::spawn_on_runtime(async move { store.load_once(&client, &url).await })
            .await
            .unwrap_or(None)
    }
}

impl Store {
    fn new(dir: PathBuf, max_download: usize, max_memory: usize) -> Self {
        Self {
            dir,
            max_download,
            state: Mutex::new(State {
                memory: ByteLru::new(max_memory),
                loading: HashMap::new(),
                failed: HashMap::new(),
            }),
        }
    }

    /// Never held across an await.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Load `url`, or wait for the load of it that is already running.
    async fn load_once(&self, client: &Client, url: &str) -> Option<ImageBytes> {
        let load = {
            let mut state = self.state();
            if let Some(bytes) = state.memory.get(url) {
                return Some(bytes.clone());
            }
            state.loading.entry(url.to_string()).or_default().clone()
        };
        let bytes = load
            .get_or_init(|| async {
                let bytes = self.load(client, url).await;
                let mut state = self.state();
                if let Some(bytes) = &bytes {
                    state.memory.put(url.to_string(), bytes.clone());
                }
                state.loading.remove(url);
                bytes
            })
            .await;
        bytes.clone()
    }

    async fn load(&self, client: &Client, url: &str) -> Option<ImageBytes> {
        let path = self.dir.join(cache_filename(url));
        if let Some(bytes) = read_cached(path.clone()).await {
            debug!(%url, bytes = bytes.len(), "image cache: disk hit");
            return Some(bytes);
        }
        if self
            .state()
            .failed
            .get(url)
            .is_some_and(|retry_at| Instant::now() < *retry_at)
        {
            return None;
        }

        debug!(%url, "image cache: miss → network");
        match download(client, url, self.max_download).await {
            Ok(bytes) => {
                self.state().failed.remove(url);
                let bytes: ImageBytes = bytes.into();
                store_cached(path, bytes.clone()).await;
                Some(bytes)
            }
            Err(retry_after) => {
                let now = Instant::now();
                let failed = &mut self.state().failed;
                if failed.len() >= MAX_FAILURES {
                    failed.retain(|_, retry_at| now < *retry_at);
                }
                if failed.len() < MAX_FAILURES {
                    failed.insert(url.to_string(), now + retry_after);
                }
                None
            }
        }
    }
}

/// The image cached at `path`. An empty file is what a power cut can leave
/// of one, so it counts as missing.
async fn read_cached(path: PathBuf) -> Option<ImageBytes> {
    crate::spawn_blocking(move || {
        let bytes = std::fs::read(&path).ok().filter(|b| !b.is_empty())?;
        renew(&path);
        Some(bytes.into())
    })
    .await
    .ok()
    .flatten()
}

/// See `TOUCH_AFTER`.
fn renew(path: &Path) {
    let now = SystemTime::now();
    let Ok(file) = std::fs::File::options().write(true).open(path) else {
        return;
    };
    let old = file
        .metadata()
        .and_then(|m| m.modified())
        .is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age > TOUCH_AFTER));
    if old && let Err(e) = file.set_modified(now) {
        debug!(?path, ?e, "image cache: couldn't renew the file's time");
    }
}

async fn store_cached(path: PathBuf, bytes: ImageBytes) {
    let written = crate::spawn_blocking(move || {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        crate::files::write_cache_file(&path, &bytes)
    })
    .await;
    if let Ok(Err(e)) = written {
        warn!(?e, "failed to persist cache file");
    }
}

/// Download an image. The error is how long to leave the URL alone.
async fn download(client: &Client, url: &str, max_bytes: usize) -> Result<Vec<u8>, Duration> {
    use reqwest::header;
    let resp = client
        .get(url)
        .header(header::ACCEPT, crate::network::http::ACCEPT_IMAGE)
        .header(
            header::USER_AGENT,
            crate::network::http::effective_media_user_agent(),
        )
        .send()
        .await
        .map_err(|e| {
            warn!(%url, ?e, "image fetch failed");
            RETRY_UNREACHABLE_AFTER
        })?;
    if !resp.status().is_success() {
        debug!(%url, status = %resp.status(), "image HTTP non-success");
        return Err(if resp.status().is_server_error() {
            RETRY_UNREACHABLE_AFTER
        } else {
            RETRY_REFUSED_AFTER
        });
    }

    match crate::network::http::read_body_capped(resp, max_bytes).await {
        Ok((bytes, false)) if bytes.is_empty() || is_web_page(&bytes) => {
            debug!(%url, "the server sent a web page instead of an image; skipping");
            Err(RETRY_REFUSED_AFTER)
        }
        Ok((bytes, false)) => Ok(bytes),
        Ok((_partial, true)) => {
            debug!(%url, max_bytes, "image over size cap (streamed); skipping");
            Err(RETRY_REFUSED_AFTER)
        }
        Err(e) => {
            warn!(%url, ?e, "image body read failed");
            Err(RETRY_UNREACHABLE_AFTER)
        }
    }
}

/// Many sites answer a missing image with a "not found" page and status
/// 200. Cached as the image, it would stand in for it for weeks.
fn is_web_page(bytes: &[u8]) -> bool {
    let start = bytes.trim_ascii_start();
    [&b"<!doctype html"[..], b"<html"]
        .iter()
        .any(|tag| start.len() >= tag.len() && start[..tag.len()].eq_ignore_ascii_case(tag))
}

/// The file name an image is cached under on disk (in its kind's
/// directory, e.g. `paths::image_cache_dir()`).
pub fn cache_filename(url: &str) -> String {
    let mut h = Md5::new();
    h.update(url.as_bytes());
    format!("{:x}", h.finalize())
}

/// Deterministic accent color derived from a feed name or URL — port of NNW's
/// `ColorHash`. Returns a `#rrggbb` hex string suitable for CSS or AdwAvatar
/// custom colors. The mapping is stable across runs.
pub fn color_for(s: &str) -> String {
    let mut h = Md5::new();
    h.update(s.as_bytes());
    let d = h.finalize();
    format!("#{:02x}{:02x}{:02x}", d[0], d[1], d[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_filename_is_md5_hex() {
        let n = cache_filename("https://example.com/favicon.ico");
        assert_eq!(n.len(), 32);
        // Stable across runs.
        assert_eq!(n, cache_filename("https://example.com/favicon.ico"));
    }

    #[test]
    fn color_for_is_deterministic() {
        let a = color_for("Daring Fireball");
        let b = color_for("Daring Fireball");
        assert_eq!(a, b);
        assert!(a.starts_with('#'));
        assert_eq!(a.len(), 7);
    }

    #[test]
    fn byte_lru_evicts_until_under_ceiling() {
        // Ceiling of 250 bytes; insert five 100-byte entries. After each
        // put the total must stay <= ceiling, and the oldest entries get
        // evicted (LRU order).
        let mut lru = ByteLru::new(250);
        for i in 0..5 {
            lru.put(format!("k{i}"), vec![0u8; 100].into());
            assert!(
                lru.bytes <= 250,
                "bytes {} over ceiling after {i}",
                lru.bytes
            );
        }
        // 250-byte ceiling holds at most two 100-byte entries.
        assert_eq!(lru.inner.len(), 2);
        // The two most recent survive; the oldest were evicted.
        assert!(lru.get("k4").is_some());
        assert!(lru.get("k3").is_some());
        assert!(lru.get("k0").is_none());
    }

    #[test]
    fn byte_lru_replacing_a_key_accounts_for_old_bytes() {
        let mut lru = ByteLru::new(10_000);
        lru.put("k".into(), vec![0u8; 100].into());
        lru.put("k".into(), vec![0u8; 40].into());
        // Replacing the key must subtract the old 100 and add the new 40,
        // not double-count to 140.
        assert_eq!(lru.bytes, 40);
        assert_eq!(lru.inner.len(), 1);
    }

    #[test]
    fn byte_lru_keeps_single_oversized_entry() {
        // An item larger than the whole ceiling is still served once rather
        // than evicting itself into emptiness.
        let mut lru = ByteLru::new(100);
        lru.put("big".into(), vec![0u8; 500].into());
        assert_eq!(lru.inner.len(), 1);
        assert!(lru.get("big").is_some());
    }

    #[test]
    fn byte_lru_clear_resets_byte_count() {
        let mut lru = ByteLru::new(10_000);
        lru.put("a".into(), vec![0u8; 100].into());
        lru.put("b".into(), vec![0u8; 100].into());
        lru.clear();
        assert_eq!(lru.bytes, 0);
        assert_eq!(lru.inner.len(), 0);
    }

    #[test]
    fn web_pages_are_not_images() {
        assert!(is_web_page(b"\n<!DOCTYPE HTML><html><body>Not found"));
        assert!(is_web_page(b"<html lang=en>"));
        assert!(!is_web_page(b"<svg xmlns='http://www.w3.org/2000/svg'/>"));
        assert!(!is_web_page(b"<?xml version='1.0'?><svg/>"));
        assert!(!is_web_page(b"\x89PNG\r\n"));
    }
}
