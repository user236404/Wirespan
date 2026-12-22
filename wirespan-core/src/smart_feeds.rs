// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! v2.7.0 — Custom Smart Feeds.
//!
//! User-named, persistent saved searches over the article corpus. A
//! Smart Feed is a name and a list of `Condition`s combined with AND
//! semantics. Built-in pseudo-feeds (Today / All Unread / Starred)
//! continue to live in `accounts.rs` as their own ops; this module
//! only handles user-defined feeds.
//!
//! Persisted as JSON at `$XDG_DATA_HOME/wirespan/smart-feeds.json`.
//! Atomic writes via temp-file + rename, same shape as the OPML
//! writer. Disk I/O happens off the GTK thread; the GTK side talks
//! through `Account::list_smart_feeds` / `add_smart_feed` /
//! `delete_smart_feed`.

use jiff::{SignedDuration, Timestamp};
use rusqlite::types::Value;
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::error::{Result, WirespanError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartFeed {
    pub id: String,
    pub name: String,
    pub rules: SmartFeedRules,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SmartFeedRules {
    pub conditions: Vec<Condition>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Condition {
    /// Article title contains the substring (case-insensitive).
    TitleContains { value: String },
    /// Article body / summary / content_text contains the substring.
    BodyContains { value: String },
    /// Author name (any of the article's authors) contains the substring.
    AuthorContains { value: String },
    /// Feed ID matches exactly. UI populates from the OPML.
    FeedIs { feed_id: String },
    /// Read-state filter. `read=true` keeps read articles, `false` keeps unread.
    Read { read: bool },
    /// Star-state filter.
    Starred { starred: bool },
    /// Article publication-time newer than N days ago.
    NewerThanDays { days: i64 },
    /// Article publication-time older than N days ago.
    OlderThanDays { days: i64 },
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SmartFeedsFile {
    pub version: u32,
    pub feeds: Vec<SmartFeed>,
}

const CURRENT_VERSION: u32 = 1;

impl SmartFeedsFile {
    pub fn new() -> Self {
        Self {
            version: CURRENT_VERSION,
            feeds: Vec::new(),
        }
    }
}

/// Load the on-disk Smart Feeds file. Missing file → empty store; this
/// is an expected first-run state, not an error.
pub fn load(path: &Path) -> Result<SmartFeedsFile> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
            WirespanError::Parse(crate::error::ParseError::Malformed(format!(
                "smart-feeds.json: {e}"
            )))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SmartFeedsFile::new()),
        Err(e) => Err(WirespanError::Parse(crate::error::ParseError::Malformed(
            format!("read smart-feeds.json: {e}"),
        ))),
    }
}

/// Change the stored list as one step: load it, let `edit` change the
/// feeds, and save if it says it did. The lock keeps two edits made at the
/// same time from each writing back a list without the other's change.
/// Returns what `edit` returned.
pub fn update(path: &Path, edit: impl FnOnce(&mut Vec<SmartFeed>) -> bool) -> Result<bool> {
    static EDIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = EDIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut file = load(path)?;
    let changed = edit(&mut file.feeds);
    if changed {
        save(path, &file)?;
    }
    Ok(changed)
}

fn save(path: &Path, file: &SmartFeedsFile) -> Result<()> {
    let json = serde_json::to_vec_pretty(file).map_err(|e| {
        WirespanError::Parse(crate::error::ParseError::Malformed(format!(
            "serialise smart-feeds.json: {e}"
        )))
    })?;
    crate::files::write_atomically(path, &json)?;
    Ok(())
}

/// The `WHERE` filter for `rules` and the values it binds, one per `?`.
/// The query has `articles` as `a` and `statuses` left-joined as `s`, on a
/// connection with `text_contains` (`database::articles`). No rules match
/// every article.
pub(crate) fn build_where(rules: &SmartFeedRules) -> (String, Vec<Value>) {
    let (filters, values): (Vec<&str>, Vec<Option<Value>>) =
        rules.conditions.iter().map(condition_sql).unzip();
    let filter = if filters.is_empty() {
        "1".to_string()
    } else {
        filters.join(" AND ")
    };
    (filter, values.into_iter().flatten().collect())
}

fn condition_sql(condition: &Condition) -> (&'static str, Option<Value>) {
    // A number of days no date can hold means "always".
    let days_ago = |days: i64| {
        days.checked_mul(24)
            .and_then(SignedDuration::try_from_hours)
            .and_then(|age| Timestamp::now().checked_sub(age).ok())
            .map_or(i64::MIN, |date| date.as_second())
            .into()
    };
    match condition {
        Condition::TitleContains { value } => (
            "text_contains(?, a.title)",
            Some(Value::Text(value.clone())),
        ),
        Condition::BodyContains { value } => (
            "text_contains(?, a.content_text, a.summary)",
            Some(Value::Text(value.clone())),
        ),
        Condition::AuthorContains { value } => (
            "EXISTS (SELECT 1 FROM json_each(a.authors)
              WHERE text_contains(?, json_extract(value, '$.name')))",
            Some(Value::Text(value.clone())),
        ),
        Condition::FeedIs { feed_id } => ("a.feed_id = ?", Some(Value::Text(feed_id.clone()))),
        Condition::Read { read: true } => ("COALESCE(s.read, 0) = 1", None),
        Condition::Read { read: false } => ("COALESCE(s.read, 0) = 0", None),
        Condition::Starred { starred: true } => ("COALESCE(s.starred, 0) = 1", None),
        Condition::Starred { starred: false } => ("COALESCE(s.starred, 0) = 0", None),
        Condition::NewerThanDays { days } => (
            "COALESCE(a.date_published, a.date_modified) >= ?",
            Some(days_ago(*days)),
        ),
        Condition::OlderThanDays { days } => (
            "COALESCE(a.date_published, a.date_modified) < ?",
            Some(days_ago(*days)),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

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
                .join(format!("wirespan-smart-feeds-{label}-{pid}-{ts}-{counter}"));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for ScopedDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn round_trip_empty() {
        let dir = ScopedDir::new("empty");
        let path = dir.path().join("smart-feeds.json");
        let file = SmartFeedsFile::new();
        save(&path, &file).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.version, CURRENT_VERSION);
        assert!(loaded.feeds.is_empty());
    }

    #[test]
    fn round_trip_with_feeds() {
        let dir = ScopedDir::new("rt");
        let path = dir.path().join("smart-feeds.json");
        let mut file = SmartFeedsFile::new();
        file.feeds.push(SmartFeed {
            id: "abc".to_string(),
            name: "Linux news".to_string(),
            rules: SmartFeedRules {
                conditions: vec![
                    Condition::TitleContains {
                        value: "linux".to_string(),
                    },
                    Condition::Read { read: false },
                ],
            },
            created_at: Timestamp::now(),
        });
        save(&path, &file).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.feeds.len(), 1);
        assert_eq!(loaded.feeds[0].name, "Linux news");
        assert_eq!(loaded.feeds[0].rules.conditions.len(), 2);
    }

    /// Saved while dates were chrono's.
    #[test]
    fn a_file_from_an_earlier_version_loads() {
        let dir = ScopedDir::new("earlier");
        let path = dir.path().join("smart-feeds.json");
        std::fs::write(
            &path,
            r#"{"version":1,"feeds":[{"id":"a","name":"A","rules":{"conditions":[]},"created_at":"2026-12-01T08:09:10.123456789Z"}]}"#,
        )
        .unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.feeds[0].created_at.as_second(), 1_796_112_550);
    }

    #[test]
    fn missing_file_loads_empty() {
        let dir = ScopedDir::new("missing");
        let path = dir.path().join("does-not-exist.json");
        let loaded = load(&path).unwrap();
        assert!(loaded.feeds.is_empty());
    }

    #[test]
    fn every_placeholder_has_a_value() {
        let text = || "a".to_string();
        let rules = SmartFeedRules {
            conditions: vec![
                Condition::TitleContains { value: text() },
                Condition::BodyContains { value: text() },
                Condition::AuthorContains { value: text() },
                Condition::FeedIs { feed_id: text() },
                Condition::Read { read: false },
                Condition::Starred { starred: true },
                Condition::NewerThanDays { days: 7 },
                Condition::OlderThanDays { days: i64::MAX },
            ],
        };
        let (filter, values) = build_where(&rules);
        assert_eq!(filter.matches('?').count(), values.len());
        assert_eq!(values.last(), Some(&Value::Integer(i64::MIN)));
        assert_eq!(
            build_where(&SmartFeedRules::default()),
            ("1".into(), vec![])
        );
    }
}
