// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Each account's own set of databases (see [`account_dir`]): the
//! one-time move from the set every account used to share, and access to
//! an account that isn't the running one, for the sign-in windows.
//!
//! Everything here blocks on SQLite and the file system; call it on a
//! blocking thread.

use rusqlite::Connection;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::database::accounts::opml_feed_ids;
use crate::database::articles;
use crate::database::delegate::{
    MINIFLUX_ENDPOINT_KEY, MINIFLUX_LAST_ARTICLE_FETCH_KEY, ReaderAPIMarker, reader_api_key,
    server_state_keys,
};
use crate::error::{Result, WirespanError};
use crate::network::inoreader::ReaderAPIVariant;
use crate::paths::{
    AccountKind, account_dir, account_opml_path, articles_db_path, feed_settings_db_path,
    sync_db_path,
};

/// Make sure `kind`'s database folder exists. A sync account that already
/// synced into the shared databases takes them over the first time.
pub(crate) fn prepare_account_dir(kind: AccountKind) -> Result<()> {
    let dir = account_dir(kind)?;
    if kind != AccountKind::Local
        && !articles_db_path(kind)?.exists()
        && articles_db_path(AccountKind::Local)?.exists()
        && let Err(e) = adopt_shared_files(kind)
    {
        // The account then starts empty and fills from the server.
        tracing::warn!(?e, ?kind, "could not take over the shared databases");
    }
    create_dir(&dir)
}

fn create_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(|source| WirespanError::CreateDir {
        path: dir.to_path_buf(),
        source,
    })
}

fn adopt_shared_files(kind: AccountKind) -> Result<()> {
    let shared = Connection::open(articles_db_path(AccountKind::Local)?)?;
    articles::setup_schema(&shared)?;

    adopt_shared_opml(&shared, kind)?;
    let own = feed_ids(kind)?;
    let local = feed_ids(AccountKind::Local)?;
    let owner = owner_of_articles(&shared, &own, &local)?;
    let endpoint = articles::db_info_get(&shared, MINIFLUX_ENDPOINT_KEY)?;
    // Everything still in the write-ahead log goes into the file itself.
    shared.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    drop(shared);

    create_dir(&account_dir(kind)?)?;
    if owner == Owner::ThisAccount {
        // The start-up clean-up kept only the active account's articles,
        // so the whole set is this account's. The articles go last: they
        // are what marks the move as done.
        for path in [sync_db_path, feed_settings_db_path, articles_db_path] {
            move_database(&path(AccountKind::Local)?, &path(kind)?)?;
        }
        tracing::info!(?kind, "moved the databases to the account's own folder");
    } else if kind == AccountKind::Miniflux
        && let Some(endpoint) = endpoint
    {
        // Signed in, but not synced yet: only the server address is ours.
        set_db_info(kind, &[(MINIFLUX_ENDPOINT_KEY, &endpoint)])?;
    }
    Ok(())
}

/// Subscription files came before separate databases: until then every
/// account shared `local.opml`. An account that already synced with that
/// file starts from a copy of it, so its folders, edited names and
/// conditional-GET markers stay consistent. One that never synced starts
/// empty and fills from the server. (FreshRSS, BazQux and The Old Reader
/// came after per-account files, so they never shared `local.opml`.)
fn adopt_shared_opml(shared: &Connection, kind: AccountKind) -> Result<()> {
    let own = account_opml_path(kind)?;
    let local = account_opml_path(AccountKind::Local)?;
    if own.exists() || !local.exists() {
        return Ok(());
    }
    let synced_markers = match kind {
        AccountKind::Miniflux => vec![MINIFLUX_LAST_ARTICLE_FETCH_KEY.to_string()],
        AccountKind::Inoreader => {
            let key = reader_api_key(
                ReaderAPIVariant::Inoreader,
                ReaderAPIMarker::SubscriptionsCget,
            );
            vec![format!("{key}-etag"), format!("{key}-last-modified")]
        }
        _ => return Ok(()),
    };
    for marker in synced_markers {
        if articles::db_info_get(shared, &marker)?.is_some_and(|v| !v.is_empty()) {
            std::fs::copy(&local, &own)?;
            return Ok(());
        }
    }
    Ok(())
}

/// The feed ids in `kind`'s subscription file (none without a file).
fn feed_ids(kind: AccountKind) -> Result<HashSet<String>> {
    let path = account_opml_path(kind)?;
    if !path.exists() {
        return Ok(HashSet::new());
    }
    let opml = crate::database::opml::parse_opml(&std::fs::read_to_string(path)?)?;
    Ok(opml_feed_ids(&opml).into_iter().collect())
}

#[derive(Debug, PartialEq, Eq)]
enum Owner {
    ThisAccount,
    SomeoneElse,
}

/// Whether the shared articles are this account's: some belong to its
/// feeds, and none to a feed only the local account has.
fn owner_of_articles(
    shared: &Connection,
    own: &HashSet<String>,
    local: &HashSet<String>,
) -> Result<Owner> {
    let mut stmt = shared.prepare("SELECT DISTINCT feed_id FROM articles")?;
    let mut any_own = false;
    for feed_id in stmt.query_map([], |row| row.get::<_, String>(0))? {
        let feed_id = feed_id?;
        if own.contains(&feed_id) {
            any_own = true;
        } else if local.contains(&feed_id) {
            return Ok(Owner::SomeoneElse);
        }
    }
    Ok(if any_own {
        Owner::ThisAccount
    } else {
        Owner::SomeoneElse
    })
}

/// Move a database file, with the write-ahead log SQLite keeps beside it.
fn move_database(from: &Path, to: &Path) -> Result<()> {
    if !from.exists() {
        return Ok(());
    }
    for suffix in ["-wal", "-shm"] {
        let from = with_suffix(from, suffix);
        if from.exists() {
            std::fs::rename(from, with_suffix(to, suffix))?;
        }
    }
    std::fs::rename(from, to)?;
    Ok(())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Read a `db_info` value from the databases of an account that isn't
/// running. `None` when it has none yet.
pub(crate) fn get_db_info(kind: AccountKind, key: &str) -> Result<Option<String>> {
    let path = articles_db_path(kind)?;
    if !path.exists() {
        return Ok(None);
    }
    let conn = Connection::open(path)?;
    articles::setup_schema(&conn)?;
    articles::db_info_get(&conn, key)
}

/// Write `db_info` values into the databases of an account that isn't
/// running, creating them if needed.
pub(crate) fn set_db_info(kind: AccountKind, values: &[(&str, &str)]) -> Result<()> {
    create_dir(&account_dir(kind)?)?;
    let conn = Connection::open(articles_db_path(kind)?)?;
    articles::setup_schema(&conn)?;
    for (key, value) in values {
        articles::db_info_set(&conn, key, value)?;
    }
    Ok(())
}

/// Forget what an account that isn't running learned from its previous
/// server. See `Account::forget_server_state`.
pub(crate) fn forget_server_state(kind: AccountKind) -> Result<()> {
    if !articles_db_path(kind)?.exists() {
        return Ok(());
    }
    let keys = server_state_keys(kind);
    let values: Vec<(&str, &str)> = keys.iter().map(|k| (k.as_str(), "")).collect();
    set_db_info(kind, &values)?;
    let sync_path = sync_db_path(kind)?;
    if sync_path.exists() {
        let conn = Connection::open(sync_path)?;
        crate::database::sync::setup_schema(&conn)?;
        crate::database::sync::wipe_all(&conn)?;
    }
    Ok(())
}
