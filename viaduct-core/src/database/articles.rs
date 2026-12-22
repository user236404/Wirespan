// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

use chrono::{DateTime, Duration, TimeZone, Utc};
use md5::{Digest, Md5};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use tokio::sync::oneshot;

use crate::error::Result;
use crate::models::{Article, ArticleChanges, ArticleStatus, Attachment, Author, ParsedItem};
use crate::parser::html::{MAX_CONTENT_TEXT_CHARS, strip_html_to_text};
use crate::smart_feeds::{self, SmartFeedRules};

/// NNW's `ArticleStatus.staleIntervalInSeconds` — articles older than ~6 months default to read.
const STALE_INTERVAL_DAYS: i64 = 180;

/// Default `feedBased` retention used when callers don't override (matches
/// NNW's hardcoded 30 days in `ArticlesTable.deleteOldStatuses`). The
/// per-update sweep that runs from the refresher reads `retention-days`
/// from GSettings instead.
pub const DEFAULT_RETENTION_DAYS: i64 = 30;

/// Row cap on the timeline queries (`ArticlesDbOp::Fetch`). Without it a
/// folder aggregate or an archive-hoarding feed materialized every row's
/// full `content_html` in one splice: hundreds of MB of RAM for a browse
/// that only ever shows the newest handful. 1000 newest is far past any
/// reading session; unread badges and mark-read paths are separate
/// queries and stay exact. `0` means unlimited.
pub const TIMELINE_FETCH_LIMIT: i64 = 1000;

/// ` LIMIT n` suffix for the timeline queries; `limit <= 0` appends
/// nothing. Internal constant only, never caller input.
fn limit_clause(limit: i64) -> String {
    if limit > 0 {
        format!(" LIMIT {limit}")
    } else {
        String::new()
    }
}

/// The timeline's order, the `ORDER BY` of every timeline query. (Search
/// results sort by FTS5 `rank` regardless.)
///
/// The dates are the article's **logical date**, `COALESCE(date_published,
/// date_modified)`: Atom entries with only `<updated>` sort by it instead
/// of clustering at the NULL end. Port of NNW's `ArticleSorter`
/// (`datePublished ?? dateModified ?? dateArrived`), with `rowid`
/// (arrival order) as the tiebreaker rather than NNW's `articleID` hash.
///
/// The titles are NNW `70c3ec809` ("Sort by the displayed title text so
/// untitled articles sort by their body excerpt"): the trimmed title,
/// else the first 300 characters of the plain text, else the summary,
/// compared by [`compare_titles`]. An article with none of them sorts as
/// NULL. Equal titles go newest first in *both* directions, upstream's
/// hardcoded `.orderedDescending`. The timeline cap follows the `ORDER
/// BY`: the first or last N titles, not a set chosen by date.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortOrder {
    #[default]
    NewestFirst,
    OldestFirst,
    TitleAscending,
    TitleDescending,
}

impl SortOrder {
    /// The `ORDER BY` for a query with `articles` aliased as `a`.
    fn order_by_clause(self) -> String {
        const DATE: &str = "COALESCE(a.date_published, a.date_modified)";
        let title = |direction: &str| {
            // One-argument TRIM strips spaces only; these are ASCII's six
            // whitespace characters. Trimmed before the cut.
            let trimmed = |column: &str| format!("TRIM(a.{column}, ' \t\n\u{0b}\u{0c}\r')");
            format!(
                "ORDER BY COALESCE(NULLIF({}, ''), NULLIF(SUBSTR({}, 1, 300), ''), NULLIF({}, '')) \
                 COLLATE displayed_title {direction}, {DATE} DESC, a.rowid DESC",
                trimmed("title"),
                trimmed("content_text"),
                trimmed("summary"),
            )
        };
        match self {
            SortOrder::NewestFirst => format!("ORDER BY {DATE} DESC, a.rowid DESC"),
            SortOrder::OldestFirst => format!("ORDER BY {DATE} ASC, a.rowid ASC"),
            SortOrder::TitleAscending => title("ASC"),
            SortOrder::TitleDescending => title("DESC"),
        }
    }
}

/// Order two titles as NNW's `localizedStandardCompare` does (`2dcb8641f`):
/// case doesn't matter, and numbers compare as numbers ("Chapter 2" before
/// "Chapter 10"). The SQL collation `displayed_title`. Unlike upstream it
/// knows no locale, so accented letters sort after `z`.
fn compare_titles(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    /// Take a run of digits, without its leading zeros.
    fn number(chars: &mut std::iter::Peekable<impl Iterator<Item = char>>) -> String {
        let mut digits = String::new();
        while let Some(c) = chars.next_if(char::is_ascii_digit) {
            if c != '0' || !digits.is_empty() {
                digits.push(c);
            }
        }
        digits
    }

    let mut a = a.chars().flat_map(char::to_lowercase).peekable();
    let mut b = b.chars().flat_map(char::to_lowercase).peekable();
    loop {
        let order = match (a.peek(), b.peek()) {
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let (x, y) = (number(&mut a), number(&mut b));
                x.len().cmp(&y.len()).then_with(|| x.cmp(&y))
            }
            (None, None) => return Ordering::Equal,
            _ => a.next().cmp(&b.next()),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// The SQL function `text_contains(needle, text, …)`: whether any of the
/// texts has `needle` in it, ignoring case. `LIKE` only ignores the case of
/// ASCII letters, so a rule for "Élection" never matched "élection".
fn text_contains(ctx: &mut rusqlite::functions::Context) -> rusqlite::Result<bool> {
    let needle = ctx.get_or_create_aux(
        0,
        |v| -> std::result::Result<_, rusqlite::types::FromSqlError> {
            Ok(v.as_str()?.to_lowercase())
        },
    )?;
    for i in 1..ctx.len() {
        if let Some(text) = ctx.get_raw(i).as_str_or_null()?
            && contains_ignoring_case(text, &needle)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `needle` is lowercase. An ASCII one is compared in place, since this
/// runs over the text of every article.
fn contains_ignoring_case(text: &str, needle: &str) -> bool {
    if needle.is_empty() {
        true
    } else if needle.is_ascii() {
        text.as_bytes()
            .windows(needle.len())
            .any(|part| part.eq_ignore_ascii_case(needle.as_bytes()))
    } else {
        text.to_lowercase().contains(needle)
    }
}

/// Add the functions and collations the queries here use. Every connection
/// needs them, the read-only ones too.
pub(crate) fn register_functions(conn: &Connection) -> Result<()> {
    use rusqlite::functions::FunctionFlags;
    conn.create_scalar_function(
        "text_contains",
        -1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        text_contains,
    )?;
    conn.create_collation("displayed_title", compare_titles)?;
    Ok(())
}

/// The articles behind one row of the sidebar.
#[derive(Debug, Clone)]
pub enum ArticleSource {
    Feed(String),
    /// A folder's feeds, by feed id.
    Feeds(Vec<String>),
    Today,
    Unread,
    Starred,
    /// A Smart Feed the user made.
    Rules(SmartFeedRules),
}

impl ArticleSource {
    /// `FROM … WHERE …` for these articles, with `articles` as `a` and
    /// `statuses` as `s`, and the values it binds.
    ///
    /// All Unread and Starred spell their filter so that SQLite can use
    /// the partial indexes on it. Elsewhere an article without a status
    /// row counts (NNW: it is unread), so the join keeps it.
    fn sql(&self) -> (String, Vec<Value>) {
        let (join, filter, values) = match self {
            Self::Feed(id) => ("LEFT", "a.feed_id = ?".into(), vec![id.clone().into()]),
            Self::Feeds(ids) => (
                "LEFT",
                format!("a.feed_id IN ({})", placeholders(ids.len())),
                ids.iter().map(|id| id.clone().into()).collect(),
            ),
            Self::Today => {
                let start = local_midnight_utc_seconds();
                (
                    "INNER",
                    TODAY_FILTER.into(),
                    vec![start.into(), start.into()],
                )
            }
            Self::Unread => ("INNER", "s.read = 0".into(), Vec::new()),
            Self::Starred => ("INNER", "s.starred = 1".into(), Vec::new()),
            Self::Rules(rules) => {
                let (filter, values) = smart_feeds::build_where(rules);
                ("LEFT", filter, values)
            }
        };
        (
            format!(
                "FROM articles a {join} JOIN statuses s ON s.article_id = a.article_id \
                 WHERE ({filter})"
            ),
            values,
        )
    }
}

/// Added to an [`ArticleSource::sql`] for its unread articles only.
const AND_UNREAD: &str = " AND COALESCE(s.read, 0) = 0";

/// `?, ?, …` for an `IN` list of `count` values.
fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

pub enum ArticlesDbOp {
    /// Remote-sync article upsert (NNW `updateAsync(feedIDsAndItems:defaultRead:)`).
    /// Upserts each article, inserts a default status row
    /// (`INSERT OR IGNORE`) with `read = default_read` so subsequent status
    /// sync can apply the server's true state, and returns per-feed counts of
    /// articles that were newly inserted (not already in `articles`).
    UpsertSyncedArticles {
        articles: Vec<Article>,
        default_read: bool,
        reply: oneshot::Sender<Result<HashMap<String, usize>>>,
    },
    /// Delete status rows by `article_id` (NNW `Account.deleteStatuses`,
    /// introduced for Miniflux 404 missing-article backfill so server-deleted
    /// entries stop being re-requested forever). Empty input is a no-op.
    DeleteStatuses(Vec<String>, oneshot::Sender<Result<usize>>),
    /// Drop articles whose id isn't a decimal sync-service id (the old
    /// hashed Inoreader rows) in the given feeds, keeping starred ones, and
    /// their orphaned statuses. Returns the articles removed.
    DeleteNonDecimalArticles(Vec<String>, oneshot::Sender<Result<usize>>),
    UpsertStatuses(Vec<ArticleStatus>, oneshot::Sender<Result<()>>),
    /// A timeline: whole articles, ordered and capped at `limit` rows (`0`
    /// = all). `include_read = false` leaves out the ones marked read.
    Fetch {
        source: ArticleSource,
        sort: SortOrder,
        limit: i64,
        include_read: bool,
        reply: oneshot::Sender<Result<Vec<Article>>>,
    },
    /// The ids of a source's unread articles, with `older_than` only those
    /// whose logical date is before it (undated ones are left out then).
    FetchUnreadIds {
        source: ArticleSource,
        older_than: Option<DateTime<Utc>>,
        reply: oneshot::Sender<Result<Vec<String>>>,
    },
    /// How many of a source's articles are unread.
    CountUnread(ArticleSource, oneshot::Sender<Result<i64>>),
    FetchByArticleId(String, oneshot::Sender<Result<Option<Article>>>),
    FetchUnreadArticleIds(oneshot::Sender<Result<HashSet<String>>>),
    FetchStarredArticleIds(oneshot::Sender<Result<HashSet<String>>>),
    UpdateStatusesRead(Vec<String>, bool, oneshot::Sender<Result<()>>),
    UpdateStatusesStarred(Vec<String>, bool, oneshot::Sender<Result<()>>),
    FetchMissingArticleIds(oneshot::Sender<Result<Vec<String>>>),
    SearchWithSnippets(
        String,
        Option<String>, // optional feed_id filter
        oneshot::Sender<Result<Vec<(Article, String)>>>,
    ),
    /// Bulk-fetch `(read, starred)` for the given article IDs. Missing rows
    /// are simply absent from the result map — callers treat absence as
    /// "not-yet-recorded, default false".
    FetchStatusesByIds(
        Vec<String>,
        oneshot::Sender<Result<HashMap<String, (bool, bool)>>>,
    ),
    /// Per-feed unread totals for sidebar badges. Returns a map keyed by
    /// `feed_id`; feeds with zero unread are absent from the map.
    UnreadCountsByFeed(oneshot::Sender<Result<HashMap<String, i64>>>),
    /// Unread counts for just these feeds (absent = zero). Opening an
    /// article changes one feed's count; re-counting every feed for it
    /// took 17-24 ms at 30,000 articles.
    UnreadCountsForFeeds(Vec<String>, oneshot::Sender<Result<HashMap<String, i64>>>),
    /// Each feed's newest article date, keyed by `feed_id` (NNW
    /// `ArticlesTable.fetchLastUpdateDates`, for Dinosaurs); feeds with no
    /// articles are absent.
    LatestArticleDatesByFeed(oneshot::Sender<Result<HashMap<String, DateTime<Utc>>>>),
    /// Counts for the three Smart Feed rows. Today / All Unread match the
    /// timeline-fetch queries; Starred narrows to starred-and-unread (NNW
    /// `BuiltinSmartFeed.unreadCount`).
    SmartFeedCounts(oneshot::Sender<Result<SmartFeedCounts>>),
    UpdateFeed {
        feed_id: String,
        items: Vec<ParsedItem>,
        delete_older: bool,
        retention_days: i64,
        reply: oneshot::Sender<Result<ArticleChanges>>,
    },
    /// Drop article rows whose `feed_id` is not in the supplied list. Used
    /// by the startup cleanup to evict articles for unsubscribed feeds.
    /// Returns the count removed. Empty input is a no-op (matches NNW's
    /// `deleteArticlesNotInSubscribedToFeedIDs` early return).
    DeleteArticlesNotInFeeds(Vec<String>, oneshot::Sender<Result<usize>>),
    /// NNW's `deleteOldStatuses` (feedBased branch): prune statuses for
    /// articles that no longer exist, are not starred, and arrived before
    /// the cutoff. Returns the count removed.
    DeleteOldStatuses {
        retention_days: i64,
        reply: oneshot::Sender<Result<usize>>,
    },
    /// Derive the plain text of up to 200 articles past `after` (a rowid)
    /// that have none. Replies with the last rowid looked at, or `None`
    /// when there are no more.
    FillMissingText {
        after: i64,
        reply: oneshot::Sender<Result<Option<i64>>>,
    },
    /// Run `VACUUM` on the connection. Worker-thread-only; never call from
    /// inside another transaction.
    Vacuum(oneshot::Sender<Result<()>>),
    /// `PRAGMA wal_checkpoint(TRUNCATE)` only — flush the WAL into the main
    /// DB and truncate the WAL file. Cheap relative to `Vacuum` (no file
    /// rewrite); run every startup to bound the WAL even when nothing was
    /// pruned. See `cleanup_at_startup`.
    Checkpoint(oneshot::Sender<Result<()>>),
    /// Read `db_info.last_vacuum_date` (unix seconds), `None` if never
    /// stamped. Lets `cleanup_at_startup` throttle the full VACUUM.
    LastVacuumDate(oneshot::Sender<Result<Option<i64>>>),
    /// Read a generic `db_info` value by key. Account-level bookkeeping
    /// with no per-feed home; currently the Inoreader sync
    /// conditional-GET markers (`sync-cget-*` keys, delegate.rs).
    GetDbInfo {
        key: String,
        reply: oneshot::Sender<Result<Option<String>>>,
    },
    /// Upsert a generic `db_info` value by key. An empty value is the
    /// "absent" encoding for readers (matches LastVacuumDate's parse).
    SetDbInfo {
        key: String,
        value: String,
        reply: oneshot::Sender<Result<()>>,
    },
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SmartFeedCounts {
    pub today_unread: i64,
    pub all_unread: i64,
    pub starred_unread: i64,
}

/// Matches NNW's `Article.calculatedArticleID(feedID:uniqueID:)`:
/// `md5("{feed_id} {unique_id}")`. Stable across builds, unlike `DefaultHasher`.
pub fn article_id_for(feed_id: &str, unique_id: &str) -> String {
    let mut h = Md5::new();
    h.update(feed_id.as_bytes());
    h.update(b" ");
    h.update(unique_id.as_bytes());
    format!("{:x}", h.finalize())
}

fn parsed_to_article(p: ParsedItem, feed_id: &str) -> Article {
    // Truncate dates to second precision to match the DB's integer storage —
    // otherwise every refresh flags every article as "updated" on the round-trip.
    let trunc = |d: Option<chrono::DateTime<Utc>>| {
        d.and_then(|d| Utc.timestamp_opt(d.timestamp(), 0).single())
    };
    Article {
        article_id: article_id_for(feed_id, &p.id),
        feed_id: feed_id.to_string(),
        title: p.title,
        content_html: p.content_html,
        content_text: p.content_text,
        url: p.url,
        external_url: p.external_url,
        summary: p.summary,
        image_url: p.image_url,
        date_published: trunc(p.date_published),
        date_modified: trunc(p.date_modified),
        authors: p.authors,
        attachments: p.attachments,
    }
}

/// Insert-or-update for one article row, shared by every article write.
///
/// This must stay an `ON CONFLICT ... DO UPDATE` upsert and never become
/// `INSERT OR REPLACE`. REPLACE resolves the conflict by deleting the old
/// row without firing `articles_ad` (SQLite skips delete triggers for
/// REPLACE unless `recursive_triggers` is on), so the external-content
/// `search` index kept an entry for a rowid that no longer existed and
/// every later FTS5 query failed with "database disk image is malformed".
/// The upsert keeps the rowid and fires `articles_au`, which swaps the
/// index entry in place.
const ARTICLE_UPSERT_SQL: &str = "INSERT INTO articles (
        article_id, feed_id, title, content_html, content_text,
        url, external_url, summary, image_url, date_published, date_modified,
        authors, attachments
    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ON CONFLICT(article_id) DO UPDATE SET
        feed_id = excluded.feed_id,
        title = excluded.title,
        content_html = excluded.content_html,
        content_text = excluded.content_text,
        url = excluded.url,
        external_url = excluded.external_url,
        summary = excluded.summary,
        image_url = excluded.image_url,
        date_published = excluded.date_published,
        date_modified = excluded.date_modified,
        authors = excluded.authors,
        attachments = excluded.attachments";

/// Run `stmt`, a prepared [`ARTICLE_UPSERT_SQL`], for one article.
fn write_article(stmt: &mut rusqlite::Statement, a: &Article) -> Result<()> {
    fn json(value: &impl serde::Serialize) -> rusqlite::Result<String> {
        serde_json::to_string(value)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
    }
    stmt.execute(params![
        a.article_id,
        a.feed_id,
        a.title,
        a.content_html,
        a.content_text,
        a.url,
        a.external_url,
        a.summary,
        a.image_url,
        a.date_published.map(|d| d.timestamp()),
        a.date_modified.map(|d| d.timestamp()),
        json(&a.authors)?,
        json(&a.attachments)?,
    ])?;
    Ok(())
}

/// `db_info` key recording that the search index was rebuilt after the
/// `INSERT OR REPLACE` corruption fix. Databases written before it may hold
/// index entries for rows that no longer exist.
const SEARCH_REBUILT_KEY: &str = "search-index-rebuilt-v1";

pub(crate) fn setup_schema(conn: &Connection) -> Result<()> {
    register_functions(conn)?;
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA temp_store = MEMORY;
        -- v2.6.11: cap the file→RSS mmap. Pre-v2.6.11 we requested
        -- 30 GB (effectively 'map the whole DB + WAL') which made
        -- every page the refresher wrote to the WAL contribute
        -- directly to resident set size. With the WAL also uncapped
        -- (see `journal_size_limit` below) a 130-feed force-refresh
        -- cycle ballooned WAL to 149 MB and dragged ~150 MB into RSS
        -- per session via the mmap. 64 MB is plenty for SQLite's
        -- read-side optimizations on a database this size; the
        -- per-page page cache handles writes regardless.
        PRAGMA mmap_size = 67108864;
        -- v2.6.11: bound the WAL on disk + in mmap. SQLite's default
        -- behavior is to grow the WAL forever between full
        -- checkpoints (passive checkpoints sync but don't truncate).
        -- 64 MB cap means the periodic auto-checkpoint truncates the
        -- file once it crosses the threshold; the cap is far above
        -- our typical write-burst size (one refresh cycle = a few MB
        -- of WAL on a no-changes corpus, more during heavy ingest).
        PRAGMA journal_size_limit = 67108864;

        CREATE TABLE IF NOT EXISTS articles (
            article_id TEXT PRIMARY KEY,
            feed_id TEXT NOT NULL,
            title TEXT,
            content_html TEXT,
            content_text TEXT,
            url TEXT,
            external_url TEXT,
            summary TEXT,
            image_url TEXT,
            date_published INTEGER,
            date_modified INTEGER,
            authors JSON,
            attachments JSON
        );

        CREATE TABLE IF NOT EXISTS statuses (
            article_id TEXT PRIMARY KEY,
            read INTEGER NOT NULL DEFAULT 0,
            starred INTEGER NOT NULL DEFAULT 0,
            date_arrived INTEGER NOT NULL
        );

        -- Authors are in `articles.authors`. Only sync accounts ever filled
        -- these two tables as well, so searching them found nothing in a
        -- local account.
        DROP TRIGGER IF EXISTS articles_ad_lookup;
        DROP TABLE IF EXISTS authorsLookup;
        DROP TABLE IF EXISTS authors;

        -- v4.0.5 (NNW 19930aa3c): the Today queries (`fetch_today` /
        -- `smart_feed_counts`) OR two date windows across the articles ↔
        -- statuses join; before these indexes the planner full-scanned one
        -- side of the join on every Today click. Analog of upstream's
        -- `articles_feedID_datePublished_articleID` minus the feedID prefix
        -- (our Today queries are account-wide), plus the statuses twin
        -- upstream never needed (their fallback branch is gated on
        -- `datePublished is null` and stays seekable on the articles index
        -- alone; ours tests `date_arrived` as an independent window). The
        -- trailing `article_id` mirrors upstream's trailing `articleID`: it
        -- makes each index covering for the join key / the IN-subquery the
        -- rewritten WHERE feeds it.
        CREATE INDEX IF NOT EXISTS articles_date_published_idx
            ON articles (date_published, article_id);
        CREATE INDEX IF NOT EXISTS statuses_date_arrived_idx
            ON statuses (date_arrived, article_id);

        -- Every feed and folder view, every per-feed refresh and the
        -- unread-count round filter articles by feed_id, and without an
        -- index each one scanned the whole table (about 17 ms per feed at
        -- 100,000 articles, so ~17 s of database time for a 1,000-feed
        -- refresh). Analog of upstream's
        -- `articles_feedID_datePublished_articleID`.
        CREATE INDEX IF NOT EXISTS articles_feed_id_idx
            ON articles (feed_id, date_published, article_id);

        -- v4.6: All Unread, Starred and the Smart Feed badges filter
        -- statuses on `read = 0` / `starred = 1`, and without an index
        -- each one scanned every status row (30,000 for 30,000
        -- articles) to keep the 15% that are unread. Partial indexes
        -- hold only the matching rows, so those scans shrink to the
        -- unread (or starred) set; every write to a flag keeps them
        -- current. The queries must spell the filter literally
        -- (`s.read = 0`, `s.starred = 1`) for SQLite to pick them.
        CREATE INDEX IF NOT EXISTS statuses_unread_idx
            ON statuses (article_id) WHERE read = 0;
        CREATE INDEX IF NOT EXISTS statuses_starred_idx
            ON statuses (article_id) WHERE starred = 1;

        CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(
            article_id UNINDEXED,
            title,
            content_text,
            content='articles',
            content_rowid='rowid'
        );

        CREATE TRIGGER IF NOT EXISTS articles_ai AFTER INSERT ON articles BEGIN
            INSERT INTO search(rowid, article_id, title, content_text)
            VALUES (new.rowid, new.article_id, new.title, new.content_text);
        END;

        CREATE TRIGGER IF NOT EXISTS articles_ad AFTER DELETE ON articles BEGIN
            INSERT INTO search(search, rowid, article_id, title, content_text)
            VALUES ('delete', old.rowid, old.article_id, old.title, old.content_text);
        END;

        CREATE TRIGGER IF NOT EXISTS articles_au AFTER UPDATE ON articles BEGIN
            INSERT INTO search(search, rowid, article_id, title, content_text)
            VALUES ('delete', old.rowid, old.article_id, old.title, old.content_text);
            INSERT INTO search(rowid, article_id, title, content_text)
            VALUES (new.rowid, new.article_id, new.title, new.content_text);
        END;

        -- Per-database key/value metadata. Port of NNW `RSDatabaseInfoTable`
        -- (4c85c907f). Currently holds `last_vacuum_date` (unix seconds) so
        -- `cleanup_at_startup` can throttle the full VACUUM (see
        -- `last_vacuum_date` / `stamp_vacuum_date`).
        CREATE TABLE IF NOT EXISTS db_info (
            key TEXT PRIMARY KEY,
            value TEXT
        );
        ",
    )?;

    // Idempotent column-add for existing DBs. New DBs get the column via the
    // CREATE TABLE above; pre-existing ones need an ALTER. SQLite raises
    // "duplicate column" when the column is already present — swallow that
    // specific error and propagate anything else.
    if let Err(e) = conn.execute("ALTER TABLE articles ADD COLUMN attachments JSON", [])
        && !e.to_string().contains("duplicate column")
    {
        return Err(e.into());
    }

    // One-time repair of search indexes damaged by the old `INSERT OR
    // REPLACE` writes (see `ARTICLE_UPSERT_SQL`). `rebuild` regenerates the
    // external-content index from `articles`, dropping stale entries.
    if db_info_get(conn, SEARCH_REBUILT_KEY)?.is_none() {
        conn.execute("INSERT INTO search(search) VALUES ('rebuild')", [])?;
        db_info_set(conn, SEARCH_REBUILT_KEY, "1")?;
    }
    Ok(())
}

pub(crate) fn handle_op(conn: &mut Connection, op: ArticlesDbOp) {
    match op {
        ArticlesDbOp::UpsertSyncedArticles {
            articles,
            default_read,
            reply,
        } => {
            let res = upsert_synced_articles(conn, articles, default_read);
            let _ = reply.send(res);
        }
        ArticlesDbOp::DeleteNonDecimalArticles(feed_ids, tx) => {
            let res = delete_non_decimal_articles(conn, &feed_ids);
            let _ = tx.send(res);
        }
        ArticlesDbOp::DeleteStatuses(ids, tx) => {
            let res = delete_statuses(conn, &ids);
            let _ = tx.send(res);
        }
        ArticlesDbOp::UpsertStatuses(statuses, tx) => {
            let res = upsert_statuses(conn, statuses);
            let _ = tx.send(res);
        }
        ArticlesDbOp::Fetch {
            source,
            sort,
            limit,
            include_read,
            reply,
        } => {
            let _ = reply.send(fetch(conn, &source, sort, limit, include_read));
        }
        ArticlesDbOp::FetchUnreadIds {
            source,
            older_than,
            reply,
        } => {
            let _ = reply.send(fetch_unread_ids(conn, &source, older_than));
        }
        ArticlesDbOp::CountUnread(source, tx) => {
            let _ = tx.send(count_unread(conn, &source));
        }
        ArticlesDbOp::FetchByArticleId(article_id, tx) => {
            let res = fetch_by_article_id(conn, &article_id);
            let _ = tx.send(res);
        }
        ArticlesDbOp::FetchUnreadArticleIds(tx) => {
            let res = fetch_status_ids(conn, "read = 0");
            let _ = tx.send(res);
        }
        ArticlesDbOp::FetchStarredArticleIds(tx) => {
            let res = fetch_status_ids(conn, "starred = 1");
            let _ = tx.send(res);
        }
        ArticlesDbOp::UpdateStatusesRead(ids, read, tx) => {
            let res = update_statuses_column(conn, &ids, "read", read);
            let _ = tx.send(res);
        }
        ArticlesDbOp::UpdateStatusesStarred(ids, starred, tx) => {
            let res = update_statuses_column(conn, &ids, "starred", starred);
            let _ = tx.send(res);
        }
        ArticlesDbOp::FetchMissingArticleIds(tx) => {
            let res = fetch_missing_article_ids(conn);
            let _ = tx.send(res);
        }
        ArticlesDbOp::SearchWithSnippets(query, feed_filter, tx) => {
            let res = search_with_snippets(conn, &query, feed_filter.as_deref());
            let _ = tx.send(res);
        }
        ArticlesDbOp::FetchStatusesByIds(ids, tx) => {
            let res = fetch_statuses_by_ids(conn, &ids);
            let _ = tx.send(res);
        }
        ArticlesDbOp::UnreadCountsByFeed(tx) => {
            let res = unread_counts_by_feed(conn);
            let _ = tx.send(res);
        }
        ArticlesDbOp::UnreadCountsForFeeds(feed_ids, tx) => {
            let res = unread_counts_for_feeds(conn, &feed_ids);
            let _ = tx.send(res);
        }
        ArticlesDbOp::LatestArticleDatesByFeed(tx) => {
            let res = latest_article_dates_by_feed(conn);
            let _ = tx.send(res);
        }
        ArticlesDbOp::SmartFeedCounts(tx) => {
            let res = smart_feed_counts(conn);
            let _ = tx.send(res);
        }
        ArticlesDbOp::UpdateFeed {
            feed_id,
            items,
            delete_older,
            retention_days,
            reply,
        } => {
            let res = update_feed(conn, &feed_id, items, delete_older, retention_days);
            let _ = reply.send(res);
        }
        ArticlesDbOp::DeleteArticlesNotInFeeds(feed_ids, tx) => {
            let res = delete_articles_not_in_feeds(conn, &feed_ids);
            let _ = tx.send(res);
        }
        ArticlesDbOp::DeleteOldStatuses {
            retention_days,
            reply,
        } => {
            let res = delete_old_statuses(conn, retention_days);
            let _ = reply.send(res);
        }
        ArticlesDbOp::FillMissingText { after, reply } => {
            let _ = reply.send(fill_missing_text(conn, after));
        }
        ArticlesDbOp::Vacuum(tx) => {
            let res = vacuum(conn);
            let _ = tx.send(res);
        }
        ArticlesDbOp::Checkpoint(tx) => {
            let res = checkpoint(conn);
            let _ = tx.send(res);
        }
        ArticlesDbOp::LastVacuumDate(tx) => {
            let res = last_vacuum_date(conn);
            let _ = tx.send(res);
        }
        ArticlesDbOp::GetDbInfo { key, reply } => {
            let res = db_info_get(conn, &key);
            let _ = reply.send(res);
        }
        ArticlesDbOp::SetDbInfo { key, value, reply } => {
            let res = db_info_set(conn, &key, &value);
            let _ = reply.send(res);
        }
    }
}

fn upsert_synced_articles(
    conn: &mut Connection,
    articles: Vec<Article>,
    default_read: bool,
) -> Result<HashMap<String, usize>> {
    let now = Utc::now().timestamp();
    let mut per_feed_new: HashMap<String, usize> = HashMap::new();

    let tx = conn.transaction()?;
    {
        let mut exists_stmt = tx.prepare_cached("SELECT 1 FROM articles WHERE article_id = ?1")?;
        let mut article_stmt = tx.prepare_cached(ARTICLE_UPSERT_SQL)?;
        let mut status_stmt = tx.prepare_cached(
            "INSERT OR IGNORE INTO statuses (article_id, read, starred, date_arrived)
             VALUES (?1, ?2, 0, ?3)",
        )?;

        for mut article in articles {
            if !exists_stmt.exists([&article.article_id])? {
                *per_feed_new.entry(article.feed_id.clone()).or_default() += 1;
            }
            // The servers send only HTML. Without its plain text, search
            // and Smart Feeds saw nothing but the titles.
            if article.content_text.is_none() {
                article.content_text = plain_text(article.content_html.as_deref());
            }
            write_article(&mut article_stmt, &article)?;
            status_stmt.execute(params![article.article_id, default_read, now])?;
        }
    }
    tx.commit()?;
    Ok(per_feed_new)
}

/// The plain text of an HTML body, `None` if it has no text.
fn plain_text(html: Option<&str>) -> Option<String> {
    Some(strip_html_to_text(html?, MAX_CONTENT_TEXT_CHARS)).filter(|text| !text.is_empty())
}

/// See `ArticlesDbOp::FillMissingText`.
fn fill_missing_text(conn: &mut Connection, after: i64) -> Result<Option<i64>> {
    let tx = conn.transaction()?;
    let mut last = None;
    {
        let mut select = tx.prepare_cached(
            "SELECT rowid, content_html FROM articles
             WHERE rowid > ?1 AND content_text IS NULL AND content_html IS NOT NULL
             ORDER BY rowid LIMIT 200",
        )?;
        let mut update =
            tx.prepare_cached("UPDATE articles SET content_text = ?2 WHERE rowid = ?1")?;
        let mut rows = select.query([after])?;
        while let Some(row) = rows.next()? {
            let rowid: i64 = row.get(0)?;
            last = Some(rowid);
            if let Some(text) = plain_text(row.get_ref(1)?.as_str().ok()) {
                update.execute(params![rowid, text])?;
            }
        }
    }
    tx.commit()?;
    Ok(last)
}

/// See `ArticlesDbOp::DeleteNonDecimalArticles`. Sync-service ids are
/// signed decimal integers; the hashed ids are 32 hex digits.
fn delete_non_decimal_articles(conn: &mut Connection, feed_ids: &[String]) -> Result<usize> {
    if feed_ids.is_empty() {
        return Ok(0);
    }
    const CHUNK: usize = 500;
    let tx = conn.transaction()?;
    let mut removed = 0;
    for chunk in feed_ids.chunks(CHUNK) {
        let placeholders = placeholders(chunk.len());
        let sql = format!(
            "DELETE FROM articles
             WHERE (ltrim(article_id, '-') GLOB '*[^0-9]*' OR article_id = '')
               AND feed_id IN ({placeholders})
               AND article_id NOT IN (SELECT article_id FROM statuses WHERE starred = 1)"
        );
        removed += tx.execute(&sql, rusqlite::params_from_iter(chunk))?;
    }
    tx.execute(
        "DELETE FROM statuses
         WHERE (ltrim(article_id, '-') GLOB '*[^0-9]*' OR article_id = '')
           AND starred = 0
           AND article_id NOT IN (SELECT article_id FROM articles)",
        [],
    )?;
    tx.commit()?;
    Ok(removed)
}

fn delete_statuses(conn: &mut Connection, ids: &[String]) -> Result<usize> {
    if ids.is_empty() {
        return Ok(0);
    }
    const CHUNK: usize = 500;
    let tx = conn.transaction()?;
    let mut removed = 0;
    for chunk in ids.chunks(CHUNK) {
        let placeholders = placeholders(chunk.len());
        let sql = format!("DELETE FROM statuses WHERE article_id IN ({placeholders})");
        removed += tx.execute(&sql, rusqlite::params_from_iter(chunk))?;
    }
    tx.commit()?;
    Ok(removed)
}

fn upsert_statuses(conn: &mut Connection, statuses: Vec<ArticleStatus>) -> Result<()> {
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO statuses (article_id, read, starred, date_arrived) 
             VALUES (?, ?, ?, ?)
             ON CONFLICT(article_id) DO UPDATE SET 
             read=excluded.read, starred=excluded.starred",
        )?;

        for status in statuses {
            stmt.execute(params![
                status.article_id,
                status.read,
                status.starred,
                status.date_arrived.timestamp(),
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn row_to_article(row: &rusqlite::Row) -> rusqlite::Result<Article> {
    let authors_json: Option<String> = row.get("authors")?;
    let authors: Vec<Author> = if let Some(j) = authors_json {
        serde_json::from_str(&j).unwrap_or_default()
    } else {
        Vec::new()
    };
    // `attachments` was added after the initial schema so rows predating
    // the migration have it NULL. Treat that as an empty vec.
    let attachments_json: Option<String> = row.get("attachments").ok().flatten();
    let attachments: Vec<Attachment> = attachments_json
        .as_deref()
        .and_then(|j| serde_json::from_str(j).ok())
        .unwrap_or_default();

    Ok(Article {
        article_id: row.get("article_id")?,
        feed_id: row.get("feed_id")?,
        title: row.get("title")?,
        content_html: row.get("content_html")?,
        content_text: row.get("content_text")?,
        url: row.get("url")?,
        external_url: row.get("external_url")?,
        summary: row.get("summary")?,
        image_url: row.get("image_url")?,
        date_published: row
            .get::<_, Option<i64>>("date_published")?
            .and_then(|t| Utc.timestamp_opt(t, 0).single()),
        date_modified: row
            .get::<_, Option<i64>>("date_modified")?
            .and_then(|t| Utc.timestamp_opt(t, 0).single()),
        authors,
        attachments,
    })
}

/// Load whole articles by rowid, in the order given; a rowid with no row
/// (deleted between the two steps) is skipped.
///
/// v4.6: the timeline queries run in two steps. The first selects only
/// the rowids of the rows to show, ordered and capped; this loads those
/// rows. A single `SELECT * ... ORDER BY ... LIMIT` copied every
/// candidate row, body included, into SQLite's sorter before the cap
/// dropped most of them: opening a 30-feed folder sorted 3,000 bodies
/// (about 20 MB) to keep 1,000. Ordering rowids reads only the sort
/// columns, and the only bodies read are the ones returned. (Search
/// needs no second step: FTS5 ranks inside the index and stops at the
/// cap on its own.)
fn articles_by_rowid(conn: &Connection, rowids: &[i64]) -> Result<Vec<Article>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM articles WHERE rowid = ?1")?;
    let mut out = Vec::with_capacity(rowids.len());
    for rowid in rowids {
        if let Some(article) = stmt.query_row([rowid], row_to_article).optional()? {
            out.push(article);
        }
    }
    Ok(out)
}

/// The first column of every row `sql` returns, an articles rowid.
fn query_rowids<P: rusqlite::Params>(conn: &Connection, sql: &str, params: P) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(params, |row| row.get(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Both steps of a timeline fetch (see `articles_by_rowid`): `sql`
/// selects the ordered, capped rowids. One read transaction spans the
/// two, so a write committing in between can't change what they see.
fn fetch_ordered<P: rusqlite::Params>(
    conn: &mut Connection,
    sql: &str,
    params: P,
) -> Result<Vec<Article>> {
    let tx = conn.transaction()?;
    let rowids = query_rowids(&tx, sql, params)?;
    let articles = articles_by_rowid(&tx, &rowids)?;
    tx.commit()?;
    Ok(articles)
}

/// See `ArticlesDbOp::Fetch`.
fn fetch(
    conn: &mut Connection,
    source: &ArticleSource,
    sort: SortOrder,
    limit: i64,
    include_read: bool,
) -> Result<Vec<Article>> {
    let (from, values) = source.sql();
    let sql = format!(
        "SELECT a.rowid {from}{} {}{}",
        if include_read { "" } else { AND_UNREAD },
        sort.order_by_clause(),
        limit_clause(limit)
    );
    fetch_ordered(conn, &sql, rusqlite::params_from_iter(values))
}

/// See `ArticlesDbOp::FetchUnreadIds`.
fn fetch_unread_ids(
    conn: &mut Connection,
    source: &ArticleSource,
    older_than: Option<DateTime<Utc>>,
) -> Result<Vec<String>> {
    let (from, mut values) = source.sql();
    let mut sql = format!("SELECT a.article_id {from}{AND_UNREAD}");
    if let Some(date) = older_than {
        sql.push_str(" AND COALESCE(a.date_published, a.date_modified) < ?");
        values.push(date.timestamp().into());
    }
    let mut stmt = conn.prepare_cached(&sql)?;
    let ids = stmt.query_map(rusqlite::params_from_iter(values), |row| row.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// See `ArticlesDbOp::CountUnread`.
fn count_unread(conn: &Connection, source: &ArticleSource) -> Result<i64> {
    let (from, values) = source.sql();
    let mut stmt = conn.prepare_cached(&format!("SELECT COUNT(*) {from}{AND_UNREAD}"))?;
    Ok(stmt.query_row(rusqlite::params_from_iter(values), |row| row.get(0))?)
}

fn fetch_by_article_id(conn: &mut Connection, article_id: &str) -> Result<Option<Article>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM articles WHERE article_id = ?")?;
    let article = stmt.query_row([article_id], row_to_article).optional()?;
    Ok(article)
}

/// Collect every `article_id` whose status row matches `where_clause`.
/// `where_clause` is a fixed internal literal (`"read = 0"` / `"starred = 1"`),
/// never caller/feed input, so there is no injection surface.
fn fetch_status_ids(conn: &mut Connection, where_clause: &str) -> Result<HashSet<String>> {
    let sql = format!("SELECT article_id FROM statuses WHERE {}", where_clause);
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    let mut ids = HashSet::new();
    for row in rows {
        ids.insert(row?);
    }
    Ok(ids)
}

/// Set a boolean status `column` (`"read"` / `"starred"` — fixed internal
/// literals, no injection surface) on every id, creating missing status rows
/// on conflict so remote status reconciliation surfaces missing articles for
/// backfill (matching NNW `StatusesTable.mark`). When creating a brand-new row
/// for `starred`, `read` defaults to `1` so an older starred-and-read entry
/// does not flash as unread before its body is downloaded.
fn update_statuses_column(
    conn: &mut Connection,
    ids: &[String],
    column: &str,
    value: bool,
) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let now = Utc::now().timestamp();
    let val_int: i64 = if value { 1 } else { 0 };
    let (sql, read_default, starred_default) = match column {
        "read" => (
            "INSERT INTO statuses (article_id, read, starred, date_arrived)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(article_id) DO UPDATE SET read = excluded.read",
            val_int,
            0i64,
        ),
        "starred" => (
            "INSERT INTO statuses (article_id, read, starred, date_arrived)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(article_id) DO UPDATE SET starred = excluded.starred",
            1i64,
            val_int,
        ),
        _ => return Ok(()),
    };
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached(sql)?;
        for id in ids {
            stmt.execute(params![id, read_default, starred_default, now])?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn fetch_missing_article_ids(conn: &mut Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT article_id FROM statuses WHERE article_id NOT IN (SELECT article_id FROM articles)",
    )?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    let mut ids = Vec::new();
    for row in rows {
        ids.push(row?);
    }
    Ok(ids)
}

/// Unix seconds for **local midnight today**, expressed in UTC. The
/// only correct way to ask "is this UTC-stored timestamp on the user's
/// local 'today'?" — naïvely calling `.and_utc()` on a local naïve
/// date gives midnight-UTC instead of midnight-local-converted-to-UTC,
/// which skews the boundary by the local offset (4 h on EDT, 5 h on
/// EST, etc.). Pre-v2.6.1 `smart_feed_counts` had that bug while
/// `fetch_today` was correct, so the Today badge count and the
/// fetch-on-click list disagreed by exactly the local offset's worth
/// of articles arriving in the boundary hours. Funneling both through
/// this helper prevents the drift.
///
/// Returns 0 if the local TZ DB lookup fails (DST gap on midnight,
/// extremely unlikely; standard transitions happen at 02:00 local).
fn local_midnight_utc_seconds() -> i64 {
    use chrono::TimeZone;
    let local_today = chrono::Local::now().date_naive();
    let Some(local_midnight) = local_today.and_hms_opt(0, 0, 0) else {
        return 0;
    };
    match chrono::Local.from_local_datetime(&local_midnight) {
        chrono::LocalResult::Single(dt) => dt.with_timezone(&chrono::Utc).timestamp(),
        // Ambiguous: pick the earlier instance — DST fall-back at
        // midnight is vanishingly rare but let the boundary be
        // permissive in that case rather than dropping articles.
        chrono::LocalResult::Ambiguous(early, _) => early.with_timezone(&chrono::Utc).timestamp(),
        // Gap: spring-forward at midnight isn't a real-world scenario
        // (transitions happen at 02:00) but guard anyway.
        chrono::LocalResult::None => 0,
    }
}

/// What "Today" shows and counts ([`ArticleSource::Today`]). An article is "today" when EITHER its arrival OR
/// its publication timestamp falls on/after the local-midnight cutoff —
/// a wider union than NNW's `datePublished > ? or (datePublished is
/// null and dateArrived > ?)` fallback shape; that divergence predates
/// this port and the rewrite preserves it exactly.
///
/// NNW `19930aa3c` duplicated the `feedID in (...)` test into both
/// branches of the date OR so SQLite's multi-index OR seeks
/// `articles_feedID_datePublished_articleID` per branch instead of
/// scanning every article in the feeds. Our OR spans two tables, so a
/// plain textual duplication would still cross tables and scan; the
/// branch constraint rides the join key instead, as an `IN (subquery)`:
/// the arrival branch seeks `statuses_date_arrived_idx` inside the
/// subquery, the publication branch seeks `articles_date_published_idx`
/// directly (EXPLAIN QUERY PLAN: MULTI-INDEX OR with a SEARCH per
/// branch). `statuses.article_id` is the PK and the join is INNER, so
/// `a.article_id IN (today's arrivals)` is exactly `s.date_arrived >=
/// ?` on the joined row — same rows, seeks instead of scans.
const TODAY_FILTER: &str = "a.article_id IN (SELECT article_id FROM statuses WHERE date_arrived >= ?) \
     OR a.date_published >= ?";

/// Search + FTS5 `snippet()` fragment, best 1,000 matches (the timeline's
/// own cap, `TIMELINE_FETCH_LIMIT`). Unlimited, the first typed letter
/// (a prefix query) loaded nearly every article, bodies included.
/// Optional `feed_filter` restricts matches to a single feed (used by the
/// "this feed" scope toggle in the UI).
///
/// Column index `-1` lets FTS5 pick the best-matching column (title or body);
/// empty start/end markers mean the snippet is plain text suitable for a
/// GtkLabel. The 10-token window is the NNW-ish default.
fn search_with_snippets(
    conn: &mut Connection,
    query: &str,
    feed_filter: Option<&str>,
) -> Result<Vec<(Article, String)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT a.*, snippet(search, -1, '', '', '…', 10) AS snip
         FROM search
         INNER JOIN articles a ON a.rowid = search.rowid
         WHERE search MATCH ?1 AND (?2 IS NULL OR a.feed_id = ?2)
         ORDER BY rank
         LIMIT 1000",
    )?;
    let hits = stmt.query_map(params![query, feed_filter], |row| {
        Ok((row_to_article(row)?, row.get("snip")?))
    })?;
    Ok(hits.collect::<rusqlite::Result<_>>()?)
}

fn fetch_statuses_by_ids(
    conn: &mut Connection,
    ids: &[String],
) -> Result<HashMap<String, (bool, bool)>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    // Chunk the IN-list to stay well under SQLite's 999-parameter default.
    const CHUNK: usize = 500;
    let mut out = HashMap::with_capacity(ids.len());
    for chunk in ids.chunks(CHUNK) {
        let placeholders = placeholders(chunk.len());
        let sql = format!(
            "SELECT article_id, read, starred FROM statuses WHERE article_id IN ({})",
            placeholders
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(chunk), |row| {
            let id: String = row.get(0)?;
            let read: i64 = row.get(1)?;
            let starred: i64 = row.get(2)?;
            Ok((id, (read != 0, starred != 0)))
        })?;
        for row in rows {
            let (id, v) = row?;
            out.insert(id, v);
        }
    }
    Ok(out)
}

/// The counts of [`unread_counts_by_feed`] for just these feeds, one at a
/// time so that each is a seek on `articles_feed_id_idx`.
fn unread_counts_for_feeds(
    conn: &mut Connection,
    feed_ids: &[String],
) -> Result<HashMap<String, i64>> {
    let mut out = HashMap::new();
    for feed_id in feed_ids {
        let count = count_unread(conn, &ArticleSource::Feed(feed_id.clone()))?;
        if count > 0 {
            out.insert(feed_id.clone(), count);
        }
    }
    Ok(out)
}

/// Per-feed unread totals for the sidebar. Articles without a `statuses`
/// row are treated as unread (NNW semantics: a missing status implies the
/// article was just inserted and hasn't been seen yet) — the LEFT JOIN +
/// COALESCE handles that without a separate insert path.
fn unread_counts_by_feed(conn: &mut Connection) -> Result<HashMap<String, i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT a.feed_id, COUNT(*)
         FROM articles a
         LEFT JOIN statuses s ON a.article_id = s.article_id
         WHERE COALESCE(s.read, 0) = 0
         GROUP BY a.feed_id",
    )?;
    let rows = stmt.query_map([], |row| {
        let feed_id: String = row.get(0)?;
        let count: i64 = row.get(1)?;
        Ok((feed_id, count))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (feed_id, count) = row?;
        if count > 0 {
            out.insert(feed_id, count);
        }
    }
    Ok(out)
}

/// Port of NNW `ArticlesTable.fetchLastUpdateDates`: each feed's newest
/// article by `MAX(COALESCE(datePublished, dateModified, dateArrived))`.
fn latest_article_dates_by_feed(conn: &mut Connection) -> Result<HashMap<String, DateTime<Utc>>> {
    let mut stmt = conn.prepare_cached(
        "SELECT a.feed_id, MAX(COALESCE(a.date_published, a.date_modified, s.date_arrived))
         FROM articles a
         LEFT JOIN statuses s ON a.article_id = s.article_id
         GROUP BY a.feed_id",
    )?;
    let rows = stmt.query_map([], |row| {
        let feed_id: String = row.get(0)?;
        let latest: Option<i64> = row.get(1)?;
        Ok((feed_id, latest))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (feed_id, latest) = row?;
        if let Some(date) = latest.and_then(|t| Utc.timestamp_opt(t, 0).single()) {
            out.insert(feed_id, date);
        }
    }
    Ok(out)
}

/// The badges of the three built-in Smart Feeds: the unread articles in
/// each, so that a badge always agrees with the list it opens. (Starred
/// counts starred and unread, NNW `BuiltinSmartFeed.unreadCount`.) A status
/// whose article is gone doesn't count.
fn smart_feed_counts(conn: &mut Connection) -> Result<SmartFeedCounts> {
    Ok(SmartFeedCounts {
        today_unread: count_unread(conn, &ArticleSource::Today)?,
        all_unread: count_unread(conn, &ArticleSource::Unread)?,
        starred_unread: count_unread(conn, &ArticleSource::Starred)?,
    })
}

/// Port of NNW `ArticlesTable.update(parsedItems, feedID, deleteOlder, ...)`.
///
/// Pipeline:
/// 1. Map parsed items to `Article`s (computes MD5 article_id from feed_id + unique_id).
/// 2. Fetch the stored copies of the incoming articles.
/// 3. New = incoming not in DB. Updated = incoming present but content differs.
/// 4. If `delete_older`: delete existing articles that are (!starred, date_arrived < retention_days, no longer in feed).
/// 5. Ensure a `statuses` row for every new article. Stale items (>6 months old) default to `read=1`.
/// 6. Emit `ArticleChanges` for the UI.
fn update_feed(
    conn: &mut Connection,
    feed_id: &str,
    items: Vec<ParsedItem>,
    delete_older: bool,
    retention_days: i64,
) -> Result<ArticleChanges> {
    if items.is_empty() {
        return Ok(ArticleChanges::default());
    }

    // 1. Map to Articles, in the feed's order. An id that comes twice
    //    keeps the last item, as in upstream's dictionary.
    let mut incoming: Vec<Article> = Vec::with_capacity(items.len());
    let mut positions: HashMap<String, usize> = HashMap::with_capacity(items.len());
    for item in items {
        let article = parsed_to_article(item, feed_id);
        match positions.get(&article.article_id) {
            Some(&at) => incoming[at] = article,
            None => {
                positions.insert(article.article_id.clone(), incoming.len());
                incoming.push(article);
            }
        }
    }

    // 2. The stored copies of the incoming articles, to diff against.
    //    v4.6: only these rows are read in full. Reading every article
    //    the feed has ever kept, bodies included, made each refresh of
    //    a feed that keeps its archive load all of it to compare a few
    //    dozen items.
    let existing: HashMap<String, Article> = {
        let ids: Vec<&String> = positions.keys().collect();
        let mut map = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(500) {
            let placeholders = placeholders(chunk.len());
            let sql = format!(
                "SELECT * FROM articles WHERE feed_id = ? AND article_id IN ({placeholders})"
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let mut params: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
            params.push(&feed_id);
            params.extend(chunk.iter().map(|id| *id as &dyn rusqlite::ToSql));
            let rows = stmt.query_map(rusqlite::params_from_iter(params), row_to_article)?;
            for row in rows {
                let a = row?;
                map.insert(a.article_id.clone(), a);
            }
        }
        map
    };

    // 3. Diff.
    let mut new_articles: Vec<Article> = Vec::new();
    let mut updated_articles: Vec<Article> = Vec::new();
    for article in incoming {
        match existing.get(&article.article_id) {
            None => new_articles.push(article),
            Some(stored) if *stored != article => updated_articles.push(article),
            _ => {}
        }
    }

    // 4. Determine deletes (only if delete_older=true, NNW's feedBased retention).
    //    The feed's other articles come from one query over the feed
    //    index and the status table, ids and flags only. An article
    //    without a status row stays, as before.
    let mut deleted_ids: HashSet<String> = HashSet::new();
    if delete_older {
        let retention_cutoff = Utc::now() - Duration::days(retention_days);
        let mut stmt = conn.prepare_cached(
            "SELECT a.article_id, s.starred, s.date_arrived
             FROM articles a
             LEFT JOIN statuses s ON s.article_id = a.article_id
             WHERE a.feed_id = ?1",
        )?;
        let rows = stmt.query_map([feed_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<i64>>(2)?,
            ))
        })?;
        for row in rows {
            let (id, starred, date_arrived) = row?;
            if positions.contains_key(&id) {
                continue;
            }
            if let (Some(0), Some(date_arrived)) = (starred, date_arrived)
                && Utc
                    .timestamp_opt(date_arrived, 0)
                    .single()
                    .map(|t| t < retention_cutoff)
                    .unwrap_or(true)
            {
                deleted_ids.insert(id);
            }
        }
    }

    // 5. Write everything in a single transaction.
    let tx = conn.transaction()?;
    {
        let stale_cutoff = Utc::now() - Duration::days(STALE_INTERVAL_DAYS);
        let now = Utc::now();

        let mut article_stmt = tx.prepare_cached(ARTICLE_UPSERT_SQL)?;
        let mut status_stmt = tx.prepare_cached(
            "INSERT INTO statuses (article_id, read, starred, date_arrived)
             VALUES (?, ?, 0, ?)
             ON CONFLICT(article_id) DO NOTHING",
        )?;
        let mut delete_stmt = tx.prepare_cached("DELETE FROM articles WHERE article_id = ?")?;

        // The feed's first item last, so that it gets the highest rowid:
        // that is what orders articles without a date, newest first.
        for article in new_articles.iter().rev().chain(&updated_articles) {
            write_article(&mut article_stmt, article)?;
        }

        for a in &new_articles {
            let is_stale = a.date_published.map(|d| d < stale_cutoff).unwrap_or(false);
            status_stmt.execute(params![
                a.article_id,
                if is_stale { 1 } else { 0 },
                now.timestamp(),
            ])?;
        }

        for id in &deleted_ids {
            delete_stmt.execute([id])?;
        }
    }
    tx.commit()?;

    Ok(ArticleChanges {
        new_articles,
        updated_articles,
        deleted_article_ids: deleted_ids,
    })
}

/// Port of NNW `ArticlesTable.deleteArticlesNotInSubscribedToFeedIDs`.
/// Empty input is a no-op (NNW: `if feedIDs.isEmpty { return }`) so a
/// transient OPML-load failure can't blow away the user's article history.
/// The `articles_ad` trigger takes the rows out of the search index.
fn delete_articles_not_in_feeds(conn: &mut Connection, feed_ids: &[String]) -> Result<usize> {
    if feed_ids.is_empty() {
        return Ok(0);
    }
    let count = conn.execute(
        &delete_not_in_feeds_sql(feed_ids.len()),
        rusqlite::params_from_iter(feed_ids),
    )?;
    Ok(count)
}

/// v4.6: the rows to delete are found on the feed index, not by scanning
/// the table. A plain `DELETE ... WHERE feed_id NOT IN` read every
/// article row at each launch (the whole database, 275 MB for 30,000
/// articles) to look at one column, and left it all in memory.
fn delete_not_in_feeds_sql(feeds: usize) -> String {
    let placeholders = placeholders(feeds);
    format!(
        "DELETE FROM articles WHERE rowid IN \
         (SELECT rowid FROM articles WHERE feed_id NOT IN ({placeholders}))"
    )
}

/// Port of NNW `ArticlesTable.deleteOldStatuses` (`feedBased` branch):
///   `DELETE FROM statuses WHERE date_arrived < ? AND starred = 0
///    AND article_id NOT IN (SELECT article_id FROM articles)`
/// Status rows are intentionally retained when the article still exists
/// (so read/starred state survives idempotent feed reloads); this only
/// reaps the long tail of orphaned status rows after retention has
/// removed the underlying article.
fn delete_old_statuses(conn: &mut Connection, retention_days: i64) -> Result<usize> {
    let cutoff = (Utc::now() - Duration::days(retention_days)).timestamp();
    let count = conn.execute(
        "DELETE FROM statuses
         WHERE date_arrived < ?
           AND starred = 0
           AND article_id NOT IN (SELECT article_id FROM articles)",
        params![cutoff],
    )?;
    Ok(count)
}

/// `VACUUM` reclaims unused pages and rebuilds the file. Must run outside
/// any open transaction; the worker thread serializes ops so that holds
/// naturally. Cheap on small DBs, expensive after a large prune — fire
/// once per startup to amortize.
///
/// **v2.6.11**: also runs `PRAGMA wal_checkpoint(TRUNCATE)` first to
/// reclaim any WAL pages a prior session left lying around. Without
/// this, an existing 149-MB WAL (the diagnostic value that surfaced
/// the issue) sticks around even after the new `journal_size_limit`
/// would prevent fresh growth — SQLite truncates only at the next
/// checkpoint that crosses the limit.
fn vacuum(conn: &mut Connection) -> Result<()> {
    // PRAGMA returns rows; query_row would error on no-result, but
    // execute_batch tolerates the result set being discarded. The
    // checkpoint runs serially relative to other DB ops because the
    // worker holds the only connection.
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    conn.execute_batch("VACUUM")?;
    stamp_vacuum_date(conn)?;
    Ok(())
}

/// Record now (unix seconds) as `db_info.last_vacuum_date`. Read back by
/// `last_vacuum_date` to gate the 13-day VACUUM throttle in
/// `cleanup_at_startup`.
fn stamp_vacuum_date(conn: &Connection) -> Result<()> {
    conn.execute(
        "INSERT INTO db_info (key, value) VALUES ('last_vacuum_date', ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![Utc::now().timestamp().to_string()],
    )?;
    Ok(())
}

/// Read `db_info.last_vacuum_date` as unix seconds. `None` when the row is
/// absent (DB created before this table existed, or never vacuumed) or the
/// stored value isn't a valid integer.
fn last_vacuum_date(conn: &Connection) -> Result<Option<i64>> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM db_info WHERE key = 'last_vacuum_date'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value.and_then(|v| v.parse::<i64>().ok()))
}

/// Read a generic `db_info` value. `None` when the row is absent.
pub(crate) fn db_info_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM db_info WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value)
}

/// Upsert a generic `db_info` value.
pub(crate) fn db_info_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO db_info (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// `PRAGMA wal_checkpoint(TRUNCATE)` without the `VACUUM`. Flushes the WAL
/// into the main database and truncates the WAL file. Run every startup so
/// the WAL stays bounded even on launches that prune nothing (the full
/// `VACUUM` is gated on prune activity in `cleanup_at_startup`).
fn checkpoint(conn: &mut Connection) -> Result<()> {
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_memory() -> Connection {
        let conn = Connection::open_in_memory().expect("open in-memory");
        setup_schema(&conn).expect("schema");
        conn
    }

    fn fetch_by_feed(
        conn: &mut Connection,
        feed_id: &str,
        sort: SortOrder,
        limit: i64,
        include_read: bool,
    ) -> Result<Vec<Article>> {
        let source = ArticleSource::Feed(feed_id.to_string());
        fetch(conn, &source, sort, limit, include_read)
    }

    fn fetch_by_feeds(
        conn: &mut Connection,
        feed_ids: &[String],
        sort: SortOrder,
        limit: i64,
    ) -> Result<Vec<Article>> {
        let source = ArticleSource::Feeds(feed_ids.to_vec());
        fetch(conn, &source, sort, limit, true)
    }

    fn fetch_unread(conn: &mut Connection, sort: SortOrder, limit: i64) -> Result<Vec<Article>> {
        fetch(conn, &ArticleSource::Unread, sort, limit, true)
    }

    fn fetch_starred(conn: &mut Connection, sort: SortOrder, limit: i64) -> Result<Vec<Article>> {
        fetch(conn, &ArticleSource::Starred, sort, limit, true)
    }

    fn fetch_today(conn: &mut Connection, sort: SortOrder, limit: i64) -> Result<Vec<Article>> {
        fetch(conn, &ArticleSource::Today, sort, limit, true)
    }

    fn search(conn: &mut Connection, query: &str) -> Result<Vec<Article>> {
        let hits = search_with_snippets(conn, query, None)?;
        Ok(hits.into_iter().map(|(article, _)| article).collect())
    }

    /// Articles alone, without status rows.
    fn insert_articles(conn: &Connection, articles: Vec<Article>) {
        let mut stmt = conn.prepare(ARTICLE_UPSERT_SQL).unwrap();
        for article in &articles {
            write_article(&mut stmt, article).unwrap();
        }
    }

    /// `local_midnight_utc_seconds()` must agree with a manual
    /// `Local::now()` → midnight → to_utc round-trip. The pre-v2.6.1
    /// `smart_feed_counts` had `.and_utc()` here which silently used
    /// midnight-UTC instead of midnight-local-converted-to-UTC; this
    /// test locks the helper to the correct semantic so a regression
    /// would fail loudly.
    #[test]
    fn local_midnight_helper_matches_explicit_local_midnight() {
        use chrono::{Local, NaiveDate, TimeZone};
        let helper = local_midnight_utc_seconds();
        let today_local: NaiveDate = Local::now().date_naive();
        let expected = match Local.from_local_datetime(
            &today_local
                .and_hms_opt(0, 0, 0)
                .expect("midnight is always representable"),
        ) {
            chrono::LocalResult::Single(dt) => dt.with_timezone(&chrono::Utc).timestamp(),
            chrono::LocalResult::Ambiguous(early, _) => {
                early.with_timezone(&chrono::Utc).timestamp()
            }
            chrono::LocalResult::None => 0,
        };
        assert_eq!(helper, expected);

        // Sanity: the helper's value matches the local clock — at any
        // moment of the day, the local clock should be on or after
        // local midnight, so `Local::now().timestamp() >= helper`.
        assert!(Local::now().timestamp() >= helper);
    }

    fn item(id: &str, title: &str, body: &str) -> ParsedItem {
        ParsedItem {
            id: id.to_string(),
            title: Some(title.to_string()),
            content_html: Some(body.to_string()),
            content_text: None,
            url: None,
            external_url: None,
            summary: None,
            image_url: None,
            date_published: Some(Utc::now()),
            date_modified: None,
            authors: Vec::new(),
            attachments: Vec::new(),
        }
    }

    #[test]
    fn article_id_is_md5_of_feed_and_unique() {
        // Regression test: the synthetic ID must be stable across builds.
        let a = article_id_for("https://example.com/feed", "guid-1");
        let b = article_id_for("https://example.com/feed", "guid-1");
        assert_eq!(a, b);
        assert_eq!(a.len(), 32);
    }

    /// The generic `db_info` accessor the Inoreader sync conditional-GET
    /// markers ride on: set-then-get round-trips, a missing key reads as
    /// `None`, and an upsert overwrites.
    #[test]
    fn db_info_get_set_round_trip() {
        let conn = in_memory();
        assert_eq!(db_info_get(&conn, "sync-cget-tags-etag").unwrap(), None);
        db_info_set(&conn, "sync-cget-tags-etag", "\"abc\"").unwrap();
        assert_eq!(
            db_info_get(&conn, "sync-cget-tags-etag").unwrap(),
            Some("\"abc\"".to_string())
        );
        db_info_set(&conn, "sync-cget-tags-etag", "\"def\"").unwrap();
        assert_eq!(
            db_info_get(&conn, "sync-cget-tags-etag").unwrap(),
            Some("\"def\"".to_string())
        );
        // Distinct keys don't interfere (each list carries its own pair).
        assert_eq!(
            db_info_get(&conn, "sync-cget-tags-last-modified").unwrap(),
            None
        );
    }

    /// v2.6.2 regression: orphan status rows (status row exists, no
    /// matching article) must NOT count toward the All Unread / Starred
    /// smart-feed badges. Pre-v2.6.2 the bare `COUNT(*) FROM statuses`
    /// included them, so "Mark All as Read" left the All Unread badge
    /// stuck at 1 because the orphan was unmarkable from the visible
    /// timeline.
    #[test]
    fn latest_article_dates_take_each_feeds_newest() {
        let mut conn = in_memory();
        let insert = |conn: &Connection, id: &str, feed: &str, published: Option<i64>| {
            conn.execute(
                "INSERT INTO articles (article_id, feed_id, date_published) VALUES (?, ?, ?)",
                params![id, feed, published],
            )
            .expect("insert article");
            conn.execute(
                "INSERT INTO statuses (article_id, read, starred, date_arrived) VALUES (?, 0, 0, ?)",
                params![id, 500],
            )
            .expect("insert status");
        };
        insert(&conn, "a1", "feed-a", Some(100));
        insert(&conn, "a2", "feed-a", Some(300));
        insert(&conn, "b1", "feed-b", None);
        let dates = latest_article_dates_by_feed(&mut conn).expect("query");
        assert_eq!(dates["feed-a"].timestamp(), 300);
        // No published or modified date: falls back to the arrival date.
        assert_eq!(dates["feed-b"].timestamp(), 500);
        assert!(!dates.contains_key("feed-c"));
    }

    #[test]
    fn smart_feed_counts_excludes_orphan_statuses() {
        let mut conn = in_memory();

        // One real article + status (read=0).
        let feed_id = "https://example.com/feed";
        update_feed(
            &mut conn,
            feed_id,
            vec![item("guid-1", "Real article", "real body")],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .expect("update_feed");

        // Orphan status: a status row whose article was deleted (mirrors
        // what happens when a feed is removed but the status outlives
        // the article via the `articles_ad_lookup` cascade-skip).
        conn.execute(
            "INSERT INTO statuses (article_id, read, starred, date_arrived) VALUES (?, 0, 0, ?)",
            params![
                "orphan-status-id-with-no-matching-article",
                Utc::now().timestamp(),
            ],
        )
        .expect("insert orphan status");

        // Sanity: bare statuses count includes the orphan…
        let bare: i64 = conn
            .query_row("SELECT COUNT(*) FROM statuses WHERE read = 0", [], |r| {
                r.get(0)
            })
            .expect("bare count");
        assert_eq!(
            bare, 2,
            "raw statuses table has 2 unread rows (real + orphan)"
        );

        // …but the smart-feed count doesn't.
        let counts = smart_feed_counts(&mut conn).expect("smart_feed_counts");
        assert_eq!(
            counts.all_unread, 1,
            "all_unread must INNER JOIN articles to exclude orphans"
        );

        // Also covers `starred_unread`: orphan with starred=1 must
        // similarly not count.
        conn.execute(
            "INSERT INTO statuses (article_id, read, starred, date_arrived) VALUES (?, 0, 1, ?)",
            params![
                "orphan-starred-id-with-no-matching-article",
                Utc::now().timestamp(),
            ],
        )
        .expect("insert orphan starred status");
        let counts = smart_feed_counts(&mut conn).expect("smart_feed_counts re-run");
        assert_eq!(
            counts.starred_unread, 0,
            "starred_unread must INNER JOIN articles too"
        );
    }

    /// Port of NNW `19930aa3c`'s `TodayQueriesTests` (v4.0.5): the
    /// per-branch index-seek rewrite of the Today window must select
    /// exactly the same rows as the old single-OR form. An article is
    /// "today" when EITHER its arrival OR its publication timestamp is
    /// on/after local midnight; `date_published` is NULL for some feeds,
    /// which must neither match the publication branch nor block the
    /// arrival branch; an article qualifying through BOTH branches
    /// counts once. 25 h ago is always before today's local midnight,
    /// and `Utc::now()` is always on/after it, so the window boundaries
    /// are deterministic regardless of when the test runs.
    #[test]
    fn today_queries_select_the_union_window_without_double_counting() {
        let mut conn = in_memory();
        let feed_id = "https://example.com/feed";
        let now = Utc::now();
        let before_window = now - Duration::hours(25);

        // Four boundary articles (upstream's per-feed trio plus the
        // always-excluded one):
        // - "arrived-only": NULL date_published, arrived now.
        // - "published-only": published now, arrived 25 h ago.
        // - "both-windows": published now, arrived now.
        // - "neither-window": published 25 h ago, arrived 25 h ago.
        let mut arrived_only = item("arrived-only", "Arrived only", "body");
        arrived_only.date_published = None;
        let mut published_only = item("published-only", "Published only", "body");
        published_only.date_published = Some(now);
        let mut both_windows = item("both-windows", "Both windows", "body");
        both_windows.date_published = Some(now);
        let mut neither = item("neither-window", "Neither window", "body");
        neither.date_published = Some(before_window);

        update_feed(
            &mut conn,
            feed_id,
            vec![arrived_only, published_only, both_windows, neither],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .expect("update_feed");

        // Backdate the arrivals of "published-only" and "neither-window"
        // (update_feed stamps insert time, which is inside the window).
        for unique_id in ["published-only", "neither-window"] {
            conn.execute(
                "UPDATE statuses SET date_arrived = ? WHERE article_id = ?",
                params![
                    before_window.timestamp(),
                    article_id_for(feed_id, unique_id)
                ],
            )
            .expect("backdate arrival");
        }

        let titles = |articles: &[Article]| {
            let mut t: Vec<String> = articles
                .iter()
                .map(|a| a.title.clone().unwrap_or_default())
                .collect();
            t.sort();
            t
        };

        // The fetch returns exactly the three in-window articles (the
        // NULL-published one arrives via the arrival branch; "both-windows"
        // appears once despite matching both branches).
        let today = fetch_today(&mut conn, SortOrder::default(), 0).expect("fetch_today");
        assert_eq!(
            titles(&today),
            vec![
                "Arrived only".to_string(),
                "Both windows".to_string(),
                "Published only".to_string()
            ]
        );

        // All four are unread right after ingest, so the Today badge
        // counts the same three (no OR double-count in the COUNT form).
        let counts = smart_feed_counts(&mut conn).expect("smart_feed_counts");
        assert_eq!(counts.today_unread, 3);
        assert_eq!(counts.all_unread, 4);

        // Marking the publication-branch-only article read drops the
        // Today badge without touching the fetch window.
        conn.execute(
            "UPDATE statuses SET read = 1 WHERE article_id = ?",
            params![article_id_for(feed_id, "published-only")],
        )
        .expect("mark read");
        let counts = smart_feed_counts(&mut conn).expect("smart_feed_counts re-run");
        assert_eq!(counts.today_unread, 2);
        assert_eq!(counts.all_unread, 3);

        // LIMIT applies after the window filter (upstream's
        // todayArticlesWithLimit): fewer rows, all still in-window.
        let limited = fetch_today(&mut conn, SortOrder::default(), 2).expect("fetch_today limit");
        assert_eq!(limited.len(), 2);
        let window: std::collections::HashSet<&str> =
            ["Arrived only", "Both windows", "Published only"]
                .into_iter()
                .collect();
        assert!(
            limited
                .iter()
                .all(|a| window.contains(a.title.as_deref().unwrap_or_default()))
        );
    }

    /// v4.0.5: the Today-window indexes (`articles_date_published_idx`,
    /// `statuses_date_arrived_idx`) are created by the schema init and
    /// re-running the init on an existing DB is a no-op, not an error —
    /// the additive-migration contract every `CREATE INDEX IF NOT
    /// EXISTS` in `setup_schema` carries.
    #[test]
    fn schema_init_creates_today_window_indexes_idempotently() {
        let conn = Connection::open_in_memory().expect("open in-memory");
        setup_schema(&conn).expect("initial schema");
        let index_count = |conn: &Connection| -> i64 {
            conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN \
                 ('articles_date_published_idx', 'statuses_date_arrived_idx')",
                [],
                |r| r.get(0),
            )
            .expect("count indexes")
        };
        assert_eq!(index_count(&conn), 2, "both Today-window indexes exist");
        setup_schema(&conn).expect("re-run schema on existing DB");
        assert_eq!(
            index_count(&conn),
            2,
            "re-running the init must not duplicate or fail"
        );
    }

    /// The timeline row cap: `limit > 0` returns the newest `limit`
    /// articles, `limit == 0` (the mark-read callers) returns every
    /// row. The folder aggregate caps after the merge, so the global
    /// newest-N wins, not per-feed newest-N.
    #[test]
    fn timeline_fetches_honour_the_row_cap() {
        let mut conn = in_memory();
        let feed_a = "https://example.com/a";
        let feed_b = "https://example.com/b";
        // Distinct publish dates so newest-first order is unambiguous.
        let mins_ago = |m: i64| Some(Utc::now() - chrono::Duration::minutes(m));
        let mk = |id: &str, title: &str, m: i64| {
            let mut it = item(id, title, "body");
            it.date_published = mins_ago(m);
            it
        };
        update_feed(
            &mut conn,
            feed_a,
            vec![mk("a1", "A1", 30), mk("a2", "A2", 20), mk("a3", "A3", 10)],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();
        update_feed(
            &mut conn,
            feed_b,
            vec![mk("b1", "B1", 5), mk("b2", "B2", 2)],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        // Single feed: cap to the 2 newest; 0 means everything.
        let all = fetch_by_feed(&mut conn, feed_a, SortOrder::NewestFirst, 0, true).unwrap();
        assert_eq!(all.len(), 3);
        let capped = fetch_by_feed(&mut conn, feed_a, SortOrder::NewestFirst, 2, true).unwrap();
        assert_eq!(capped.len(), 2);
        assert_eq!(capped[0].title.as_deref(), Some("A3"));

        // Folder aggregate: 5 rows across two feeds, cap 3 applies to
        // the merged result.
        let ids = vec![feed_a.to_string(), feed_b.to_string()];
        let merged = fetch_by_feeds(&mut conn, &ids, SortOrder::NewestFirst, 0).unwrap();
        assert_eq!(merged.len(), 5);
        let capped_merge = fetch_by_feeds(&mut conn, &ids, SortOrder::NewestFirst, 3).unwrap();
        assert_eq!(capped_merge.len(), 3);
        assert_eq!(capped_merge[0].title.as_deref(), Some("B2"));

        // The smart-feed queries take the same cap. `update_feed` gives
        // every new article an unread status row, so all 5 are unread.
        assert_eq!(
            fetch_unread(&mut conn, SortOrder::NewestFirst, 0)
                .unwrap()
                .len(),
            5
        );
        assert_eq!(
            fetch_unread(&mut conn, SortOrder::NewestFirst, 1)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn update_feed_inserts_new_and_diffs_updated() {
        let mut conn = in_memory();
        let feed_id = "https://example.com/feed";

        let changes = update_feed(
            &mut conn,
            feed_id,
            vec![item("a", "First", "body1"), item("b", "Second", "body2")],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();
        assert_eq!(changes.new_articles.len(), 2);
        assert_eq!(changes.updated_articles.len(), 0);
        assert_eq!(changes.deleted_article_ids.len(), 0);

        // Re-run with one unchanged, one updated, one new.
        let changes = update_feed(
            &mut conn,
            feed_id,
            vec![
                item("a", "First", "body1"),            // unchanged
                item("b", "Second v2", "body2 edited"), // updated
                item("c", "Third", "body3"),            // new
            ],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();
        assert_eq!(changes.new_articles.len(), 1);
        assert_eq!(changes.updated_articles.len(), 1);
        assert_eq!(changes.deleted_article_ids.len(), 0);
    }

    #[test]
    fn update_feed_deletes_orphans_when_flag_set() {
        let mut conn = in_memory();
        let feed_id = "https://example.com/feed";

        update_feed(
            &mut conn,
            feed_id,
            vec![item("a", "A", "1"), item("b", "B", "2")],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        // Backdate the status of `a` so retention can sweep it.
        let a_id = article_id_for(feed_id, "a");
        conn.execute(
            "UPDATE statuses SET date_arrived = ? WHERE article_id = ?",
            params![
                (Utc::now() - Duration::days(DEFAULT_RETENTION_DAYS + 5)).timestamp(),
                a_id,
            ],
        )
        .unwrap();

        // Feed now only contains `b` — `a` should be deleted.
        let changes = update_feed(
            &mut conn,
            feed_id,
            vec![item("b", "B", "2")],
            true,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();
        assert!(changes.deleted_article_ids.contains(&a_id));
    }

    #[test]
    fn update_feed_honors_custom_retention_days() {
        // Regression for the GSettings-driven knob: a 7-day retention
        // should sweep an article whose status row arrived 10 days ago,
        // even though the default 30-day retention would keep it.
        let mut conn = in_memory();
        let feed_id = "https://example.com/feed";

        update_feed(
            &mut conn,
            feed_id,
            vec![item("a", "A", "1"), item("b", "B", "2")],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        let a_id = article_id_for(feed_id, "a");
        conn.execute(
            "UPDATE statuses SET date_arrived = ? WHERE article_id = ?",
            params![(Utc::now() - Duration::days(10)).timestamp(), a_id],
        )
        .unwrap();

        let changes = update_feed(&mut conn, feed_id, vec![item("b", "B", "2")], true, 7).unwrap();
        assert!(changes.deleted_article_ids.contains(&a_id));
    }

    #[test]
    fn search_with_snippets_returns_excerpt_and_respects_feed_filter() {
        let mut conn = in_memory();
        let feed_a = "https://a.example/feed";
        let feed_b = "https://b.example/feed";

        let mut item_a = item(
            "1",
            "Rust memory safety",
            "Rust guarantees memory safety at compile time.",
        );
        item_a.content_text = item_a.content_html.clone();
        let mut item_b = item(
            "2",
            "Garbage collection",
            "Java uses a garbage collector for memory management.",
        );
        item_b.content_text = item_b.content_html.clone();

        update_feed(
            &mut conn,
            feed_a,
            vec![item_a],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();
        update_feed(
            &mut conn,
            feed_b,
            vec![item_b],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        let results = search_with_snippets(&mut conn, "memory", None).unwrap();
        assert_eq!(results.len(), 2);
        for (_, snip) in &results {
            assert!(
                !snip.is_empty(),
                "snippet should never be empty for a match"
            );
        }

        let scoped = search_with_snippets(&mut conn, "memory", Some(feed_a)).unwrap();
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].0.feed_id, feed_a);
    }

    #[test]
    fn stale_articles_default_to_read() {
        let mut conn = in_memory();
        let feed_id = "https://example.com/feed";

        let mut old = item("old", "Old", "body");
        old.date_published = Some(Utc::now() - Duration::days(STALE_INTERVAL_DAYS + 1));

        update_feed(&mut conn, feed_id, vec![old], false, DEFAULT_RETENTION_DAYS).unwrap();

        let old_id = article_id_for(feed_id, "old");
        let read: i64 = conn
            .query_row(
                "SELECT read FROM statuses WHERE article_id = ?",
                [&old_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(read, 1);
    }

    #[test]
    fn delete_articles_not_in_feeds_evicts_orphans_only() {
        let mut conn = in_memory();
        let feed_a = "https://a.example/feed";
        let feed_b = "https://b.example/feed";

        update_feed(
            &mut conn,
            feed_a,
            vec![item("1", "A1", "x")],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();
        update_feed(
            &mut conn,
            feed_b,
            vec![item("2", "B1", "y")],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        // User unsubscribed from feed_b. feed_a survives.
        let removed = delete_articles_not_in_feeds(&mut conn, &[feed_a.to_string()]).unwrap();
        assert_eq!(removed, 1);

        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM articles", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 1);

        let remaining_feed: String = conn
            .query_row("SELECT feed_id FROM articles", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining_feed, feed_a);
    }

    #[test]
    fn delete_articles_not_in_feeds_empty_input_is_noop() {
        // Regression mirror of the FeedSettingsDatabase early-return: a
        // transient OPML failure (yielding zero subscribed feed IDs) must
        // not trigger a wholesale article wipe.
        let mut conn = in_memory();
        let feed_id = "https://example.com/feed";
        update_feed(
            &mut conn,
            feed_id,
            vec![item("a", "A", "x")],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        let removed = delete_articles_not_in_feeds(&mut conn, &[]).unwrap();
        assert_eq!(removed, 0);

        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM articles", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn delete_old_statuses_prunes_orphans_only() {
        let mut conn = in_memory();
        let feed_id = "https://example.com/feed";
        update_feed(
            &mut conn,
            feed_id,
            vec![
                item("live", "Live", "x"),
                item("orphan_recent", "Recent", "y"),
                item("orphan_old", "Old", "z"),
                item("orphan_starred", "Star", "s"),
            ],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        // Mark `orphan_starred` starred, backdate two of the three orphans, and
        // drop the article rows so their statuses become true orphans.
        let starred_id = article_id_for(feed_id, "orphan_starred");
        conn.execute(
            "UPDATE statuses SET starred = 1 WHERE article_id = ?",
            [&starred_id],
        )
        .unwrap();

        let old_id = article_id_for(feed_id, "orphan_old");
        let starred_id_for_back = starred_id.clone();
        for id in [&old_id, &starred_id_for_back] {
            conn.execute(
                "UPDATE statuses SET date_arrived = ? WHERE article_id = ?",
                params![(Utc::now() - Duration::days(60)).timestamp(), id],
            )
            .unwrap();
        }

        for id in ["orphan_recent", "orphan_old", "orphan_starred"] {
            let aid = article_id_for(feed_id, id);
            conn.execute("DELETE FROM articles WHERE article_id = ?", [&aid])
                .unwrap();
        }

        let removed = delete_old_statuses(&mut conn, DEFAULT_RETENTION_DAYS).unwrap();
        assert_eq!(removed, 1, "only orphan_old should be pruned");

        // `live` (article still exists), `orphan_recent` (within retention),
        // and `orphan_starred` (starred=1) all survive.
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM statuses", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 3);
    }

    #[test]
    fn vacuum_succeeds_on_clean_db() {
        let mut conn = in_memory();
        // No transaction open; vacuum should run without error and leave
        // the schema intact.
        vacuum(&mut conn).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM articles", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn vacuum_stamps_last_vacuum_date() {
        let mut conn = in_memory();
        assert_eq!(last_vacuum_date(&conn).unwrap(), None);
        vacuum(&mut conn).unwrap();
        let stamped = last_vacuum_date(&conn).unwrap();
        assert!(stamped.is_some(), "vacuum should stamp last_vacuum_date");
        assert!(stamped.unwrap() > 0);
    }

    /// v2.8.1: the timeline sort keys on a logical date
    /// `COALESCE(date_published, date_modified)`. An article with only a
    /// modified date (no published date) must sort by that modified date,
    /// not get dumped at the NULL end of the list.
    #[test]
    fn timeline_sort_uses_logical_date_when_published_is_missing() {
        use chrono::Duration;
        let mut conn = in_memory();
        let feed_id = "https://example.com/feed";
        let now = Utc::now();

        let mk = |guid: &str,
                  published: Option<chrono::DateTime<Utc>>,
                  modified: Option<chrono::DateTime<Utc>>| ParsedItem {
            id: guid.to_string(),
            title: Some(guid.to_string()),
            content_html: Some("body".to_string()),
            content_text: None,
            url: None,
            external_url: None,
            summary: None,
            image_url: None,
            date_published: published,
            date_modified: modified,
            authors: Vec::new(),
            attachments: Vec::new(),
        };

        update_feed(
            &mut conn,
            feed_id,
            vec![
                mk("recent", Some(now - Duration::hours(1)), None),
                mk("modified-only", None, Some(now - Duration::hours(3))),
                mk("oldest", Some(now - Duration::hours(5)), None),
            ],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .expect("update_feed");

        let titles: Vec<String> =
            fetch_by_feed(&mut conn, feed_id, SortOrder::NewestFirst, 0, true)
                .expect("fetch")
                .into_iter()
                .filter_map(|a| a.title)
                .collect();
        // Logical-date order: 1h, 3h (via date_modified), 5h. Before the
        // coalesce, "modified-only" had a NULL key and sorted last.
        assert_eq!(titles, vec!["recent", "modified-only", "oldest"]);
    }

    // ---- v4.1.0: title sort (NNW 70c3ec809) ----

    /// Seed helper for the title-sort tests: full control over the four
    /// fields the sort key reads (title / content_text / summary / the
    /// logical date). `content_text` stays exactly what is given —
    /// unlike `item()`, nothing derives it from `content_html`.
    fn sort_item(
        id: &str,
        title: Option<&str>,
        content_text: Option<&str>,
        summary: Option<&str>,
        published: Option<chrono::DateTime<Utc>>,
    ) -> ParsedItem {
        ParsedItem {
            id: id.to_string(),
            title: title.map(str::to_string),
            content_html: None,
            content_text: content_text.map(str::to_string),
            url: None,
            external_url: None,
            summary: summary.map(str::to_string),
            image_url: None,
            date_published: published,
            date_modified: None,
            authors: Vec::new(),
            attachments: Vec::new(),
        }
    }

    #[test]
    fn title_sort_orders_displayed_titles_case_insensitively() {
        let mut conn = in_memory();
        let feed_id = "https://example.com/feed";
        let base = Utc::now();
        update_feed(
            &mut conn,
            feed_id,
            vec![
                sort_item(
                    "z",
                    Some("  Zebra  "),
                    None,
                    None,
                    Some(base - Duration::hours(1)),
                ),
                sort_item(
                    "a",
                    Some("apple"),
                    None,
                    None,
                    Some(base - Duration::hours(2)),
                ),
                sort_item(
                    "b",
                    Some("Banana"),
                    None,
                    None,
                    Some(base - Duration::hours(3)),
                ),
            ],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        // `COLLATE NOCASE` folds case for the comparison; the stored
        // title keeps its original spacing (TRIM shapes the key only).
        let titles_asc: Vec<String> =
            fetch_by_feed(&mut conn, feed_id, SortOrder::TitleAscending, 0, true)
                .unwrap()
                .into_iter()
                .filter_map(|a| a.title)
                .collect();
        assert_eq!(titles_asc, vec!["apple", "Banana", "  Zebra  "]);

        let titles_desc: Vec<String> =
            fetch_by_feed(&mut conn, feed_id, SortOrder::TitleDescending, 0, true)
                .unwrap()
                .into_iter()
                .filter_map(|a| a.title)
                .collect();
        assert_eq!(titles_desc, vec!["  Zebra  ", "Banana", "apple"]);
    }

    #[test]
    fn title_sort_falls_back_to_excerpt_then_summary() {
        // NNW 70c3ec809: an untitled article sorts by the start of its
        // body; a bodyless one by its summary; one with nothing readable
        // sorts as NULL (first ascending, last descending, like the
        // empty string does upstream).
        let mut conn = in_memory();
        let feed_id = "https://example.com/feed";
        let base = Utc::now();
        update_feed(
            &mut conn,
            feed_id,
            vec![
                sort_item(
                    "n1",
                    None,
                    Some("walnut body"),
                    None,
                    Some(base - Duration::hours(1)),
                ),
                sort_item(
                    "n2",
                    Some(""),
                    None,
                    Some("mango summary"),
                    Some(base - Duration::hours(2)),
                ),
                sort_item(
                    "n3",
                    None,
                    Some("   "),
                    Some("kiwi summary"),
                    Some(base - Duration::hours(3)),
                ),
                sort_item("n4", None, None, None, Some(base - Duration::hours(4))),
            ],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        let mut labels = |sort: SortOrder| -> Vec<String> {
            fetch_by_feed(&mut conn, feed_id, sort, 0, true)
                .unwrap()
                .into_iter()
                .map(|a| {
                    a.summary
                        .or(a.content_text)
                        .unwrap_or_else(|| "none".to_string())
                })
                .collect()
        };
        assert_eq!(
            labels(SortOrder::TitleAscending),
            vec![
                "none".to_string(),
                "kiwi summary".to_string(),
                "mango summary".to_string(),
                "walnut body".to_string()
            ]
        );
        assert_eq!(
            labels(SortOrder::TitleDescending),
            vec!["walnut body", "mango summary", "kiwi summary", "none"]
        );
    }

    #[test]
    fn title_sort_excerpt_caps_at_300_characters_then_ties_by_date() {
        let mut conn = in_memory();
        let feed_id = "https://example.com/feed";
        let base = Utc::now();
        // long1 and long2 share their first 300 characters, so the SQL
        // excerpt key cannot tell them apart: the tie falls to the
        // logical date, newest first. `other` differs inside the window
        // and sorts by its excerpt.
        let long1 = "x".repeat(320);
        let long2 = format!("{}{}", "x".repeat(300), "y".repeat(20));
        update_feed(
            &mut conn,
            feed_id,
            vec![
                sort_item(
                    "long1",
                    None,
                    Some(&long1),
                    None,
                    Some(base - Duration::hours(2)),
                ),
                sort_item(
                    "long2",
                    None,
                    Some(&long2),
                    None,
                    Some(base - Duration::hours(1)),
                ),
                sort_item(
                    "other",
                    None,
                    Some(&"a".repeat(50)),
                    None,
                    Some(base - Duration::hours(3)),
                ),
            ],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        let bodies: Vec<String> =
            fetch_by_feed(&mut conn, feed_id, SortOrder::TitleAscending, 0, true)
                .unwrap()
                .into_iter()
                .filter_map(|a| a.content_text)
                .collect();
        assert_eq!(bodies, vec!["a".repeat(50), long2, long1]);
    }

    #[test]
    fn title_sort_ties_break_newest_first_in_both_directions() {
        let mut conn = in_memory();
        let feed_id = "https://example.com/feed";
        let base = Utc::now();
        update_feed(
            &mut conn,
            feed_id,
            vec![
                sort_item(
                    "old-same",
                    Some("Same"),
                    None,
                    None,
                    Some(base - Duration::hours(2)),
                ),
                sort_item(
                    "new-same",
                    Some("Same"),
                    None,
                    None,
                    Some(base - Duration::hours(1)),
                ),
                sort_item(
                    "alpha",
                    Some("Alpha"),
                    None,
                    None,
                    Some(base - Duration::hours(3)),
                ),
            ],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        let mut order = |sort: SortOrder| -> Vec<i64> {
            fetch_by_feed(&mut conn, feed_id, sort, 0, true)
                .unwrap()
                .into_iter()
                .map(|a| a.date_published.unwrap().timestamp())
                .collect()
        };
        // Upstream hardcodes `.orderedDescending` for the title tiebreak,
        // so equal titles sit newest-first under A to Z and Z to A alike.
        assert_eq!(
            order(SortOrder::TitleAscending)[1],
            (base - Duration::hours(1)).timestamp()
        );
        assert_eq!(
            order(SortOrder::TitleAscending)[2],
            (base - Duration::hours(2)).timestamp()
        );
        assert_eq!(
            order(SortOrder::TitleDescending)[0],
            (base - Duration::hours(1)).timestamp()
        );
        assert_eq!(
            order(SortOrder::TitleDescending)[1],
            (base - Duration::hours(2)).timestamp()
        );
    }

    #[test]
    fn title_sort_runs_on_the_joined_queries() {
        let mut conn = in_memory();
        let feed_id = "https://example.com/feed";
        let base = Utc::now();
        update_feed(
            &mut conn,
            feed_id,
            vec![
                sort_item(
                    "c",
                    Some("Cherry"),
                    None,
                    None,
                    Some(base - Duration::hours(1)),
                ),
                sort_item(
                    "a",
                    Some("Apple"),
                    None,
                    None,
                    Some(base - Duration::hours(2)),
                ),
                sort_item(
                    "b",
                    Some("banana"),
                    None,
                    None,
                    Some(base - Duration::hours(3)),
                ),
            ],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        let unread: Vec<String> = fetch_unread(&mut conn, SortOrder::TitleAscending, 0)
            .unwrap()
            .into_iter()
            .filter_map(|a| a.title)
            .collect();
        assert_eq!(unread, vec!["Apple", "banana", "Cherry"]);

        conn.execute(
            "UPDATE statuses SET read = 1 WHERE article_id = ?",
            params![article_id_for(feed_id, "a")],
        )
        .unwrap();
        let unread_after: Vec<String> = fetch_unread(&mut conn, SortOrder::TitleAscending, 0)
            .unwrap()
            .into_iter()
            .filter_map(|a| a.title)
            .collect();
        assert_eq!(unread_after, vec!["banana", "Cherry"]);

        conn.execute(
            "UPDATE statuses SET starred = 1 WHERE article_id = ?",
            params![article_id_for(feed_id, "c")],
        )
        .unwrap();
        let starred: Vec<String> = fetch_starred(&mut conn, SortOrder::TitleDescending, 0)
            .unwrap()
            .into_iter()
            .filter_map(|a| a.title)
            .collect();
        assert_eq!(starred, vec!["Cherry"]);

        // Today shares the OR-window WHERE with the aliased title clause,
        // and like the Today smart feed generally it is not read-filtered,
        // so the read article still appears — ordered by title with the
        // rest.
        let today: Vec<String> = fetch_today(&mut conn, SortOrder::TitleAscending, 0)
            .unwrap()
            .into_iter()
            .filter_map(|a| a.title)
            .collect();
        assert_eq!(today, vec!["Apple", "banana", "Cherry"]);
    }

    #[test]
    fn fetch_by_feeds_merges_title_order_across_feeds() {
        let mut conn = in_memory();
        let feed_a = "https://example.com/a";
        let feed_b = "https://example.com/b";
        let base = Utc::now();
        update_feed(
            &mut conn,
            feed_a,
            vec![
                sort_item(
                    "f",
                    Some("Fig"),
                    None,
                    None,
                    Some(base - Duration::hours(1)),
                ),
                sort_item(
                    "c",
                    Some("Cherry"),
                    None,
                    None,
                    Some(base - Duration::hours(2)),
                ),
            ],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();
        update_feed(
            &mut conn,
            feed_b,
            vec![
                sort_item(
                    "e",
                    Some("Elderberry"),
                    None,
                    None,
                    Some(base - Duration::hours(3)),
                ),
                sort_item(
                    "d",
                    Some("Date"),
                    None,
                    None,
                    Some(base - Duration::hours(4)),
                ),
            ],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        let mut titles = |sort: SortOrder, limit: i64| -> Vec<String> {
            fetch_by_feeds(
                &mut conn,
                &[feed_a.to_string(), feed_b.to_string()],
                sort,
                limit,
            )
            .unwrap()
            .into_iter()
            .filter_map(|a| a.title)
            .collect()
        };
        assert_eq!(
            titles(SortOrder::TitleAscending, 0),
            vec!["Cherry", "Date", "Elderberry", "Fig"]
        );
        assert_eq!(
            titles(SortOrder::TitleDescending, 0),
            vec!["Fig", "Elderberry", "Date", "Cherry"]
        );
        // The cap applies in sort order, as it always has for the date
        // sorts: the first/last N titles, not a date-scoped subset.
        assert_eq!(
            titles(SortOrder::TitleAscending, 3),
            vec!["Cherry", "Date", "Elderberry"]
        );
    }

    #[test]
    fn fetch_by_feed_honors_read_filter() {
        let mut conn = in_memory();
        let feed_id = "https://example.com/rss";
        let base = Utc::now();
        update_feed(
            &mut conn,
            feed_id,
            vec![
                sort_item(
                    "unread-1",
                    Some("Still Unread"),
                    None,
                    None,
                    Some(base - Duration::hours(1)),
                ),
                sort_item(
                    "read-1",
                    Some("Already Read"),
                    None,
                    None,
                    Some(base - Duration::hours(2)),
                ),
            ],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();
        // Mark the second article read. The id is the NNW-calculated
        // MD5 of "{feed_id} {unique_id}".
        let read_id = article_id_for(feed_id, "read-1");
        upsert_statuses(
            &mut conn,
            vec![ArticleStatus {
                article_id: read_id,
                read: true,
                starred: false,
                date_arrived: base,
            }],
        )
        .unwrap();

        let mut titles = |include_read: bool| -> Vec<String> {
            fetch_by_feed(&mut conn, feed_id, SortOrder::NewestFirst, 0, include_read)
                .unwrap()
                .into_iter()
                .filter_map(|a| a.title)
                .collect()
        };
        // Show-read (the timeline default): both, the read one dimmed
        // upstream. The article with no status row at all counts as
        // unread and survives the filter in both modes.
        assert_eq!(titles(true), vec!["Still Unread", "Already Read"]);
        assert_eq!(titles(false), vec!["Still Unread"]);
    }

    #[test]
    fn titles_compare_without_case_and_with_numbers_as_numbers() {
        use std::cmp::Ordering::*;
        for (a, b, order) in [
            ("Chapter 2", "Chapter 10", Less),
            ("9 problems", "10 problems", Less),
            ("Episode 9999999999", "Episode 10000000000", Less),
            ("apple", "Banana", Less),
            ("ÉCOLE", "école", Equal),
            ("Part 02", "part 2", Equal),
            ("Part 2", "Part 2b", Less),
            ("Part 2 b", "Part 2 a", Greater),
            ("", "a", Less),
        ] {
            assert_eq!(compare_titles(a, b), order, "{a:?} {b:?}");
            assert_eq!(compare_titles(b, a), order.reverse(), "{b:?} {a:?}");
        }
    }

    #[test]
    fn title_sort_orders_identically_in_feed_and_folder_views() {
        // Leading newlines are trimmed like spaces, in both views.
        let mut conn = in_memory();
        let feed_a = "https://example.com/a";
        let feed_b = "https://example.com/b";
        let base = Utc::now();
        update_feed(
            &mut conn,
            feed_a,
            vec![
                sort_item(
                    "x",
                    None,
                    Some("\n\n alpha body"),
                    None,
                    Some(base - Duration::hours(2)),
                ),
                sort_item(
                    "a2",
                    None,
                    Some("aardvark"),
                    None,
                    Some(base - Duration::hours(3)),
                ),
            ],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();
        update_feed(
            &mut conn,
            feed_b,
            vec![sort_item(
                "y",
                None,
                Some("alpha body"),
                None,
                Some(base - Duration::hours(1)),
            )],
            false,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();

        // Single-feed view: the newline-prefixed body trims to
        // "alpha body", so it sorts after "aardvark" rather than first.
        let feed_view: Vec<Option<String>> =
            fetch_by_feed(&mut conn, feed_a, SortOrder::TitleAscending, 0, true)
                .unwrap()
                .into_iter()
                .map(|a| a.content_text)
                .collect();
        assert_eq!(
            feed_view,
            vec![
                Some("aardvark".to_string()),
                Some("\n\n alpha body".to_string())
            ]
        );

        // Folder view: the same pair lands in the same relative order.
        // Both x and y key as "alpha body", so the tie breaks
        // newest-first: y (1h) before x (2h), after "aardvark".
        let folder_view: Vec<Option<String>> = fetch_by_feeds(
            &mut conn,
            &[feed_a.to_string(), feed_b.to_string()],
            SortOrder::TitleAscending,
            0,
        )
        .unwrap()
        .into_iter()
        .map(|a| a.content_text)
        .collect();
        assert_eq!(
            folder_view,
            vec![
                Some("aardvark".to_string()),
                Some("alpha body".to_string()),
                Some("\n\n alpha body".to_string())
            ]
        );
    }

    fn fts_article(id: &str, title: &str, body: &str) -> Article {
        Article {
            article_id: id.to_string(),
            feed_id: "feed".to_string(),
            title: Some(title.to_string()),
            content_html: Some(format!("<p>{body}</p>")),
            content_text: Some(body.to_string()),
            url: None,
            external_url: None,
            summary: None,
            image_url: None,
            date_published: None,
            date_modified: None,
            authors: Vec::new(),
            attachments: Vec::new(),
        }
    }

    fn fts_integrity_ok(conn: &Connection) -> bool {
        conn.execute(
            "INSERT INTO search(search, rank) VALUES ('integrity-check', 1)",
            [],
        )
        .is_ok()
    }

    /// Rewriting a stored article (same id, new text) used to go through
    /// `INSERT OR REPLACE`, which left a stale entry in the external-content
    /// search index; every search afterwards failed with "database disk
    /// image is malformed". All three write paths must keep the index valid.
    #[test]
    fn rewriting_an_article_keeps_search_working() {
        let mut conn = in_memory();
        insert_articles(&conn, vec![fts_article("a1", "Original", "first zebra")]);
        insert_articles(&conn, vec![fts_article("a1", "Changed", "second giraffe")]);
        upsert_synced_articles(
            &mut conn,
            vec![fts_article("a1", "Synced", "third okapi")],
            false,
        )
        .unwrap();
        assert!(fts_integrity_ok(&conn), "search index must stay consistent");
        let hits = search(&mut conn, "okapi").expect("search must not fail");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title.as_deref(), Some("Synced"));
        assert!(search(&mut conn, "zebra").unwrap().is_empty());
        assert!(search(&mut conn, "giraffe").unwrap().is_empty());
        assert_eq!(
            search_with_snippets(&mut conn, "okapi", None)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn unread_counts_for_feeds_matches_the_full_count() {
        let mut conn = in_memory();
        let mut other = fts_article("b1", "Other", "words");
        other.feed_id = "other".to_string();
        insert_articles(
            &conn,
            vec![
                fts_article("a1", "One", "w"),
                fts_article("a2", "Two", "w"),
                other,
            ],
        );
        conn.execute(
            "INSERT OR REPLACE INTO statuses (article_id, read, starred, date_arrived)
             VALUES ('a1', 1, 0, 0)",
            [],
        )
        .unwrap();
        let all = unread_counts_by_feed(&mut conn).unwrap();
        let some =
            unread_counts_for_feeds(&mut conn, &["feed".to_string(), "none".to_string()]).unwrap();
        assert_eq!(some.get("feed"), all.get("feed"));
        assert_eq!(some.get("feed"), Some(&1));
        assert!(!some.contains_key("none"));
        assert!(!some.contains_key("other"));
    }

    /// VACUUM renumbers the rowids of a table without an INTEGER PRIMARY
    /// KEY, and the search index finds articles by rowid: after a vacuum
    /// that followed a delete, search must still name the right article.
    #[test]
    fn search_finds_the_right_article_after_vacuum() {
        let mut conn = in_memory();
        insert_articles(
            &conn,
            vec![
                fts_article("a1", "First", "alpha words"),
                fts_article("a2", "Second", "bravo words"),
                fts_article("a3", "Third", "charlie words"),
            ],
        );
        conn.execute("DELETE FROM articles WHERE article_id = 'a1'", [])
            .unwrap();
        vacuum(&mut conn).unwrap();
        let hits = search_with_snippets(&mut conn, "charlie", None).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0.article_id, "a3");
        let hits = search_with_snippets(&mut conn, "charlie", Some("feed")).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0.article_id, "a3");
        assert!(search(&mut conn, "alpha").unwrap().is_empty());
    }

    /// A database damaged by the old REPLACE writes is repaired once when the
    /// schema is set up.
    #[test]
    fn setup_schema_rebuilds_a_damaged_search_index() {
        let mut conn = in_memory();
        insert_articles(&conn, vec![fts_article("a1", "Old", "old words")]);
        // Reproduce the old write path and forget the repair stamp.
        conn.execute(
            "INSERT OR REPLACE INTO articles (article_id, feed_id, title, content_text)
             VALUES ('a1', 'feed', 'New', 'fresh words')",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM db_info WHERE key = ?1", [SEARCH_REBUILT_KEY])
            .unwrap();
        assert!(!fts_integrity_ok(&conn), "precondition: index is damaged");
        setup_schema(&conn).unwrap();
        assert!(fts_integrity_ok(&conn));
        assert_eq!(search(&mut conn, "fresh").unwrap().len(), 1);
        assert!(search(&mut conn, "old").unwrap().is_empty());
    }

    /// The one-time Inoreader id move drops hashed rows in the account's
    /// own feeds and keeps decimal ids, starred rows and other feeds.
    #[test]
    fn delete_non_decimal_articles_keeps_sync_service_ids() {
        let mut conn = in_memory();
        let hashed = article_id_for("feed/https://example.com/", "123");
        let starred = article_id_for("feed/https://example.com/", "456");
        let mut local = fts_article(
            &article_id_for("https://local.example/feed", "g"),
            "local",
            "local",
        );
        local.feed_id = "https://local.example/feed".to_string();
        insert_articles(
            &conn,
            vec![
                fts_article("1234567890", "kept", "kept"),
                fts_article("-42", "negative kept", "kept"),
                fts_article(&hashed, "dropped", "dropped"),
                fts_article(&starred, "starred kept", "kept"),
                local,
            ],
        );
        for (id, star) in [(&hashed, 0), (&starred, 1)] {
            conn.execute(
                "INSERT INTO statuses (article_id, read, starred, date_arrived) VALUES (?1, 0, ?2, 0)",
                rusqlite::params![id, star],
            )
            .unwrap();
        }
        assert_eq!(
            delete_non_decimal_articles(&mut conn, &["feed".to_string()]).unwrap(),
            1
        );
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM articles", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 4);
        let statuses: Vec<String> = conn
            .prepare("SELECT article_id FROM statuses")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(statuses, vec![starred]);
        assert_eq!(delete_non_decimal_articles(&mut conn, &[]).unwrap(), 0);
    }

    fn rules(condition: smart_feeds::Condition) -> ArticleSource {
        ArticleSource::Rules(SmartFeedRules {
            conditions: vec![condition],
        })
    }

    /// Unread ids and counts, which marking a source read and the badges use.
    #[test]
    fn unread_ids_and_counts_cover_each_source() {
        let mut conn = in_memory();
        let mut articles = vec![
            fts_article("1", "a", "a"),
            fts_article("2", "b", "b"),
            fts_article("3", "c", "c"),
        ];
        articles[0].date_published = Utc.timestamp_opt(1_000, 0).single();
        articles[2].date_published = Utc.timestamp_opt(2_000, 0).single();
        insert_articles(&conn, articles);
        // 3 has no status row, which counts as unread.
        conn.execute(
            "INSERT INTO statuses (article_id, read, starred, date_arrived) VALUES
             ('1', 0, 1, 0), ('2', 1, 1, 0)",
            [],
        )
        .unwrap();
        let starred = rules(smart_feeds::Condition::Starred { starred: true });
        let everything = ArticleSource::Rules(SmartFeedRules::default());
        for (source, expected) in [
            (ArticleSource::Feed("feed".into()), vec!["1", "3"]),
            (ArticleSource::Feeds(vec!["feed".into()]), vec!["1", "3"]),
            (ArticleSource::Feeds(Vec::new()), vec![]),
            (ArticleSource::Starred, vec!["1"]),
            (ArticleSource::Unread, vec!["1"]),
            (starred, vec!["1"]),
            (everything, vec!["1", "3"]),
        ] {
            let mut ids = fetch_unread_ids(&mut conn, &source, None).unwrap();
            ids.sort();
            assert_eq!(ids, expected, "{source:?}");
            assert_eq!(
                count_unread(&conn, &source).unwrap(),
                expected.len() as i64,
                "{source:?}"
            );
        }
        let feed = ArticleSource::Feed("feed".into());
        let cutoff = Utc.timestamp_opt(2_000, 0).single();
        assert_eq!(fetch_unread_ids(&mut conn, &feed, cutoff).unwrap(), ["1"]);
    }

    /// The text rules of a Smart Feed: any letter's case, `%` and `_` as
    /// themselves, the text and not the markup, and every author.
    #[test]
    fn smart_feed_text_rules_find_what_the_reader_sees() {
        use smart_feeds::Condition::*;
        let mut conn = in_memory();
        let mut election = fts_article("1", "Élection 2026", "le premier TOUR");
        election.content_html = Some("<div class=\"wrapper\">le premier TOUR</div>".into());
        election.authors = vec![author("Ana Pérez"), author("Bo Li")];
        let sale = fts_article("2", "100% off_today", "a sale");
        insert_articles(&conn, vec![election, sale]);
        let mut find = |condition| -> Vec<String> {
            fetch(&mut conn, &rules(condition), SortOrder::default(), 0, true)
                .unwrap()
                .into_iter()
                .map(|a| a.article_id)
                .collect()
        };
        let value = |v: &str| v.to_string();
        assert_eq!(
            find(TitleContains {
                value: value("élection")
            }),
            ["1"]
        );
        assert_eq!(
            find(TitleContains {
                value: value("100%")
            }),
            ["2"]
        );
        assert_eq!(
            find(TitleContains {
                value: value("f_t")
            }),
            ["2"]
        );
        assert!(
            find(TitleContains {
                value: value("n%2")
            })
            .is_empty()
        );
        assert_eq!(
            find(BodyContains {
                value: value("tour")
            }),
            ["1"]
        );
        assert!(
            find(BodyContains {
                value: value("wrapper")
            })
            .is_empty()
        );
        assert_eq!(
            find(AuthorContains {
                value: value("PÉREZ")
            }),
            ["1"]
        );
        assert_eq!(find(AuthorContains { value: value("bo") }), ["1"]);
        assert!(
            find(AuthorContains {
                value: value("name")
            })
            .is_empty()
        );
    }

    fn author(name: &str) -> Author {
        Author {
            name: Some(name.to_string()),
            url: None,
            avatar_url: None,
            email: None,
        }
    }

    /// Articles from a sync server come as HTML only. Search looks at the
    /// plain text, so it is derived when they arrive, and once for the ones
    /// stored before it was.
    #[test]
    fn synced_articles_can_be_searched() {
        let mut conn = in_memory();
        let html_only = |id: &str, body: &str| Article {
            content_text: None,
            ..fts_article(id, "Title", body)
        };
        upsert_synced_articles(&mut conn, vec![html_only("new", "okapi")], false).unwrap();
        assert_eq!(search(&mut conn, "okapi").unwrap().len(), 1);

        insert_articles(
            &conn,
            vec![html_only("old", "zebra"), html_only("empty", "")],
        );
        assert!(search(&mut conn, "zebra").unwrap().is_empty());
        let last = fill_missing_text(&mut conn, 0).unwrap().expect("two rows");
        assert_eq!(fill_missing_text(&mut conn, last).unwrap(), None);
        assert_eq!(search(&mut conn, "zebra").unwrap().len(), 1);
        assert!(fts_integrity_ok(&conn));
    }

    /// Articles without a date keep the feed's order, first item on top.
    #[test]
    fn undated_articles_keep_the_feeds_order() {
        let mut conn = in_memory();
        let items = (0..20)
            .map(|i| ParsedItem {
                date_published: None,
                ..item(&format!("g{i}"), &format!("T{i}"), "body")
            })
            .collect();
        update_feed(&mut conn, "feed", items, false, DEFAULT_RETENTION_DAYS).unwrap();
        let titles: Vec<_> = fetch_by_feed(&mut conn, "feed", SortOrder::NewestFirst, 0, true)
            .unwrap()
            .into_iter()
            .filter_map(|a| a.title)
            .collect();
        let expected: Vec<_> = (0..20).map(|i| format!("T{i}")).collect();
        assert_eq!(titles, expected);
    }

    fn plan(conn: &Connection, sql: &str) -> Vec<String> {
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let nulls = std::iter::repeat_n(rusqlite::types::Null, stmt.parameter_count());
        stmt.query_map(rusqlite::params_from_iter(nulls), |r| r.get::<_, String>(3))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    /// The launch cleanup finds the rows to delete on the feed index;
    /// scanning the table read the whole database at every launch.
    #[test]
    fn startup_cleanup_reads_the_feed_index_not_the_table() {
        let conn = in_memory();
        let plan = plan(&conn, &delete_not_in_feeds_sql(2));
        assert!(
            plan.iter()
                .any(|p| p.contains("COVERING INDEX articles_feed_id_idx")),
            "{plan:?}"
        );
        assert!(!plan.iter().any(|p| p == "SCAN articles"), "{plan:?}");
    }

    /// No timeline or badge reads the whole table.
    #[test]
    fn each_source_uses_its_index() {
        let conn = in_memory();
        for (source, index) in [
            (ArticleSource::Unread, "statuses_unread_idx"),
            (ArticleSource::Starred, "statuses_starred_idx"),
            (ArticleSource::Feed("f".into()), "articles_feed_id_idx"),
            (
                ArticleSource::Feeds(vec!["f".into()]),
                "articles_feed_id_idx",
            ),
        ] {
            let sql = format!("SELECT a.rowid {}{AND_UNREAD}", source.sql().0);
            let plan = plan(&conn, &sql);
            assert!(plan.iter().any(|p| p.contains(index)), "{plan:?}");
        }
    }

    /// The timeline's first step orders rowids without copying whole rows
    /// into the sorter, and the second returns them in that order, capped.
    #[test]
    fn timeline_fetch_keeps_the_order_and_the_cap() {
        let mut conn = in_memory();
        let feed = "https://example.com/feed";
        let items: Vec<ParsedItem> = (0..5)
            .map(|i| {
                let mut it = item(&format!("g{i}"), &format!("T{i}"), "body");
                it.date_published = Some(Utc::now() - Duration::hours(i));
                it
            })
            .collect();
        update_feed(&mut conn, feed, items, false, DEFAULT_RETENTION_DAYS).unwrap();
        let titles = |articles: Vec<Article>| -> Vec<String> {
            articles.into_iter().filter_map(|a| a.title).collect()
        };
        let newest = fetch_by_feed(&mut conn, feed, SortOrder::NewestFirst, 3, true).unwrap();
        assert_eq!(titles(newest), ["T0", "T1", "T2"]);
        let oldest =
            fetch_by_feeds(&mut conn, &[feed.to_string()], SortOrder::OldestFirst, 2).unwrap();
        assert_eq!(titles(oldest), ["T4", "T3"]);
        let unread = fetch_unread(&mut conn, SortOrder::NewestFirst, 0).unwrap();
        assert_eq!(unread.len(), 5);
        assert!(
            unread
                .iter()
                .all(|a| a.content_html.as_deref() == Some("body"))
        );
    }

    /// Refresh retention still spares starred articles and articles with
    /// no status row, while reading only the feed's ids and flags.
    #[test]
    fn update_feed_spares_starred_and_statusless_orphans() {
        let mut conn = in_memory();
        let feed = "https://example.com/feed";
        let all = ["a", "b", "c", "d"].map(|g| item(g, g, "x")).to_vec();
        update_feed(&mut conn, feed, all, false, DEFAULT_RETENTION_DAYS).unwrap();
        let old = (Utc::now() - Duration::days(DEFAULT_RETENTION_DAYS + 5)).timestamp();
        conn.execute("UPDATE statuses SET date_arrived = ?", [old])
            .unwrap();
        let id = |g: &str| article_id_for(feed, g);
        conn.execute(
            "UPDATE statuses SET starred = 1 WHERE article_id = ?",
            [id("b")],
        )
        .unwrap();
        conn.execute("DELETE FROM statuses WHERE article_id = ?", [id("c")])
            .unwrap();

        let changes = update_feed(
            &mut conn,
            feed,
            vec![item("a", "a", "x")],
            true,
            DEFAULT_RETENTION_DAYS,
        )
        .unwrap();
        assert_eq!(changes.deleted_article_ids, HashSet::from([id("d")]));
        assert!(changes.new_articles.is_empty() && changes.updated_articles.is_empty());
    }
}
