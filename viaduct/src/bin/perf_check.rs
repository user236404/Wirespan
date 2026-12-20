// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Database speed benchmark.
//!
//! Builds a large synthetic library once, then times the database calls
//! the app makes most, through the same `Account` API, writer thread and
//! read pool the GUI uses. Every `bench` run starts from a fresh copy of
//! the built library, so two builds of the app can be compared on exactly
//! the same data.
//!
//! ```sh
//! cargo run --release --bin perf_check -- build /tmp/viaduct-perf
//! cargo run --release --bin perf_check -- bench /tmp/viaduct-perf
//! ```
//!
//! The library defaults to 300 feeds × 100 articles (30,000 articles,
//! about 4 KB of HTML each, dates over 90 days, 15% unread, 2% starred).
//! `PERF_FEEDS`, `PERF_ARTICLES` and `PERF_RUNS` override the sizes and
//! the repetitions per measurement. Results are medians in milliseconds;
//! `PERF_CSV=path` also writes them as CSV.
//!
//! Run in release mode; debug timings are meaningless.

use chrono::{DateTime, TimeZone, Utc};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use tokio::sync::mpsc;
use viaduct::database::accounts::Account;
use viaduct::database::articles::{SortOrder, TIMELINE_FETCH_LIMIT};
use viaduct::database::delegate::LocalAccountDelegate;
use viaduct::database::{self};
use viaduct::models::{Article, ArticleStatus, Author, ParsedItem};

/// Feeds per folder in the generated subscription list.
const FEEDS_PER_FOLDER: usize = 30;
/// Newest articles per feed left unread (15 of 100 by default).
const UNREAD_PERCENT: usize = 15;
/// Every n-th article is starred (2%).
const STAR_EVERY: usize = 50;
/// Articles a feed's XML carries on a refresh.
const ITEMS_PER_REFRESH: usize = 25;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let (mode, dir) = match (args.get(1), args.get(2)) {
        (Some(m), Some(d)) if m == "build" || m == "bench" => (m.clone(), PathBuf::from(d)),
        _ => {
            eprintln!("usage: perf_check build|bench DIR");
            std::process::exit(2);
        }
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let handle = rt.handle().clone();
    viaduct::init_runtime(rt);
    if mode == "build" {
        handle.block_on(build(&dir))
    } else {
        handle.block_on(bench(&dir))
    }
}

fn env_usize(key: &str, default: usize) -> usize {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn feeds() -> usize {
    env_usize("PERF_FEEDS", 300)
}

fn articles_per_feed() -> usize {
    env_usize("PERF_ARTICLES", 100)
}

/// The library's "now", fixed at build time and saved beside it, so a
/// refresh days later still delivers byte-identical articles.
static BASE: OnceLock<DateTime<Utc>> = OnceLock::new();

fn base() -> DateTime<Utc> {
    *BASE.get().expect("base time set")
}

fn base_file(dir: &Path) -> PathBuf {
    dir.join("perf-base-time")
}

fn feed_id(f: usize) -> String {
    format!("https://feed-{f}.example/feed.xml")
}

/// Point the app's data and cache folders at `root`.
fn redirect_xdg(root: &Path) {
    // SAFETY: called before any other thread reads the environment.
    unsafe {
        std::env::set_var("XDG_DATA_HOME", root.join("data"));
        std::env::set_var("XDG_CACHE_HOME", root.join("cache"));
        std::env::set_var("XDG_CONFIG_HOME", root.join("config"));
    }
}

struct Handles {
    account: Arc<Account>,
}

/// Open the account the way `main.rs` does: writer, sync worker, then
/// the read pool once the writer has set the database up.
async fn open_account() -> Result<(Handles, f64), Box<dyn std::error::Error>> {
    let started = Instant::now();
    let (db_tx, db_rx) = mpsc::channel(256);
    database::spawn_db_worker(db_rx)?;
    let (sync_tx, sync_rx) = mpsc::channel(256);
    database::spawn_sync_worker(sync_rx)?;
    let (read_tx, read_rx) = database::read_channel();
    let account = Arc::new(
        Account::new_with_delegate(
            db_tx,
            Some(read_tx),
            sync_tx,
            Arc::new(LocalAccountDelegate),
        )
        .await?,
    );
    database::spawn_read_workers(read_rx)?;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok((Handles { account }, ms))
}

fn write_opml(data_dir: &Path, feeds: usize) -> std::io::Result<()> {
    let app_dir = data_dir.join("viaduct");
    std::fs::create_dir_all(&app_dir)?;
    let mut s = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<opml version=\"1.1\">\n<head><title>Subscriptions</title></head>\n<body>\n",
    );
    for folder in 0..feeds.div_ceil(FEEDS_PER_FOLDER) {
        s.push_str(&format!(
            "<outline text=\"Folder {folder}\" title=\"Folder {folder}\">\n"
        ));
        for f in folder * FEEDS_PER_FOLDER..((folder + 1) * FEEDS_PER_FOLDER).min(feeds) {
            s.push_str(&format!(
                "<outline text=\"Feed {f}\" title=\"Feed {f}\" type=\"rss\" xmlUrl=\"{}\"/>\n",
                feed_id(f)
            ));
        }
        s.push_str("</outline>\n");
    }
    s.push_str("</body>\n</opml>\n");
    std::fs::write(app_dir.join("local.opml"), s)
}

const WORDS: &[&str] = &[
    "river", "ledger", "quiet", "signal", "harbor", "copper", "lantern", "meadow", "archive",
    "orbit", "thistle", "granite", "violet", "compass", "ember", "willow", "summit", "cobalt",
    "parade", "fable", "glacier", "mosaic", "pepper", "tundra", "velvet", "beacon", "cipher",
];

/// Deterministic pseudo-random words so search has something to find.
fn words(seed: usize, n: usize) -> String {
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    let mut out = String::with_capacity(n * 8);
    for i in 0..n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        if i > 0 {
            out.push(' ');
        }
        out.push_str(WORDS[x % WORDS.len()]);
    }
    out
}

/// One article as a feed would deliver it. `generation` bumps the guid
/// for the refresh-with-new-articles runs.
fn synth_item(f: usize, i: usize, per_feed: usize, generation: usize) -> ParsedItem {
    let seed = f * 100_003 + i * 7 + generation * 1_000_003;
    let mut html = String::with_capacity(4600);
    html.push_str(&format!(
        "<figure><img src=\"https://feed-{f}.example/img/{i}.jpg\" width=\"800\" height=\"450\"></figure>"
    ));
    let mut text = String::with_capacity(3600);
    for p in 0..6 {
        let para = words(seed + p, 75);
        html.push_str("<p>");
        html.push_str(&para);
        html.push_str(" <a href=\"https://example.com/more\">more</a></p>");
        text.push_str(&para);
        text.push(' ');
    }
    let age_minutes = age_minutes(f, i, per_feed);
    let guid = if generation == 0 {
        format!("guid-{f}-{i}")
    } else {
        format!("guid-{f}-new-{generation}-{i}")
    };
    ParsedItem {
        id: guid,
        title: Some(format!("{} ({f}/{i})", words(seed + 99, 6))),
        content_html: Some(html),
        content_text: Some(text),
        url: Some(format!("https://feed-{f}.example/posts/{i}")),
        external_url: None,
        summary: None,
        image_url: None,
        date_published: Some(base() - chrono::Duration::minutes(age_minutes)),
        date_modified: None,
        authors: vec![Author {
            name: Some(format!("Author {}", f % 40)),
            url: None,
            avatar_url: None,
            email: None,
        }],
        attachments: Vec::new(),
    }
}

/// Spread a feed's articles over 90 days, newest first, with each feed
/// offset by a few minutes so feeds interleave in merged views.
fn age_minutes(f: usize, i: usize, per_feed: usize) -> i64 {
    (i as i64) * 90 * 24 * 60 / per_feed as i64 + f as i64 * 3
}

/// The items a feed carries right now: its newest `n`.
fn feed_items(f: usize, n: usize, per_feed: usize) -> Vec<ParsedItem> {
    (0..n).map(|i| synth_item(f, i, per_feed, 0)).collect()
}

async fn build(dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let (feeds, per_feed) = (feeds(), articles_per_feed());
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    std::fs::create_dir_all(dir)?;
    let now = Utc::now().timestamp();
    std::fs::write(base_file(dir), now.to_string())?;
    let _ = BASE.set(Utc.timestamp_opt(now, 0).single().expect("valid time"));
    redirect_xdg(dir);
    write_opml(&dir.join("data"), feeds)?;
    let (h, _) = open_account().await?;
    let account = h.account;

    // Each article's status goes in first, so it can carry an arrival
    // date (its publication date, as for a long-time subscriber) that
    // `update_feed` would otherwise set to now. The newest 15% of each
    // feed stay unread and every 50th article is starred.
    let unread_per_feed = per_feed * UNREAD_PERCENT / 100;
    let mut statuses = Vec::with_capacity(feeds * per_feed);
    for f in 0..feeds {
        for i in 0..per_feed {
            statuses.push(ArticleStatus {
                article_id: viaduct::database::articles::article_id_for(
                    &feed_id(f),
                    &format!("guid-{f}-{i}"),
                ),
                read: i >= unread_per_feed,
                starred: (f * per_feed + i) % STAR_EVERY == 0,
                date_arrived: base() - chrono::Duration::minutes(age_minutes(f, i, per_feed)),
            });
        }
    }
    for chunk in statuses.chunks(5000) {
        account.upsert_statuses(chunk.to_vec()).await?;
    }

    let started = Instant::now();
    for f in 0..feeds {
        let items: Vec<ParsedItem> = (0..per_feed)
            .map(|i| synth_item(f, i, per_feed, 0))
            .collect();
        account.update_feed(feed_id(f), items, false, 30).await?;
    }
    let ingest_ms = started.elapsed().as_secs_f64() * 1000.0;
    account.checkpoint_databases().await?;

    let db = dir.join("data/viaduct/articles.sqlite");
    let size_mb = std::fs::metadata(&db).map(|m| m.len()).unwrap_or(0) as f64 / 1e6;
    println!(
        "built {} feeds x {} articles = {} articles, {:.0} MB, ingest {:.0} ms",
        feeds,
        per_feed,
        feeds * per_feed,
        size_mb,
        ingest_ms
    );
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    v[v.len() / 2]
}

/// Bytes of text a fetched article carries in memory.
fn article_bytes(a: &Article) -> usize {
    let s = |o: &Option<String>| o.as_ref().map_or(0, |s| s.len());
    a.article_id.len()
        + a.feed_id.len()
        + s(&a.title)
        + s(&a.content_html)
        + s(&a.content_text)
        + s(&a.url)
        + s(&a.external_url)
        + s(&a.summary)
        + s(&a.image_url)
}

struct Report {
    rows: Vec<(String, f64, String)>,
}

impl Report {
    fn add(&mut self, name: &str, ms: f64, note: String) {
        println!("{name:<44} {ms:>9.2} ms  {note}");
        self.rows.push((name.to_string(), ms, note));
    }
}

/// Time `runs` calls of `f` and return the median, plus the last result.
async fn time<T, F, Fut>(runs: usize, mut f: F) -> (f64, T)
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = T>,
{
    let mut times = Vec::with_capacity(runs);
    let mut last = None;
    for run in 0..runs {
        let started = Instant::now();
        let out = f(run).await;
        times.push(started.elapsed().as_secs_f64() * 1000.0);
        last = Some(out);
    }
    (median(times), last.expect("runs > 0"))
}

fn vm_kb(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines().find_map(|l| {
                l.strip_prefix(field)
                    .and_then(|r| r.strip_prefix(':'))
                    .and_then(|r| r.split_whitespace().next())
                    .and_then(|n| n.parse().ok())
            })
        })
        .unwrap_or(0)
}

async fn bench(dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let (feeds, per_feed) = (feeds(), articles_per_feed());
    let runs = env_usize("PERF_RUNS", 7);
    let src = dir.join("data");
    if !src.exists() {
        eprintln!(
            "no library at {}; run `perf_check build` first",
            dir.display()
        );
        std::process::exit(2);
    }
    let saved = std::fs::read_to_string(base_file(dir))?;
    let saved: i64 = saved.trim().parse()?;
    let _ = BASE.set(Utc.timestamp_opt(saved, 0).single().expect("valid time"));
    let work = std::env::temp_dir().join(format!("viaduct-perf-run-{}", std::process::id()));
    if work.exists() {
        std::fs::remove_dir_all(&work)?;
    }
    copy_dir(&src, &work.join("data"))?;
    redirect_xdg(&work);

    let mut r = Report { rows: Vec::new() };
    let (h, open_ms) = open_account().await?;
    let account = h.account.clone();
    r.add(
        "open account (startup cleanup)",
        open_ms,
        "first open of this copy".into(),
    );

    // Warm the OS page cache and each read connection once so the
    // numbers below measure query work, not the first disk read.
    for _ in 0..3 {
        let _ = account.unread_counts_by_feed().await?;
    }

    let (ms, counts) = time(runs, |_| account.unread_counts_by_feed()).await;
    let counts = counts?;
    r.add(
        "sidebar unread counts (per feed)",
        ms,
        format!("{} feeds with unread", counts.len()),
    );

    let (ms, smart) = time(runs, |_| account.smart_feed_counts()).await;
    let smart = smart?;
    r.add(
        "smart feed counts (Today, All Unread, Starred)",
        ms,
        format!(
            "today {} / unread {} / starred {}",
            smart.today_unread, smart.all_unread, smart.starred_unread
        ),
    );

    let sort = SortOrder::NewestFirst;
    let one = feed_id(7);
    // Search goes first: run after the timeline fetches, it found pages
    // they had left in the read connections' caches, so its time
    // depended on how much the fetches before it happened to read.
    let (ms, hits) = time(runs, |_| {
        account.search_articles_with_snippets("lantern".to_string(), None)
    })
    .await;
    r.add("search \"lantern\"", ms, format!("{} hits", hits?.len()));

    let (ms, hits) = time(runs, |_| {
        account.search_articles_with_snippets("lan*".to_string(), None)
    })
    .await;
    r.add(
        "search as you type \"lan*\"",
        ms,
        format!("{} hits", hits?.len()),
    );

    let (ms, hits) = time(runs, |_| {
        account.search_articles_with_snippets("lantern".to_string(), Some(one.clone()))
    })
    .await;
    r.add(
        "search one feed \"lantern\"",
        ms,
        format!("{} hits", hits?.len()),
    );

    let (ms, arts) = time(runs, |_| {
        account.fetch_articles_by_feed(one.clone(), sort, TIMELINE_FETCH_LIMIT)
    })
    .await;
    let arts = arts?;
    let bytes: usize = arts.iter().map(article_bytes).sum();
    r.add(
        "open one feed (all articles)",
        ms,
        format!("{} rows, {:.1} MB text", arts.len(), bytes as f64 / 1e6),
    );

    let (ms, arts) = time(runs, |_| {
        account.fetch_articles_by_feed_filtered(one.clone(), sort, TIMELINE_FETCH_LIMIT, false)
    })
    .await;
    r.add(
        "open one feed (unread only)",
        ms,
        format!("{} rows", arts?.len()),
    );

    let folder: Vec<String> = (0..FEEDS_PER_FOLDER.min(feeds)).map(feed_id).collect();
    let (ms, arts) = time(runs, |_| {
        account.fetch_articles_by_feeds(folder.clone(), sort, TIMELINE_FETCH_LIMIT)
    })
    .await;
    let arts = arts?;
    let bytes: usize = arts.iter().map(article_bytes).sum();
    r.add(
        &format!("open a folder of {} feeds", folder.len()),
        ms,
        format!("{} rows, {:.1} MB text", arts.len(), bytes as f64 / 1e6),
    );

    let (ms, arts) = time(runs, |_| {
        account.fetch_articles_by_feeds_filtered(folder.clone(), sort, TIMELINE_FETCH_LIMIT, false)
    })
    .await;
    r.add(
        "open the folder (unread only)",
        ms,
        format!("{} rows", arts?.len()),
    );

    let (ms, arts) = time(runs, |_| {
        account.fetch_unread_articles(sort, TIMELINE_FETCH_LIMIT)
    })
    .await;
    let arts = arts?;
    let bytes: usize = arts.iter().map(article_bytes).sum();
    r.add(
        "open All Unread",
        ms,
        format!("{} rows, {:.1} MB text", arts.len(), bytes as f64 / 1e6),
    );

    let (ms, arts) = time(runs, |_| {
        account.fetch_today_articles(sort, TIMELINE_FETCH_LIMIT)
    })
    .await;
    r.add("open Today", ms, format!("{} rows", arts?.len()));

    let (ms, arts) = time(runs, |_| {
        account.fetch_starred_articles(sort, TIMELINE_FETCH_LIMIT)
    })
    .await;
    r.add("open Starred", ms, format!("{} rows", arts?.len()));

    let (ms, arts) = time(runs, |_| {
        account.fetch_articles_by_feeds(
            folder.clone(),
            SortOrder::TitleAscending,
            TIMELINE_FETCH_LIMIT,
        )
    })
    .await;
    r.add(
        "open the folder sorted by title",
        ms,
        format!("{} rows", arts?.len()),
    );

    let ids: Vec<String> = (0..1000)
        .map(|k| {
            let f = k % feeds;
            let i = k / feeds % per_feed;
            viaduct::database::articles::article_id_for(&feed_id(f), &format!("guid-{f}-{i}"))
        })
        .collect();
    let (ms, st) = time(runs, |_| account.fetch_statuses_by_ids(ids.clone())).await;
    r.add(
        "read flags for 1,000 timeline rows",
        ms,
        format!("{} found", st?.len()),
    );

    // Opening an article: mark it read, then the sidebar recounts.
    let (ms, _) = time(runs, |run| {
        let account = account.clone();
        let f = 100 + run;
        let id = viaduct::database::articles::article_id_for(&feed_id(f), &format!("guid-{f}-0"));
        async move {
            let _ = account.set_articles_read(vec![id], true).await;
            let _ = account.unread_counts_by_feed().await;
            let _ = account.smart_feed_counts().await;
        }
    })
    .await;
    r.add("open an article (mark read + recount)", ms, String::new());

    let (ms, _) = time(runs, |run| {
        let account = account.clone();
        let f = 200 + run;
        let ids: Vec<String> = (0..per_feed)
            .map(|i| {
                viaduct::database::articles::article_id_for(&feed_id(f), &format!("guid-{f}-{i}"))
            })
            .collect();
        async move {
            let _ = account.set_articles_read(ids, true).await;
        }
    })
    .await;
    r.add(
        &format!("mark a feed read ({per_feed} articles)"),
        ms,
        String::new(),
    );

    // Refresh: every feed comes back with its newest 25 items unchanged
    // (a forced refresh, or feeds without conditional GET).
    let refresh_feeds = feeds.min(100);
    let (ms, _) = time(runs.min(3), |_| {
        let account = account.clone();
        async move {
            for f in 0..refresh_feeds {
                let _ = account
                    .update_feed(
                        feed_id(f),
                        feed_items(f, ITEMS_PER_REFRESH, per_feed),
                        true,
                        3650,
                    )
                    .await;
            }
        }
    })
    .await;
    r.add(
        &format!("refresh {refresh_feeds} feeds, nothing new"),
        ms,
        format!("{:.2} ms per feed", ms / refresh_feeds as f64),
    );

    // Refresh where each feed has two new articles.
    let (ms, _) = time(runs.min(3), |run| {
        let account = account.clone();
        async move {
            for f in 0..refresh_feeds {
                let mut items: Vec<ParsedItem> = (0..2)
                    .map(|i| synth_item(f, i, per_feed, run + 1))
                    .collect();
                items.extend(feed_items(f, ITEMS_PER_REFRESH - 2, per_feed));
                let _ = account.update_feed(feed_id(f), items, true, 3650).await;
            }
        }
    })
    .await;
    r.add(
        &format!("refresh {refresh_feeds} feeds, 2 new each"),
        ms,
        format!("{:.2} ms per feed", ms / refresh_feeds as f64),
    );

    // Restart: open the same data again (startup cleanup runs again).
    drop(account);
    drop(h);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let (h, reopen_ms) = open_account().await?;
    r.add("open again (next launch)", reopen_ms, String::new());
    drop(h);
    let peak_mb = vm_kb("VmHWM") / 1024;
    let rss_mb = vm_kb("VmRSS") / 1024;
    r.add(
        "process memory",
        0.0,
        format!("peak {peak_mb} MB, now {rss_mb} MB"),
    );

    let _ = std::fs::remove_dir_all(&work);
    if let Ok(path) = std::env::var("PERF_CSV") {
        let mut csv = String::from("measurement,ms,note\n");
        for (name, ms, note) in &r.rows {
            csv.push_str(&format!("\"{name}\",{ms:.3},\"{note}\"\n"));
        }
        std::fs::write(path, csv)?;
    }
    Ok(())
}
