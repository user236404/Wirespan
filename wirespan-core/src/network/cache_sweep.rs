// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Cleans up the disk cache (v2.6.5), which `ImageCache` only adds to.
//!
//! * **Favicons** (`sweep_targeted`): the caller passes the file names of the
//!   icons its feeds use; the others go.
//! * **Images** (`sweep_by_age`): knowing which ones articles still show would
//!   mean parsing every article, so the ones not used for some weeks go
//!   (`ImageCache` renews a file's modification time when it is used; access
//!   times are unreliable under `noatime` / `relatime`).
//!
//! Best effort: a file that can't be deleted is logged and skipped. All of
//! these return the number of files deleted, and block on the disk.

use std::collections::HashSet;
use std::fs::DirEntry;
use std::path::Path;
use std::time::{Duration, SystemTime};
use tracing::warn;

/// Delete the files in `dir` whose name isn't in `live_filenames`.
pub fn sweep_targeted(dir: &Path, live_filenames: &HashSet<String>) -> usize {
    remove_files(dir, |file| {
        file.file_name()
            .to_str()
            .is_some_and(|name| !live_filenames.contains(name))
    })
}

/// Delete the files in `dir` last modified more than `max_age_days` ago.
pub fn sweep_by_age(dir: &Path, max_age_days: u64) -> usize {
    let max_age = Duration::from_secs(max_age_days.saturating_mul(86400));
    let Some(cutoff) = SystemTime::now().checked_sub(max_age) else {
        return 0;
    };
    remove_files(dir, |file| {
        file.metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|modified| modified <= cutoff)
    })
}

/// Delete every file in `dir`.
pub fn wipe_dir(dir: &Path) -> usize {
    remove_files(dir, |_| true)
}

/// The names of the files `ImageCache` keeps `urls` in.
pub fn live_filenames_for(urls: &[String]) -> HashSet<String> {
    urls.iter()
        .filter(|u| !u.trim().is_empty())
        .map(|u| crate::network::cache::cache_filename(u))
        .collect()
}

/// Subdirectories are left alone: the cache has none of its own.
fn remove_files(dir: &Path, unwanted: impl Fn(&DirEntry) -> bool) -> usize {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return 0,
        Err(e) => {
            warn!(?dir, ?e, "cache sweep: read_dir failed");
            return 0;
        }
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_file()) || !unwanted(&entry) {
            continue;
        }
        match std::fs::remove_file(entry.path()) {
            Ok(()) => removed += 1,
            Err(e) => warn!(path = ?entry.path(), ?e, "cache sweep: remove_file failed"),
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Roll a unique temp dir without pulling the `tempfile` crate
    /// into core's dep tree (matches the pattern in `bin/mem_check.rs`).
    /// Cleanup happens via `std::fs::remove_dir_all` in a `Drop`.
    struct ScopedDir(PathBuf);
    impl ScopedDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let counter = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir()
                .join(format!("wirespan-cache-sweep-{label}-{pid}-{ts}-{counter}"));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for ScopedDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn touch(path: &Path, contents: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn live_filenames_round_trips_through_cache_filename() {
        let urls = vec![
            "https://example.com/favicon.ico".to_string(),
            "https://other.example/icon.png".to_string(),
        ];
        let set = live_filenames_for(&urls);
        assert_eq!(set.len(), 2);
        for url in &urls {
            assert!(set.contains(&crate::network::cache::cache_filename(url)));
        }
    }

    #[test]
    fn live_filenames_skips_blank() {
        let urls = vec!["".to_string(), "   ".to_string(), "https://x".to_string()];
        let set = live_filenames_for(&urls);
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn sweep_targeted_keeps_live_drops_orphans() {
        let dir = ScopedDir::new("targeted");
        let live_url = "https://example.com/favicon.ico";
        let orphan_url = "https://orphan.test/icon.ico";
        let live_name = crate::network::cache::cache_filename(live_url);
        let orphan_name = crate::network::cache::cache_filename(orphan_url);
        touch(&dir.path().join(&live_name), b"icon");
        touch(&dir.path().join(&orphan_name), b"icon");

        let live: HashSet<String> = std::iter::once(live_name.clone()).collect();
        let removed = sweep_targeted(dir.path(), &live);
        assert_eq!(removed, 1);
        assert!(dir.path().join(&live_name).exists());
        assert!(!dir.path().join(&orphan_name).exists());
    }

    #[test]
    fn sweep_targeted_handles_missing_dir() {
        let missing = std::path::PathBuf::from("/tmp/wirespan-test-no-such-dir-2026-04-29");
        let removed = sweep_targeted(&missing, &HashSet::new());
        assert_eq!(removed, 0);
    }

    #[test]
    fn sweep_by_age_drops_old_keeps_fresh() {
        let dir = ScopedDir::new("age");
        let old = dir.path().join("aaa");
        let fresh = dir.path().join("bbb");
        touch(&old, b"old");
        touch(&fresh, b"fresh");

        // Backdate the old file 90 days. Fresh keeps current mtime.
        let ninety_days_ago = SystemTime::now() - Duration::from_secs(90 * 86400);
        let f = fs::File::options().write(true).open(&old).unwrap();
        let times = fs::FileTimes::new()
            .set_modified(ninety_days_ago)
            .set_accessed(ninety_days_ago);
        f.set_times(times).unwrap();

        let removed = sweep_by_age(dir.path(), 60);
        assert_eq!(removed, 1);
        assert!(!old.exists());
        assert!(fresh.exists());
    }

    #[test]
    fn sweep_by_age_handles_missing_dir() {
        let missing = std::path::PathBuf::from("/tmp/wirespan-test-no-such-dir-2026-04-29-b");
        let removed = sweep_by_age(&missing, 30);
        assert_eq!(removed, 0);
    }

    #[test]
    fn wipe_dir_removes_every_file() {
        let dir = ScopedDir::new("wipe");
        touch(&dir.path().join("a"), b"x");
        touch(&dir.path().join("b"), b"y");
        touch(&dir.path().join("c"), b"z");

        let removed = wipe_dir(dir.path());
        assert_eq!(removed, 3);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn wipe_dir_handles_missing_dir() {
        let missing = std::path::PathBuf::from("/tmp/wirespan-test-no-such-dir-2026-04-29-c");
        let removed = wipe_dir(&missing);
        assert_eq!(removed, 0);
    }
}
