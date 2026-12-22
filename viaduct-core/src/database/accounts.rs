// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use tokio::sync::{mpsc, oneshot};

use crate::database::articles::{ArticlesDbOp, DEFAULT_RETENTION_DAYS, SmartFeedCounts};
use crate::database::opml::{
    OpmlFile, merge_opml, normalize_opml, parse_opml, serialize_account_opml, serialize_opml,
};
use crate::database::settings::SettingsDbOp;
use crate::database::worker::{
    DbOp, read_channel, spawn_db_worker, spawn_read_workers, spawn_sync_worker,
};
use crate::error::{DatabaseError, Result, ViaductError};
use crate::models::{
    Article, ArticleChanges, ArticleStatus, Feed, FeedFlags, FeedSettings, Folder, ParsedItem,
};
use crate::paths::{AccountKind, account_opml_path};

use crate::database::delegate::{AccountDelegate, LocalAccountDelegate};
use crate::database::sync::SyncDbOp;
use chrono::Utc;
use crossbeam_channel as cbc;
use std::sync::Arc;

/// Minimum days between full `VACUUM`s. Port of NNW `4c85c907f`'s
/// `vacuumIfNeeded(daysBetweenVacuums:)`. We keep our v2.8.0 prune gate too,
/// so a VACUUM runs only when rows were actually removed AND this many days
/// have passed since the last one — strictly less often than either rule
/// alone, never more.
const VACUUM_INTERVAL_DAYS: i64 = 13;

/// The reply channel an op carries to its worker.
type Reply<T> = oneshot::Sender<Result<T>>;

pub struct Account {
    db_tx: mpsc::Sender<DbOp>,
    /// Read-only connection pool: article reads go here, so they run
    /// alongside the writer instead of queuing behind it.
    read_tx: cbc::Sender<ArticlesDbOp>,
    sync_tx: mpsc::Sender<SyncDbOp>,
    /// In-memory copy of the subscription list, and the lock every edit
    /// holds from reading the list until its save is on disk. Edits used
    /// to read `local.opml` while the previous edit's save was still
    /// pending, so of two quick changes only the later one reached the
    /// file (both reported success).
    opml: tokio::sync::Mutex<Option<OpmlFile>>,
    /// This account's subscription file (see `paths::account_opml_path`).
    opml_path: std::path::PathBuf,
    /// Per-feed counts of articles a sync stored for the first time,
    /// collected by `upsert_synced_articles` until the refresh cycle takes
    /// them for its new-article notifications.
    synced_new_counts: std::sync::Mutex<HashMap<String, usize>>,
    /// Held by `set_status_flag` from reading the stored statuses to
    /// writing the new ones, so a read change and a star change made at
    /// the same time can't each write back the other's old flag.
    status_flag_lock: tokio::sync::Mutex<()>,
    /// Rows `prune_databases` removed when the account opened;
    /// `maintain_storage` compacts the files only when there were some.
    pruned_rows: std::sync::atomic::AtomicUsize,
    delegate: Arc<dyn AccountDelegate>,
}

/// A remote account's login found in the keyring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteLogin {
    /// A Reader API service; `endpoint` is FreshRSS's server address.
    ReaderAPI {
        variant: crate::network::inoreader::ReaderAPIVariant,
        endpoint: Option<String>,
    },
    Miniflux,
}

/// The remote login [`Account::open_signed_in`] activates: Viaduct shows one account
/// at a time, and the active backend is whichever login is stored, in
/// this order (each was added after the one before it): Inoreader,
/// Miniflux (an API token under "miniflux" or a username/password pair
/// under "miniflux-basic"), FreshRSS (only with its server address),
/// BazQux, The Old Reader. `None` means the local account.
///
/// A Secret Service that cannot be reached at all is not a fatal
/// condition, it just means there are no stored logins to find.
/// Propagating the error here made opening the account fail on any system
/// without a running keyring daemon (a bare Wayland session, a
/// container, CI), which took the whole app down at startup rather than
/// degrading to the local account it would have used anyway.
pub async fn stored_remote_login() -> Option<RemoteLogin> {
    use crate::network::credentials::{fetch_endpoint, stored_account_ids};

    // One keyring search for every login, rather than a Secret Service
    // session per possible login.
    let stored = match stored_account_ids().await {
        Ok(ids) => ids,
        Err(e) => {
            tracing::warn!(?e, "Secret Service unavailable; using a local account");
            return None;
        }
    };
    for candidate in remote_login_candidates(&stored) {
        let RemoteLogin::ReaderAPI { variant, .. } = candidate else {
            return Some(candidate);
        };
        let endpoint = if variant.needs_endpoint() {
            match fetch_endpoint(variant.keyring_id()).await {
                Ok(Some(url)) => Some(url),
                _ => {
                    tracing::warn!(
                        id = variant.keyring_id(),
                        "login stored without a server address; skipping"
                    );
                    continue;
                }
            }
        } else {
            None
        };
        return Some(RemoteLogin::ReaderAPI { variant, endpoint });
    }
    None
}

/// The remote logins `stored` holds, in the order `stored_remote_login`
/// prefers them (FreshRSS's server address is looked up afterwards).
fn remote_login_candidates(stored: &std::collections::HashSet<String>) -> Vec<RemoteLogin> {
    use crate::network::inoreader::ReaderAPIVariant;
    let has = |id: &str| stored.contains(id);
    let mut out = Vec::new();
    if has(ReaderAPIVariant::Inoreader.keyring_id()) {
        out.push(RemoteLogin::ReaderAPI {
            variant: ReaderAPIVariant::Inoreader,
            endpoint: None,
        });
    }
    if has("miniflux") || has("miniflux-basic") {
        out.push(RemoteLogin::Miniflux);
    }
    for variant in ReaderAPIVariant::ALL {
        if variant != ReaderAPIVariant::Inoreader && has(variant.keyring_id()) {
            out.push(RemoteLogin::ReaderAPI {
                variant,
                endpoint: None,
            });
        }
    }
    out
}

impl Account {
    /// Open the account whose login is stored in the keyring, or the
    /// local account when there is none.
    pub async fn open_signed_in() -> Result<Self> {
        let delegate: Arc<dyn AccountDelegate> = match stored_remote_login().await {
            Some(RemoteLogin::ReaderAPI { variant, endpoint }) => Arc::new(
                crate::database::delegate::ReaderAPIAccountDelegate::for_variant(
                    variant,
                    endpoint.as_deref(),
                ),
            ),
            Some(RemoteLogin::Miniflux) => {
                Arc::new(crate::database::delegate::MinifluxAccountDelegate::new())
            }
            None => Arc::new(LocalAccountDelegate),
        };
        Self::open(delegate).await
    }

    /// Open the account behind `delegate`: start the workers on its own
    /// databases and drop what belongs to feeds it no longer subscribes
    /// to. Tests pass the delegate themselves, so that a login stored on
    /// the machine they run on can't switch them to a real service.
    pub async fn open(delegate: Arc<dyn AccountDelegate>) -> Result<Self> {
        let kind = delegate.kind();
        blocking(move || crate::database::storage::prepare_account_dir(kind)).await?;

        let (db_tx, db_rx) = mpsc::channel(256);
        spawn_db_worker(kind, db_rx)?;
        let (sync_tx, sync_rx) = mpsc::channel(256);
        spawn_sync_worker(kind, sync_rx)?;
        let (read_tx, read_rx) = read_channel();

        let account = Self {
            db_tx,
            read_tx,
            sync_tx,
            opml: tokio::sync::Mutex::new(None),
            opml_path: account_opml_path(kind)?,
            synced_new_counts: std::sync::Mutex::new(HashMap::new()),
            status_flag_lock: tokio::sync::Mutex::new(()),
            pruned_rows: std::sync::atomic::AtomicUsize::new(0),
            delegate,
        };
        // Best effort: an unreadable subscription list or a failed delete
        // is no reason not to open.
        match account.prune_databases(DEFAULT_RETENTION_DAYS).await {
            Ok(removed) => account
                .pruned_rows
                .store(removed, std::sync::atomic::Ordering::Relaxed),
            Err(e) => tracing::warn!(?e, "startup clean-up failed"),
        }
        // The writer has answered, so the database exists and is in WAL
        // mode: read-only connections can open it now.
        spawn_read_workers(kind, read_rx)?;
        Ok(account)
    }

    // --- Sending ops to the workers and waiting for their answers ---

    /// Run an articles op on the writer.
    async fn write<T>(&self, op: impl FnOnce(Reply<T>) -> ArticlesDbOp) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        self.db_tx
            .send(DbOp::Articles(op(tx)))
            .await
            .map_err(|_| worker_gone())?;
        answer(rx).await
    }

    /// Run a read-only articles op on the read pool.
    async fn read<T>(&self, op: impl FnOnce(Reply<T>) -> ArticlesDbOp) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        self.read_tx.send(op(tx)).map_err(|_| worker_gone())?;
        answer(rx).await
    }

    /// Run a feed-settings op on the writer.
    async fn settings<T>(&self, op: impl FnOnce(Reply<T>) -> SettingsDbOp) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        self.db_tx
            .send(DbOp::Settings(Box::new(op(tx))))
            .await
            .map_err(|_| worker_gone())?;
        answer(rx).await
    }

    /// Run an op on the queue of status changes.
    async fn sync<T>(&self, op: impl FnOnce(Reply<T>) -> SyncDbOp) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        self.sync_tx.send(op(tx)).await.map_err(|_| worker_gone())?;
        answer(rx).await
    }

    // --- Subscription list ---

    /// The current subscription list: the latest edit, even while its save
    /// is still pending.
    pub async fn load_opml(&self) -> Result<OpmlFile> {
        let mut cached = self.opml.lock().await;
        Ok(Self::cached_opml(&mut cached, &self.opml_path)
            .await?
            .clone())
    }

    /// Read-modify-write the subscription list as one step: `edit` runs on
    /// a copy of the latest list under the edit lock, which is held until
    /// the save is on disk, so concurrent edits apply one after the other.
    /// `edit` returns whether it changed anything (plus
    /// any value for the caller); nothing is saved when it didn't.
    pub async fn update_opml<R>(&self, edit: impl FnOnce(&mut OpmlFile) -> (bool, R)) -> Result<R> {
        let mut cached = self.opml.lock().await;
        let mut draft = Self::cached_opml(&mut cached, &self.opml_path)
            .await?
            .clone();
        let (changed, value) = edit(&mut draft);
        if !changed {
            return Ok(value);
        }
        // The edit reaches the cache only once it is on disk. A failed save
        // used to leave it in memory, and the next successful save wrote it
        // out after all, though the caller had been told it failed.
        let xml = serialize_opml(&draft)?;
        let path = self.opml_path.clone();
        blocking(move || Ok(crate::files::write_atomically(&path, xml.as_bytes())?)).await?;
        *cached = Some(draft);
        Ok(value)
    }

    async fn cached_opml<'a>(
        cached: &'a mut Option<OpmlFile>,
        path: &Path,
    ) -> Result<&'a mut OpmlFile> {
        if cached.is_none() {
            let file = if path.exists() {
                let xml = tokio::fs::read_to_string(&path).await?;
                crate::database::opml::parse_opml(&xml)?
            } else {
                OpmlFile {
                    folders: Vec::new(),
                    standalone_feeds: Vec::new(),
                }
            };
            *cached = Some(file);
        }
        Ok(cached.as_mut().expect("filled above"))
    }

    // --- ArticlesDatabase API ---

    /// The one funnel for user-initiated status writes (timeline
    /// toggles, auto-mark-read, mark-feed/folder-read). Applies the
    /// rows, then — on a remote account — queues every *changed* field
    /// as a `syncStatus` intent row so the next sync sends it to the
    /// server. Without the queue the sync's remote→local reconcile
    /// reads a locally-read article as a remote delta and flips it
    /// right back to unread (the v3.9.0 write-half bug). The
    /// delegate's own remote→local apply path does NOT go through
    /// here (it uses `update_statuses_read` / `_starred`), so applied
    /// server deltas can't loop back as fake intent.
    pub async fn upsert_statuses(&self, statuses: Vec<ArticleStatus>) -> Result<()> {
        // Snapshot the pre-write state so the intent rows reflect what
        // this upsert actually changed (a missing row reads as
        // `(false, false)` — never touched).
        let local = self.is_local_account();
        let previous = if local {
            std::collections::HashMap::new()
        } else {
            let ids: Vec<String> = statuses.iter().map(|s| s.article_id.clone()).collect();
            self.fetch_statuses_by_ids(ids).await.unwrap_or_default()
        };
        let intent = if local {
            Vec::new()
        } else {
            sync_intent_rows(statuses.clone(), &previous)
        };

        // Queue the intent before applying the status. The two live in
        // different databases behind different workers, so a crash can land
        // between them. Applied-but-not-queued let the next sync's reconcile
        // revert the change; queued-but-not-applied sends it to the server,
        // and the reconcile then brings it back locally.
        if !intent.is_empty() {
            tracing::debug!(count = intent.len(), "queueing status changes for sync");
            self.insert_sync_statuses(intent).await?;
        }

        self.write(|reply| ArticlesDbOp::UpsertStatuses(statuses, reply))
            .await
    }

    /// Set the read flag on `ids` without touching their stars, and return
    /// the ids whose status actually changed.
    ///
    /// The star comes from the stored status, never from a timeline row:
    /// a row's flags are placeholders until its status fetch lands, and
    /// writing a placeholder `starred: false` back through
    /// `upsert_statuses` (which overwrites both columns) unstarred the
    /// article, making it eligible for pruning.
    pub async fn set_articles_read(&self, ids: Vec<String>, read: bool) -> Result<Vec<String>> {
        self.set_status_flag(ids, StatusFlag::Read, read).await
    }

    /// Star twin of [`Account::set_articles_read`]: changes only the star.
    pub async fn set_articles_starred(
        &self,
        ids: Vec<String>,
        starred: bool,
    ) -> Result<Vec<String>> {
        self.set_status_flag(ids, StatusFlag::Starred, starred)
            .await
    }

    async fn set_status_flag(
        &self,
        ids: Vec<String>,
        flag: StatusFlag,
        value: bool,
    ) -> Result<Vec<String>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let _guard = self.status_flag_lock.lock().await;
        let current = self.fetch_statuses_by_ids(ids.clone()).await?;
        let statuses = status_flag_rows(ids, &current, flag, value);
        let changed: Vec<String> = statuses.iter().map(|s| s.article_id.clone()).collect();
        if !statuses.is_empty() {
            self.upsert_statuses(statuses).await?;
        }
        Ok(changed)
    }

    /// `limit` caps the result rows (see `TIMELINE_FETCH_LIMIT`);
    /// `0` fetches everything (the mark-read callers need every article).
    pub async fn fetch_articles_by_feed(
        &self,
        feed_id: String,
        sort: crate::database::articles::SortOrder,
        limit: i64,
    ) -> Result<Vec<Article>> {
        self.read(|reply| ArticlesDbOp::FetchByFeed(feed_id, sort, limit, reply))
            .await
    }

    /// Timeline variant of [`Self::fetch_articles_by_feed`] for the
    /// "Show read articles" toggle: `include_read = false` hides articles
    /// whose status row marks them read (missing status rows are unread,
    /// per NNW). The mark-read callers must keep using the unfiltered
    /// method — they need every article regardless of state.
    pub async fn fetch_articles_by_feed_filtered(
        &self,
        feed_id: String,
        sort: crate::database::articles::SortOrder,
        limit: i64,
        include_read: bool,
    ) -> Result<Vec<Article>> {
        self.read(|reply| {
            ArticlesDbOp::FetchByFeedFiltered(feed_id, sort, limit, include_read, reply)
        })
        .await
    }

    /// Bulk fetch articles for many feeds at once. One SQL query (with
    /// an `IN (?, ?, …)` clause, chunked at 500 IDs to stay under
    /// SQLite's parameter limit) instead of N round-trips. Used by the
    /// folder-aggregate view (`fetch_folder_articles`); previously that
    /// fanned out N sequential single-feed queries. `limit` caps the
    /// merged result (see `TIMELINE_FETCH_LIMIT`); `0` fetches everything.
    pub async fn fetch_articles_by_feeds(
        &self,
        feed_ids: Vec<String>,
        sort: crate::database::articles::SortOrder,
        limit: i64,
    ) -> Result<Vec<Article>> {
        self.read(|reply| ArticlesDbOp::FetchByFeeds(feed_ids, sort, limit, reply))
            .await
    }

    /// Read-filtered bulk variant; see
    /// [`Self::fetch_articles_by_feed_filtered`].
    pub async fn fetch_articles_by_feeds_filtered(
        &self,
        feed_ids: Vec<String>,
        sort: crate::database::articles::SortOrder,
        limit: i64,
        include_read: bool,
    ) -> Result<Vec<Article>> {
        self.read(|reply| {
            ArticlesDbOp::FetchByFeedsFiltered(feed_ids, sort, limit, include_read, reply)
        })
        .await
    }

    pub async fn fetch_unread_articles(
        &self,
        sort: crate::database::articles::SortOrder,
        limit: i64,
    ) -> Result<Vec<Article>> {
        self.read(|reply| ArticlesDbOp::FetchUnread(sort, limit, reply))
            .await
    }

    pub async fn fetch_starred_articles(
        &self,
        sort: crate::database::articles::SortOrder,
        limit: i64,
    ) -> Result<Vec<Article>> {
        self.read(|reply| ArticlesDbOp::FetchStarred(sort, limit, reply))
            .await
    }

    pub async fn fetch_unread_article_ids(&self) -> Result<HashSet<String>> {
        self.read(|reply| ArticlesDbOp::FetchUnreadArticleIds(reply))
            .await
    }

    pub async fn fetch_starred_article_ids(&self) -> Result<HashSet<String>> {
        self.read(|reply| ArticlesDbOp::FetchStarredArticleIds(reply))
            .await
    }

    pub async fn update_statuses_read(&self, ids: Vec<String>, read: bool) -> Result<()> {
        self.write(|reply| ArticlesDbOp::UpdateStatusesRead(ids, read, reply))
            .await
    }

    pub async fn update_statuses_starred(&self, ids: Vec<String>, starred: bool) -> Result<()> {
        self.write(|reply| ArticlesDbOp::UpdateStatusesStarred(ids, starred, reply))
            .await
    }

    pub async fn fetch_missing_article_ids(&self) -> Result<Vec<String>> {
        self.read(|reply| ArticlesDbOp::FetchMissingArticleIds(reply))
            .await
    }

    pub async fn fetch_today_articles(
        &self,
        sort: crate::database::articles::SortOrder,
        limit: i64,
    ) -> Result<Vec<Article>> {
        self.read(|reply| ArticlesDbOp::FetchToday(sort, limit, reply))
            .await
    }

    /// v2.7.0 — run a Smart Feed's rules against the article store.
    pub async fn fetch_smart_feed_articles(
        &self,
        rules: crate::smart_feeds::SmartFeedRules,
        sort: crate::database::articles::SortOrder,
    ) -> Result<Vec<Article>> {
        self.read(|reply| ArticlesDbOp::FetchSmartFeed(rules, sort, reply))
            .await
    }

    /// Unread articles matching a user-defined Smart Feed, for its badge.
    pub async fn smart_feed_unread_count(
        &self,
        rules: crate::smart_feeds::SmartFeedRules,
    ) -> Result<i64> {
        self.read(|reply| ArticlesDbOp::CountSmartFeedUnread(rules, reply))
            .await
    }

    /// All user-defined Smart Feeds, from
    /// `$XDG_DATA_HOME/viaduct/smart-feeds.json` (none without a file).
    pub async fn list_smart_feeds(&self) -> Result<Vec<crate::smart_feeds::SmartFeed>> {
        blocking(|| Ok(crate::smart_feeds::load(&crate::paths::smart_feeds_path()?)?.feeds)).await
    }

    /// Append a Smart Feed and save. The caller gives it a unique id (the
    /// UI uses a v4 UUID).
    pub async fn add_smart_feed(&self, feed: crate::smart_feeds::SmartFeed) -> Result<()> {
        blocking(move || {
            crate::smart_feeds::update(&crate::paths::smart_feeds_path()?, |feeds| {
                feeds.push(feed);
                true
            })
        })
        .await?;
        Ok(())
    }

    /// Delete a Smart Feed. Returns whether there was one with this id.
    pub async fn delete_smart_feed(&self, id: String) -> Result<bool> {
        blocking(move || {
            crate::smart_feeds::update(&crate::paths::smart_feeds_path()?, |feeds| {
                let before = feeds.len();
                feeds.retain(|f| f.id != id);
                feeds.len() != before
            })
        })
        .await
    }

    pub async fn fetch_statuses_by_ids(
        &self,
        ids: Vec<String>,
    ) -> Result<HashMap<String, (bool, bool)>> {
        self.read(|reply| ArticlesDbOp::FetchStatusesByIds(ids, reply))
            .await
    }

    /// Per-feed unread totals for sidebar badges. Feeds with zero unread
    /// articles are absent from the result map.
    pub async fn unread_counts_by_feed(&self) -> Result<HashMap<String, i64>> {
        self.read(|reply| ArticlesDbOp::UnreadCountsByFeed(reply))
            .await
    }

    /// Unread counts for `feed_ids` only (a feed with none is absent).
    pub async fn unread_counts_for_feeds(
        &self,
        feed_ids: Vec<String>,
    ) -> Result<HashMap<String, i64>> {
        self.read(|reply| ArticlesDbOp::UnreadCountsForFeeds(feed_ids, reply))
            .await
    }

    /// Each feed's newest article date (NNW `Account.fetchLastUpdateDates`,
    /// for Dinosaurs). Feeds with no articles are absent.
    pub async fn latest_article_dates_by_feed(
        &self,
    ) -> Result<HashMap<String, chrono::DateTime<chrono::Utc>>> {
        self.read(|reply| ArticlesDbOp::LatestArticleDatesByFeed(reply))
            .await
    }

    /// Counts for the three Smart Feed sidebar rows.
    pub async fn smart_feed_counts(&self) -> Result<SmartFeedCounts> {
        self.read(|reply| ArticlesDbOp::SmartFeedCounts(reply))
            .await
    }

    /// Search that returns a FTS5 `snippet()` fragment alongside each match.
    /// `feed_filter` is `Some(feed_id)` to scope to a single feed, `None` for
    /// the global index.
    pub async fn search_articles_with_snippets(
        &self,
        query: String,
        feed_filter: Option<String>,
    ) -> Result<Vec<(Article, String)>> {
        self.read(|reply| ArticlesDbOp::SearchWithSnippets(query, feed_filter, reply))
            .await
    }

    /// Update a feed with freshly parsed items. Diffs against DB state and returns
    /// new/updated/deleted deltas for UI coalescing (port of NNW `updateAsync`).
    /// `retention_days` controls the orphaned-article sweep when `delete_older`
    /// is true; pass `DEFAULT_RETENTION_DAYS` for NNW's hardcoded 30-day window.
    pub async fn update_feed(
        &self,
        feed_id: String,
        items: Vec<ParsedItem>,
        delete_older: bool,
        retention_days: i64,
    ) -> Result<ArticleChanges> {
        self.write(|reply| ArticlesDbOp::UpdateFeed {
            feed_id,
            items,
            delete_older,
            retention_days,
            reply,
        })
        .await
    }

    // --- FeedSettingsDatabase API ---

    pub async fn fetch_feed_settings(&self, feed_id: String) -> Result<Option<FeedSettings>> {
        self.settings(|reply| SettingsDbOp::Fetch(feed_id, reply))
            .await
    }

    /// The newest `last_check_date` across all feeds (Unix seconds), or
    /// `None` when nothing has ever been checked. Backs the status bar's
    /// "Last refreshed" line at startup; the running value after each
    /// cycle is simply the wall clock at completion.
    pub async fn last_check_date(&self) -> Result<Option<i64>> {
        self.settings(|reply| SettingsDbOp::LastCheckDate(reply))
            .await
    }

    /// Bulk `fetch_feed_settings`: one worker round-trip for N ids.
    /// Feeds with no stored row are absent from the map.
    pub async fn fetch_feed_settings_many(
        &self,
        feed_ids: Vec<String>,
    ) -> Result<HashMap<String, FeedSettings>> {
        self.settings(|reply| SettingsDbOp::FetchMany(feed_ids, reply))
            .await
    }

    /// Store what a refresh learned about a feed; the user's own settings
    /// stay as they are.
    pub async fn record_feed_refresh(&self, settings: FeedSettings) -> Result<()> {
        self.settings(|reply| SettingsDbOp::RecordRefresh(Box::new(settings), reply))
            .await
    }

    /// Change the user's own settings for `feed`.
    pub async fn set_feed_flags(&self, feed: &Feed, flags: FeedFlags) -> Result<()> {
        self.settings(|reply| SettingsDbOp::SetFlags {
            feed_id: feed.id.clone(),
            feed_url: feed.url.clone(),
            flags,
            reply,
        })
        .await
    }

    /// Import an OPML file from disk, merging into the current `local.opml`.
    /// Port of NNW `AccountDelegate.importOPML` + `Account.addOPMLItems`:
    ///
    /// 1. Read and parse the user-supplied file.
    /// 2. Normalize (strip nameless wrappers, flatten nested folders, dedup
    ///    by xmlUrl) — `OPMLNormalizer.normalize`.
    /// 3. Merge into the existing `OpmlFile`: union by xmlUrl, fold matching
    ///    folder names, never overwrite existing feeds.
    /// 4. Save the merged list.
    /// 5. Return the list of newly-added feeds so the UI can kick a refresh
    ///    against just those.
    pub async fn import_opml(
        self: &std::sync::Arc<Self>,
        path: impl AsRef<Path>,
    ) -> Result<Vec<Feed>> {
        self.delegate
            .clone()
            .import_opml(self.clone(), path.as_ref())
            .await
    }

    pub async fn import_opml_internal(&self, path: impl AsRef<Path>) -> Result<Vec<Feed>> {
        let xml = tokio::fs::read_to_string(path.as_ref()).await?;
        let parsed = parse_opml(&xml)?;
        let normalized = normalize_opml(parsed);
        self.update_opml(|opml| {
            let (merged, added) = merge_opml(opml, normalized);
            *opml = merged;
            (!added.is_empty(), added)
        })
        .await
    }

    /// Export the current `OpmlFile` to a user-chosen path. Port of NNW
    /// `OPMLExporter.OPMLString` + the `ExportOPMLWindowController` write
    /// step. Uses the byte-shape-faithful `serialize_account_opml` writer
    /// rather than the serde-driven `serialize_opml` so the output matches
    /// NetNewsWire's formatting (attribute order, tab indent, version="RSS").
    pub async fn export_opml(&self, path: impl AsRef<Path>, title: &str) -> Result<()> {
        let opml = self.load_opml().await?;
        let body = serialize_account_opml(title, &opml);
        tokio::fs::write(path.as_ref(), body).await?;
        Ok(())
    }

    /// Add a single feed to the OPML hierarchy and persist. If
    /// `folder_name` is `Some`, place under that folder (creating it if
    /// it doesn't exist); else place as a standalone feed. Dedupes by
    /// `feed_url` — adding a feed that already exists at the same URL
    /// returns the existing entry rather than creating a duplicate row.
    /// Returns the `Feed` for immediate refresh by the caller.
    ///
    /// On a remote account the delegate subscribes server-side first
    /// (and tags the folder), so the server-authoritative reconcile
    /// keeps what the user added; the local id becomes the server's
    /// canonical stream id.
    pub async fn add_feed(
        self: &std::sync::Arc<Self>,
        feed_url: String,
        feed_name: Option<String>,
        home_page_url: Option<String>,
        folder_name: Option<String>,
    ) -> Result<Feed> {
        let server_id = self
            .delegate
            .server_add_feed(self.clone(), &feed_url, folder_name.as_deref())
            .await?;
        let feed = Feed {
            id: server_id.unwrap_or_else(|| feed_url.clone()),
            url: feed_url,
            name: feed_name,
            edited_name: None,
            home_page_url,
        };

        self.update_opml(|opml| place_feed(opml, feed, folder_name))
            .await
    }

    /// Remove a feed from the OPML hierarchy by URL. Sweeps both the
    /// standalone list and every folder. Empty folders left behind by
    /// the removal are preserved (NNW behaviour — folders are user-
    /// curated, not auto-pruned). Saves the OPML. Returns true if a
    /// feed was actually removed.
    ///
    /// Article rows for the removed feed are pruned the next time the
    /// account opens (`prune_databases`).
    pub async fn remove_feed(self: &std::sync::Arc<Self>, feed_url: &str) -> Result<bool> {
        let opml = self.load_opml().await?;
        // Unsubscribe server-side first: the reconcile is
        // server-authoritative for existence, so a local-only removal
        // would be resurrected at the next sync.
        let Some(feed) = opml_feeds(&opml).find(|f| f.url == feed_url) else {
            return Ok(false);
        };
        let feed_id = feed.id.clone();
        self.delegate
            .server_delete_feed(self.clone(), &feed_id)
            .await?;

        let feed_url = feed_url.to_string();
        self.update_opml(|opml| {
            let removed = remove_feed_entries(opml, &feed_url);
            (removed, removed)
        })
        .await
    }

    /// v2.1.0: set the user-visible display name for a feed. Stored as
    /// `edited_name` on the OPML entry. The sidebar's display-name
    /// resolver uses the existing fallback chain `edited_name → name →
    /// URL host → raw URL`, so an empty `new_name` reverts to whatever
    /// the parsed feed reported. Saves the OPML; returns true if a feed
    /// was found and updated. A non-empty name is also pushed to the
    /// server on a remote account (NNW renames the subscription
    /// server-side); an empty one only clears the local override.
    pub async fn rename_feed(
        self: &std::sync::Arc<Self>,
        feed_url: &str,
        new_name: String,
    ) -> Result<bool> {
        let opml = self.load_opml().await?;
        let trimmed = new_name.trim().to_string();
        let edited = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.clone())
        };

        if let Some(id) = opml
            .standalone_feeds
            .iter()
            .chain(opml.folders.iter().flat_map(|f| f.feeds.iter()))
            .find(|f| f.url == feed_url)
            .map(|f| f.id.clone())
            && !trimmed.is_empty()
        {
            self.delegate
                .server_rename_feed(self.clone(), &id, &trimmed)
                .await?;
        }

        let feed_url = feed_url.to_string();
        self.update_opml(|opml| {
            let mut changed = false;
            for feed in opml
                .standalone_feeds
                .iter_mut()
                .chain(opml.folders.iter_mut().flat_map(|f| f.feeds.iter_mut()))
            {
                if feed.url == feed_url {
                    feed.edited_name = edited.clone();
                    changed = true;
                }
            }
            (changed, changed)
        })
        .await
    }

    /// v2.1.0: create an empty folder. No-ops + returns false when a
    /// folder with the same name already exists. Empty `name` (after
    /// trim) is rejected. Saves the OPML. The delegate's server half
    /// runs first (a Miniflux category is created and its id stamps
    /// the folder's `external_id`, so the reconcile matches it
    /// forever); local and Inoreader delegates return `None` and the
    /// folder stays local-only, exactly as before.
    pub async fn create_folder(self: &std::sync::Arc<Self>, name: String) -> Result<bool> {
        let trimmed = name.trim().to_string();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let opml = self.load_opml().await?;
        if opml.folders.iter().any(|f| f.name == trimmed) {
            return Ok(false);
        }
        let external_id = self
            .delegate
            .server_create_folder(self.clone(), &trimmed)
            .await?;
        self.update_opml(|opml| {
            if opml.folders.iter().any(|f| f.name == trimmed) {
                return (false, false);
            }
            opml.folders.push(Folder {
                name: trimmed,
                external_id,
                feeds: Vec::new(),
            });
            (true, true)
        })
        .await
    }

    /// Rename the folder `name` to `new_name` (trimmed). NNW:
    /// `Folder.rename(to:)`. The server half runs first, as for every
    /// sidebar edit. Returns false when nothing changed: an empty or
    /// unchanged name, no such folder, or another folder already has
    /// the new name.
    pub async fn rename_folder(
        self: &std::sync::Arc<Self>,
        name: &str,
        new_name: String,
    ) -> Result<bool> {
        let trimmed = new_name.trim().to_string();
        if trimmed.is_empty() || trimmed == name {
            return Ok(false);
        }
        let opml = self.load_opml().await?;
        if opml.folders.iter().any(|f| f.name == trimmed) {
            return Ok(false);
        }
        let Some(folder) = opml.folders.iter().find(|f| f.name == name).cloned() else {
            return Ok(false);
        };
        self.delegate
            .server_rename_folder(self.clone(), &folder, &trimmed)
            .await?;
        let name = name.to_string();
        self.update_opml(|opml| {
            if opml.folders.iter().any(|f| f.name == trimmed) {
                return (false, false);
            }
            match opml.folders.iter_mut().find(|f| f.name == name) {
                Some(folder) => {
                    folder.name = trimmed;
                    (true, true)
                }
                None => (false, false),
            }
        })
        .await
    }

    /// Delete the folder `name` and the feeds in it, as NetNewsWire's
    /// Delete does. A feed that also sits outside the folder (top level
    /// or in another folder) stays there. Their articles are pruned by
    /// the next time the account opens, as for `remove_feed`. Returns true
    /// when a folder was removed.
    pub async fn remove_folder(self: &std::sync::Arc<Self>, name: &str) -> Result<bool> {
        let opml = self.load_opml().await?;
        let Some(folder) = opml.folders.iter().find(|f| f.name == name).cloned() else {
            return Ok(false);
        };
        let kept = feeds_kept_elsewhere(&opml, &folder);
        self.delegate
            .server_delete_folder(self.clone(), &folder, &kept)
            .await?;
        let name = name.to_string();
        self.update_opml(|opml| {
            let before = opml.folders.len();
            opml.folders.retain(|f| f.name != name);
            let removed = opml.folders.len() != before;
            (removed, removed)
        })
        .await
    }

    /// v2.1.0: relocate a feed between standalone-list and folders.
    /// `target_folder = None` moves to the standalone list; `Some(name)`
    /// moves into that folder, creating it if it doesn't exist. Sweeps
    /// every existing location for the feed first so the move is
    /// destination-only (no duplicates). Saves the OPML; returns true
    /// when the feed was found and the move actually changed something.
    pub async fn move_feed_to_folder(
        self: &std::sync::Arc<Self>,
        feed_url: &str,
        target_folder: Option<String>,
    ) -> Result<bool> {
        let opml = self.load_opml().await?;

        // Locate the feed's current home.
        let located = opml
            .standalone_feeds
            .iter()
            .find(|f| f.url == feed_url)
            .map(|f| (f.clone(), None))
            .or_else(|| {
                opml.folders.iter().find_map(|folder| {
                    folder
                        .feeds
                        .iter()
                        .find(|f| f.url == feed_url)
                        .map(|f| (f.clone(), Some(folder.name.clone())))
                })
            });
        let Some((feed, current_folder)) = located else {
            return Ok(false);
        };
        if current_folder == target_folder {
            return Ok(false);
        }

        // Re-tag server-side before mutating the local tree, so the
        // reconcile sees the grouping the user asked for.
        self.delegate
            .server_move_feed(
                self.clone(),
                &feed.id,
                current_folder.as_deref(),
                target_folder.as_deref(),
            )
            .await?;

        // Apply to the latest list: sweep every location for the feed, then
        // insert it at the destination (creating the folder if needed).
        let feed_url = feed_url.to_string();
        self.update_opml(|opml| {
            let feed = opml
                .standalone_feeds
                .iter()
                .chain(opml.folders.iter().flat_map(|f| f.feeds.iter()))
                .find(|f| f.url == feed_url)
                .cloned()
                .unwrap_or(feed);
            remove_feed_entries(opml, &feed_url);
            match target_folder {
                None => opml.standalone_feeds.push(feed),
                Some(target) => {
                    if let Some(folder) = opml.folders.iter_mut().find(|f| f.name == target) {
                        folder.feeds.push(feed);
                    } else {
                        opml.folders.push(Folder {
                            name: target,
                            external_id: None,
                            feeds: vec![feed],
                        });
                    }
                }
            }
            (true, true)
        })
        .await
    }

    /// Drop what the databases hold for feeds the account no longer
    /// subscribes to (NNW `ArticlesDatabase.cleanupDatabaseAtStartup`).
    /// Runs while the account opens, before anything can add a feed or
    /// show an article, so it only does indexed deletes; the slow part is
    /// `maintain_storage`. Each step logs its own failure and the rest
    /// still run. Returns the rows removed.
    async fn prune_databases(&self, retention_days: i64) -> Result<usize> {
        let opml = self.load_opml().await?;
        let mut removed = 0;
        let mut note = |what: &str, result: Result<usize>| match result {
            Ok(0) => {}
            Ok(n) => {
                tracing::info!("Cleaned up {n} {what}");
                removed += n;
            }
            Err(e) => tracing::warn!(?e, "cleaning up {what} failed"),
        };

        let urls = opml_feed_urls(&opml);
        note(
            "orphaned feed settings",
            self.settings(|reply| SettingsDbOp::DeleteSettingsForFeedsNotIn(urls, reply))
                .await,
        );
        let ids = opml_feed_ids(&opml);
        note(
            "articles for unsubscribed feeds",
            self.write(|reply| ArticlesDbOp::DeleteArticlesNotInFeeds(ids, reply))
                .await,
        );
        note(
            "orphan status rows",
            self.write(|reply| ArticlesDbOp::DeleteOldStatuses {
                retention_days,
                reply,
            })
            .await,
        );
        note(
            "orphan author rows",
            self.write(ArticlesDbOp::DeleteOrphanedAuthors).await,
        );
        // A local account has no server to send status changes to: rows
        // here are left over from before accounts had separate databases.
        if self.is_local_account() {
            note("orphan syncStatus rows", self.wipe_sync_statuses().await);
        }
        Ok(removed)
    }

    /// The slow half of the start-up clean-up: sweep the disk caches,
    /// empty the write-ahead logs, and compact the databases when opening
    /// the account removed rows from them. The app runs it once its
    /// window is up; it used to run before the window, which made every
    /// launch wait for it.
    pub async fn maintain_storage(&self) {
        let removed = self.sweep_disk_caches(DEFAULT_RETENTION_DAYS).await;
        if removed > 0 {
            tracing::info!("Cleaned up {} orphan cache files", removed);
        }

        // Cheap, and bounds the logs even when nothing was pruned.
        if let Err(e) = self.checkpoint_databases().await {
            tracing::warn!(?e, "checkpoint_databases failed");
        }

        // VACUUM rewrites the whole file, so it runs only when rows were
        // removed, and at most once per `VACUUM_INTERVAL_DAYS` (NNW
        // `4c85c907f`): SQLite reuses the free pages in the meantime.
        // Deleted cache files leave no free pages, so they don't count.
        if self.pruned_rows.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            return;
        }
        let due = match self.last_vacuum_date().await {
            Ok(Some(last)) => Utc::now().timestamp() - last >= VACUUM_INTERVAL_DAYS * 86_400,
            Ok(None) => true,
            Err(e) => {
                tracing::warn!(?e, "last_vacuum_date failed; vacuuming");
                true
            }
        };
        if due && let Err(e) = self.vacuum_databases().await {
            tracing::warn!(?e, "vacuum_databases failed");
        }
    }

    /// v2.6.5: walk the three `~/.cache/viaduct/` subdirs and prune
    /// ghost files. Favicons use the `feed_settings`-derived live set
    /// (exact, no false positives). Images + video-thumbs use mtime
    /// against the article retention window — anything older is for
    /// an article that's been pruned out, so by definition orphan.
    /// Image threshold is `retention_days × 2` to give a buffer for
    /// re-bound articles; video-thumbs reuse `retention_days` directly
    /// (NNW's video-thumbnail TTL is the same).
    ///
    /// Returns the total number of files deleted across all three
    /// dirs. Errors per-file warn and continue; whole-dir errors warn
    /// and contribute zero to the sum.
    async fn sweep_disk_caches(&self, retention_days: i64) -> usize {
        let live_urls = self.collect_favicon_urls().await.unwrap_or_else(|e| {
            tracing::warn!(?e, "collect_favicon_urls failed; skipping favicon sweep");
            Vec::new()
        });
        let favicon_dir = match crate::paths::favicon_cache_dir() {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(?e, "favicon_cache_dir resolution failed");
                return 0;
            }
        };
        let image_dir = match crate::paths::image_cache_dir() {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(?e, "image_cache_dir resolution failed");
                return 0;
            }
        };
        let video_thumb_dir = match crate::paths::video_thumb_cache_dir() {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(?e, "video_thumb_cache_dir resolution failed");
                return 0;
            }
        };

        // I/O happens on a blocking task — std::fs::read_dir +
        // remove_file are sync, and we don't want to stall the worker.
        let retention = retention_days.max(1) as u64;
        tokio::task::spawn_blocking(move || {
            use crate::network::cache_sweep::{live_filenames_for, sweep_by_age, sweep_targeted};
            let live_set = live_filenames_for(&live_urls);
            let removed_favicons = if live_set.is_empty() {
                // Empty live set means no settings exist yet (fresh
                // install) or we failed to collect. Don't sweep
                // wholesale — that would nuke favicons we just fetched
                // for feeds whose settings haven't persisted yet.
                0
            } else {
                sweep_targeted(&favicon_dir, &live_set)
            };
            let removed_images = sweep_by_age(&image_dir, retention.saturating_mul(2));
            let removed_thumbs = sweep_by_age(&video_thumb_dir, retention);
            removed_favicons + removed_images + removed_thumbs
        })
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(?e, "sweep_disk_caches join failed");
            0
        })
    }

    /// VACUUM both SQLite files. The two ops fire serially through the same
    /// worker channel, so they don't contend with each other or with any
    /// other write.
    async fn vacuum_databases(&self) -> Result<()> {
        self.write(|reply| ArticlesDbOp::Vacuum(reply)).await?;

        self.settings(|reply| SettingsDbOp::Vacuum(reply)).await
    }

    /// Read the articles DB's `last_vacuum_date` (unix seconds), `None` if
    /// never vacuumed. The articles DB is the costly one to VACUUM and both
    /// files are vacuumed together, so its stamp gates the whole pair.
    async fn last_vacuum_date(&self) -> Result<Option<i64>> {
        self.write(|reply| ArticlesDbOp::LastVacuumDate(reply))
            .await
    }

    /// Drive the account delegate's sync: the Phase 15 Inoreader engine
    /// (reconcile subscription/tag lists, send queued statuses, pull
    /// status deltas, fetch missing-article bodies). No-op for the local
    /// delegate. v3.6.0 wires this into the refresh pipeline — before
    /// that the engine existed but nothing called it.
    pub async fn sync_with_remote(self: &std::sync::Arc<Self>) -> Result<()> {
        self.delegate.clone().refresh_all(self.clone()).await
    }

    /// Read a generic `db_info` value from the articles DB. Account-level
    /// bookkeeping with no per-feed home; currently the Inoreader sync
    /// conditional-GET markers stored under `sync-cget-*` keys.
    pub async fn db_info_get(&self, key: &str) -> Result<Option<String>> {
        self.write(|reply| ArticlesDbOp::GetDbInfo {
            key: key.to_string(),
            reply,
        })
        .await
    }

    /// Upsert a generic `db_info` value in the articles DB. An empty
    /// string is the "absent" encoding for the sync conditional-GET
    /// markers.
    pub async fn db_info_set(&self, key: &str, value: &str) -> Result<()> {
        self.write(|reply| ArticlesDbOp::SetDbInfo {
            key: key.to_string(),
            value: value.to_string(),
            reply,
        })
        .await
    }

    /// Read a `db_info` value of the `kind` account, which needn't be the
    /// running one: a sign-in window sets up the account that takes over
    /// at the next start.
    pub async fn db_info_get_for(&self, kind: AccountKind, key: &str) -> Result<Option<String>> {
        if kind == self.kind() {
            return self.db_info_get(key).await;
        }
        let key = key.to_string();
        blocking(move || crate::database::storage::get_db_info(kind, &key)).await
    }

    /// Write a `db_info` value of the `kind` account; see
    /// [`Self::db_info_get_for`].
    pub async fn db_info_set_for(&self, kind: AccountKind, key: &str, value: &str) -> Result<()> {
        if kind == self.kind() {
            return self.db_info_set(key, value).await;
        }
        let (key, value) = (key.to_string(), value.to_string());
        blocking(move || crate::database::storage::set_db_info(kind, &[(&key, &value)])).await
    }

    /// Forget what the `kind` account learned from its previous server,
    /// for when its address changes: the sync markers, so the next sync is
    /// a first sync, and the queued status changes, whose ids would mean
    /// other articles on the new server.
    pub async fn forget_server_state(&self, kind: AccountKind) -> Result<()> {
        if kind != self.kind() {
            return blocking(move || crate::database::storage::forget_server_state(kind)).await;
        }
        for key in crate::database::delegate::server_state_keys(kind) {
            self.db_info_set(&key, "").await?;
        }
        self.wipe_sync_statuses().await?;
        Ok(())
    }

    /// `PRAGMA wal_checkpoint(TRUNCATE)` on both SQLite files. Cheap relative
    /// to `vacuum_databases` (no file rewrite); run every startup so the WAL
    /// stays bounded even when nothing was pruned.
    async fn checkpoint_databases(&self) -> Result<()> {
        self.write(|reply| ArticlesDbOp::Checkpoint(reply)).await?;

        self.settings(|reply| SettingsDbOp::Checkpoint(reply)).await
    }

    // --- SyncDatabase API ---

    pub async fn insert_sync_statuses(
        &self,
        statuses: Vec<crate::database::sync::SyncStatus>,
    ) -> Result<()> {
        self.sync(|reply| SyncDbOp::InsertStatuses(statuses, reply))
            .await
    }

    pub async fn select_sync_statuses_for_processing(
        &self,
        limit: Option<usize>,
    ) -> Result<Vec<crate::database::sync::SyncStatus>> {
        self.sync(|reply| SyncDbOp::SelectForProcessing(limit, reply))
            .await
    }

    /// Key-scoped delete of landed status rows (NNW `e5171cbb0`): the
    /// caller passes the (articleID, key) pairs whose batch succeeded,
    /// so clearing a read row can never drop the same article's queued
    /// starred row.
    pub async fn delete_sync_statuses_selected_for_processing(
        &self,
        pairs: Vec<(String, String)>,
    ) -> Result<()> {
        self.sync(|reply| SyncDbOp::DeleteSelectedForProcessing(pairs, reply))
            .await
    }

    pub async fn reset_all_sync_statuses_selected_for_processing(&self) -> Result<()> {
        self.sync(|reply| SyncDbOp::ResetAllSelectedForProcessing(reply))
            .await
    }

    /// Which backend the account syncs with.
    pub fn kind(&self) -> AccountKind {
        self.delegate.kind()
    }

    pub fn is_local_account(&self) -> bool {
        self.kind() == AccountKind::Local
    }

    /// v2.6.5 favicon-sweep helper: returns every non-blank
    /// `favicon_url` + `icon_url` value from `feed_settings` so the
    /// cache sweep can compute the live md5 set.
    async fn collect_favicon_urls(&self) -> Result<Vec<String>> {
        self.settings(|reply| SettingsDbOp::CollectFaviconUrls(reply))
            .await
    }

    /// Drop every queued status change. Only for a local account, or when
    /// the server the changes were meant for is gone.
    async fn wipe_sync_statuses(&self) -> Result<usize> {
        self.sync(|reply| SyncDbOp::WipeAll(reply)).await
    }

    /// Remote-sync article upsert (NNW `updateAsync(feedIDsAndItems:
    /// defaultRead:)`, the Miniflux ingest path): upserts the rows,
    /// inserts default status rows so server status can reconcile over
    /// them, and reports how many articles per feed were genuinely new.
    pub async fn upsert_synced_articles(
        &self,
        articles: Vec<crate::models::Article>,
        default_read: bool,
    ) -> Result<std::collections::HashMap<String, usize>> {
        let per_feed_new = self
            .write(|reply| ArticlesDbOp::UpsertSyncedArticles {
                articles,
                default_read,
                reply,
            })
            .await?;
        if let Ok(mut collected) = self.synced_new_counts.lock() {
            for (feed_id, count) in &per_feed_new {
                *collected.entry(feed_id.clone()).or_insert(0) += count;
            }
        }
        Ok(per_feed_new)
    }

    /// Take the per-feed new-article counts the sync has stored since the
    /// last call. The per-feed refresher counts what it fetches itself; a
    /// sync account's articles arrive through the sync instead, so without
    /// these its refresh cycles never reported anything new and its
    /// new-article notifications never fired.
    pub fn take_synced_new_counts(&self) -> HashMap<String, usize> {
        self.synced_new_counts
            .lock()
            .map(|mut c| std::mem::take(&mut *c))
            .unwrap_or_default()
    }

    /// Server-affirmed article deletion (NNW `Account.deleteStatuses`,
    /// Miniflux 404 backfill): drops the status rows so server-deleted
    /// entries stop being re-requested forever. Empty input is a no-op.
    /// See `ArticlesDbOp::DeleteNonDecimalArticles`: drops unstarred
    /// articles stored under hashed ids in `feed_ids` (and their statuses).
    pub async fn delete_non_decimal_articles(&self, feed_ids: Vec<String>) -> Result<usize> {
        self.write(|reply| ArticlesDbOp::DeleteNonDecimalArticles(feed_ids, reply))
            .await
    }

    pub async fn delete_statuses(&self, article_ids: Vec<String>) -> Result<usize> {
        self.write(|reply| ArticlesDbOp::DeleteStatuses(article_ids, reply))
            .await
    }

    /// Key-scoped rollback of a failed status batch (NNW
    /// `resetSelectedForProcessing`): clears `selected` only for the
    /// given `(articleID, key)` pairs, so another key's in-flight
    /// selection is untouched.
    pub async fn reset_sync_statuses_selected_for_processing(
        &self,
        pairs: Vec<(String, String)>,
    ) -> Result<()> {
        self.sync(|reply| SyncDbOp::ResetSelectedForProcessing(pairs, reply))
            .await
    }

    /// Pending (queued, unselected) `articleID`s for one key
    /// (`"read"` / `"starred"`), without mutating `selected`. The
    /// remote-to-local apply path subtracts these so a local change
    /// that hasn't sent yet can't be reverted by the server's stale
    /// echo (NNW `selectPendingReadStatusArticleIDs` /
    /// `selectPendingStarredStatusArticleIDs`).
    pub async fn select_pending_sync_ids_by_key(
        &self,
        key: &str,
    ) -> Result<std::collections::HashSet<String>> {
        self.sync(|reply| SyncDbOp::SelectPendingIdsByKey(key.to_string(), reply))
            .await
    }

    /// True when the active delegate is the Miniflux one. Its feeds
    /// are fetched server-side, so the per-feed HTTP refresher must
    /// not also fetch them: that would key the same articles under two
    /// identity schemes (the entry-id id the sync uses vs the RSS-guid
    /// id a refresher fetch computes) and split every article in two.
    pub fn is_miniflux_account(&self) -> bool {
        self.kind() == AccountKind::Miniflux
    }

    /// The Reader API service the account syncs with (Inoreader,
    /// FreshRSS, BazQux, The Old Reader), or `None` for the local and
    /// Miniflux accounts.
    pub fn reader_api_variant(&self) -> Option<crate::network::inoreader::ReaderAPIVariant> {
        self.kind().reader_api_variant()
    }
}

fn worker_gone() -> ViaductError {
    ViaductError::Database(DatabaseError::WriterGone)
}

async fn answer<T>(rx: oneshot::Receiver<Result<T>>) -> Result<T> {
    rx.await.unwrap_or_else(|_| Err(worker_gone()))
}

/// Run blocking file or SQLite work off the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    crate::spawn_blocking(work)
        .await
        .map_err(|e| ViaductError::Io(std::io::Error::other(e)))?
}

/// Put `feed` into `folder` (created if missing) or the top level, unless
/// a feed with the same URL is already there. Returns whether the list
/// changed and the feed as placed (the existing entry when there was one).
fn place_feed(opml: &mut OpmlFile, feed: Feed, folder: Option<String>) -> (bool, Feed) {
    match folder {
        Some(folder) => {
            if let Some(existing_folder) = opml.folders.iter_mut().find(|f| f.name == folder) {
                if let Some(existing) = existing_folder.feeds.iter().find(|x| x.url == feed.url) {
                    (false, existing.clone())
                } else {
                    existing_folder.feeds.push(feed.clone());
                    (true, feed)
                }
            } else {
                opml.folders.push(Folder {
                    name: folder,
                    external_id: None,
                    feeds: vec![feed.clone()],
                });
                (true, feed)
            }
        }
        None => {
            if let Some(existing) = opml.standalone_feeds.iter().find(|x| x.url == feed.url) {
                (false, existing.clone())
            } else {
                opml.standalone_feeds.push(feed.clone());
                (true, feed)
            }
        }
    }
}

/// The ids of `folder`'s feeds that are also at the top level or in
/// another folder, so deleting the folder leaves them subscribed.
fn feeds_kept_elsewhere(opml: &OpmlFile, folder: &Folder) -> Vec<String> {
    let elsewhere: HashSet<&str> = opml
        .standalone_feeds
        .iter()
        .chain(
            opml.folders
                .iter()
                .filter(|other| other.name != folder.name)
                .flat_map(|other| other.feeds.iter()),
        )
        .map(|feed| feed.url.as_str())
        .collect();
    folder
        .feeds
        .iter()
        .filter(|feed| elsewhere.contains(feed.url.as_str()))
        .map(|feed| feed.id.clone())
        .collect()
}

/// Drop every entry for `feed_url`, top level and folders. Empty folders
/// stay (NNW: folders are user-curated). Returns whether one was removed.
fn remove_feed_entries(opml: &mut OpmlFile, feed_url: &str) -> bool {
    let before =
        opml.standalone_feeds.len() + opml.folders.iter().map(|f| f.feeds.len()).sum::<usize>();
    opml.standalone_feeds.retain(|f| f.url != feed_url);
    for folder in opml.folders.iter_mut() {
        folder.feeds.retain(|f| f.url != feed_url);
    }
    let after =
        opml.standalone_feeds.len() + opml.folders.iter().map(|f| f.feeds.len()).sum::<usize>();
    after != before
}

/// Every feed in the list, top level first.
fn opml_feeds(opml: &OpmlFile) -> impl Iterator<Item = &Feed> {
    opml.standalone_feeds
        .iter()
        .chain(opml.folders.iter().flat_map(|folder| folder.feeds.iter()))
}

fn opml_feed_urls(opml: &OpmlFile) -> Vec<String> {
    opml_feeds(opml).map(|feed| feed.url.clone()).collect()
}

pub(crate) fn opml_feed_ids(opml: &OpmlFile) -> Vec<String> {
    opml_feeds(opml).map(|feed| feed.id.clone()).collect()
}

/// The `syncStatus` intent rows a user-initiated status upsert implies:
/// one row per field whose value differs from the pre-write state (a
/// missing status row reads as un-read, un-starred). Only *changed*
/// fields queue: a mark-read that preserves the star must not send a
/// `starred=false` edit that could clobber a star another client made
/// after our last sync. Used by `Account::upsert_statuses`; pure so the
/// changed-field semantics are pinned by test.
fn sync_intent_rows(
    statuses: Vec<ArticleStatus>,
    previous: &std::collections::HashMap<String, (bool, bool)>,
) -> Vec<crate::database::sync::SyncStatus> {
    let mut out = Vec::new();
    for s in statuses {
        let (prev_read, prev_starred) = previous
            .get(&s.article_id)
            .copied()
            .unwrap_or((false, false));
        if s.read != prev_read {
            out.push(crate::database::sync::SyncStatus {
                article_id: s.article_id.clone(),
                key: "read".to_string(),
                flag: s.read,
                selected: false,
            });
        }
        if s.starred != prev_starred {
            out.push(crate::database::sync::SyncStatus {
                article_id: s.article_id,
                key: "starred".to_string(),
                flag: s.starred,
                selected: false,
            });
        }
    }
    out
}

/// Which status column [`status_flag_rows`] changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusFlag {
    Read,
    Starred,
}

/// Status rows that set `flag` to `value` on `ids`, carrying the other flag
/// over from `current` (a missing row reads as unread and unstarred). Ids
/// already at `value`, and repeated ids, produce no row. Pure so the
/// keep-the-other-flag rule is pinned by test.
fn status_flag_rows(
    ids: Vec<String>,
    current: &HashMap<String, (bool, bool)>,
    flag: StatusFlag,
    value: bool,
) -> Vec<ArticleStatus> {
    let now = Utc::now();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        let (read, starred) = current.get(&id).copied().unwrap_or((false, false));
        let (new_read, new_starred) = match flag {
            StatusFlag::Read => (value, starred),
            StatusFlag::Starred => (read, value),
        };
        if (new_read, new_starred) == (read, starred) {
            continue;
        }
        out.push(ArticleStatus {
            article_id: id,
            read: new_read,
            starred: new_starred,
            date_arrived: now,
        });
    }
    out
}

#[cfg(test)]
mod tests {

    #[test]
    fn remote_logins_keep_their_order() {
        use crate::network::inoreader::ReaderAPIVariant;
        let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect();
        assert!(remote_login_candidates(&ids(&[])).is_empty());
        assert!(remote_login_candidates(&ids(&["freshrss-endpoint"])).is_empty());
        let all = remote_login_candidates(&ids(&[
            "theoldreader",
            "freshrss",
            "miniflux-basic",
            "inoreader",
        ]));
        let order: Vec<String> = all
            .iter()
            .map(|login| match login {
                RemoteLogin::ReaderAPI { variant, .. } => variant.keyring_id().to_string(),
                RemoteLogin::Miniflux => "miniflux".to_string(),
            })
            .collect();
        assert_eq!(
            order,
            ["inoreader", "miniflux", "freshrss", "theoldreader"].map(String::from)
        );
        assert_eq!(
            remote_login_candidates(&ids(&["bazqux"])),
            vec![RemoteLogin::ReaderAPI {
                variant: ReaderAPIVariant::BazQux,
                endpoint: None
            }]
        );
    }

    use super::*;

    /// A feed that is also top level or in another folder survives the
    /// folder's deletion; one only in the folder goes with it.
    #[test]
    fn feeds_outside_the_folder_are_kept() {
        let feed = |url: &str| Feed {
            id: format!("id:{url}"),
            url: url.to_string(),
            name: None,
            edited_name: None,
            home_page_url: None,
        };
        let folder = |name: &str, urls: &[&str]| Folder {
            name: name.to_string(),
            external_id: None,
            feeds: urls.iter().map(|u| feed(u)).collect(),
        };
        let opml = OpmlFile {
            folders: vec![folder("News", &["a", "b", "c"]), folder("Tech", &["c"])],
            standalone_feeds: vec![feed("b")],
        };
        assert_eq!(
            feeds_kept_elsewhere(&opml, &opml.folders[0]),
            vec!["id:b".to_string(), "id:c".to_string()]
        );
        assert_eq!(
            feeds_kept_elsewhere(&opml, &opml.folders[1]),
            vec!["id:c".to_string()]
        );
    }

    /// Marking read keeps the stored star and changing a star keeps the
    /// stored read flag; unchanged and repeated ids write nothing.
    #[test]
    fn status_flag_rows_change_only_the_requested_flag() {
        let cur = previous(&[("starred", false, true), ("read", true, false)]);
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        let rows = status_flag_rows(
            ids(&["starred", "read", "new", "new"]),
            &cur,
            StatusFlag::Read,
            true,
        );
        let got: Vec<_> = rows
            .iter()
            .map(|r| (r.article_id.as_str(), r.read, r.starred))
            .collect();
        assert_eq!(got, vec![("starred", true, true), ("new", true, false)]);

        let rows = status_flag_rows(ids(&["read"]), &cur, StatusFlag::Starred, true);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].read, "starring keeps the stored read flag");
        assert!(rows[0].starred);

        assert!(status_flag_rows(ids(&["starred"]), &cur, StatusFlag::Starred, true).is_empty());
    }

    fn status(id: &str, read: bool, starred: bool) -> ArticleStatus {
        ArticleStatus {
            article_id: id.to_string(),
            read,
            starred,
            date_arrived: chrono::Utc::now(),
        }
    }

    fn previous(pairs: &[(&str, bool, bool)]) -> std::collections::HashMap<String, (bool, bool)> {
        pairs
            .iter()
            .map(|(id, r, s)| (id.to_string(), (*r, *s)))
            .collect()
    }

    /// The write-half of the sync driver: only fields the user actually
    /// changed queue as intent. A mark-read that preserves the star must
    /// NOT queue `starred=false` (it could clobber a star another client
    /// made after our last sync), and a star toggle must queue the star,
    /// not the untouched read state.
    #[test]
    fn sync_intent_rows_queue_only_changed_fields() {
        let prev = previous(&[("a", false, false), ("b", true, false), ("c", true, false)]);

        // a: read (unread→read, no star) — one "read" row only.
        // b: star toggle while already read — one "starred" row only.
        // c: already read+unstarred, re-marked read — NOTHING queues.
        let rows = sync_intent_rows(
            vec![
                status("a", true, false),
                status("b", true, true),
                status("c", true, false),
            ],
            &prev,
        );
        assert_eq!(rows.len(), 2, "only changed fields queue: {rows:?}");
        assert_eq!(rows[0].key, "read");
        assert!(rows[0].flag);
        assert_eq!(rows[1].key, "starred");
        assert!(rows[1].flag);

        // A missing previous row counts as (false, false): marking a
        // never-touched article read queues read=true, starred untouched.
        let rows = sync_intent_rows(vec![status("new", true, false)], &previous(&[]));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, "read");

        // Un-reading (Shift+M) queues read=false so the server follows.
        let rows = sync_intent_rows(vec![status("c", false, false)], &prev);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].flag);
    }
}
