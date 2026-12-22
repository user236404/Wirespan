// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

use std::env;
use std::path::PathBuf;

use crate::error::{Result, ViaductError};
use crate::network::inoreader::ReaderAPIVariant;

const APP_DIR: &str = "viaduct";

pub fn data_dir() -> Result<PathBuf> {
    Ok(xdg_home("XDG_DATA_HOME", ".local/share")?.join(APP_DIR))
}

pub fn cache_dir() -> Result<PathBuf> {
    Ok(xdg_home("XDG_CACHE_HOME", ".cache")?.join(APP_DIR))
}

/// v4.4.3 — user config root (`$XDG_CONFIG_HOME/viaduct`). Hosts the
/// optional Inoreader app-registration file.
pub fn config_dir() -> Result<PathBuf> {
    Ok(xdg_home("XDG_CONFIG_HOME", ".config")?.join(APP_DIR))
}

/// Optional Inoreader app-registration file: `{"app_id": "…", "app_key":
/// "…"}`. The pair every Reader-API request must carry; see
/// `network::inoreader::inoreader_app_credentials` for the full
/// resolution chain.
pub fn inoreader_app_config_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("inoreader.json"))
}

/// The subscription list for one account kind: `local.opml` for the local
/// account, `inoreader.opml` / `miniflux.opml` / `freshrss.opml` /
/// `bazqux.opml` / `theoldreader.opml` for the sync accounts. Each
/// account has its own file because a sync account's reconcile is
/// server-authoritative: sharing `local.opml` meant signing in to a sync
/// account replaced the local subscriptions with the server's list.
pub fn account_opml_path(kind: AccountKind) -> Result<PathBuf> {
    Ok(data_dir()?.join(format!("{}.opml", kind.file_stem())))
}

/// Which backend an account syncs with; picks its subscription file and
/// its databases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountKind {
    Local,
    Inoreader,
    Miniflux,
    FreshRSS,
    BazQux,
    TheOldReader,
}

impl AccountKind {
    /// The kind of a Reader API account.
    pub fn for_reader_api(variant: ReaderAPIVariant) -> Self {
        match variant {
            ReaderAPIVariant::Inoreader => Self::Inoreader,
            ReaderAPIVariant::FreshRSS => Self::FreshRSS,
            ReaderAPIVariant::BazQux => Self::BazQux,
            ReaderAPIVariant::TheOldReader => Self::TheOldReader,
        }
    }

    /// The Reader API service behind this kind, or `None` for the local
    /// and Miniflux accounts.
    pub fn reader_api_variant(self) -> Option<ReaderAPIVariant> {
        match self {
            Self::Local | Self::Miniflux => None,
            Self::Inoreader => Some(ReaderAPIVariant::Inoreader),
            Self::FreshRSS => Some(ReaderAPIVariant::FreshRSS),
            Self::BazQux => Some(ReaderAPIVariant::BazQux),
            Self::TheOldReader => Some(ReaderAPIVariant::TheOldReader),
        }
    }

    /// The name this kind's files carry.
    fn file_stem(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Inoreader => "inoreader",
            Self::Miniflux => "miniflux",
            Self::FreshRSS => "freshrss",
            Self::BazQux => "bazqux",
            Self::TheOldReader => "theoldreader",
        }
    }
}

/// The folder holding one account's databases: the data folder itself for
/// the local account, `accounts/<service>/` for a sync account.
///
/// Every account used to share one set of databases, though the start-up
/// clean-up, the unread and starred reconcile and the queue of status
/// changes each assume that everything in them belongs to the active
/// account. Signing in to a sync account deleted the local account's
/// articles and stars.
pub fn account_dir(kind: AccountKind) -> Result<PathBuf> {
    Ok(match kind {
        AccountKind::Local => data_dir()?,
        kind => data_dir()?.join("accounts").join(kind.file_stem()),
    })
}

/// v2.7.0 — JSON store for user-defined Smart Feeds. Sits beside the
/// OPML in the same data dir; the schema version is part of the file
/// payload, not the path.
pub fn smart_feeds_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("smart-feeds.json"))
}

pub fn articles_db_path(kind: AccountKind) -> Result<PathBuf> {
    Ok(account_dir(kind)?.join("articles.sqlite"))
}

pub fn feed_settings_db_path(kind: AccountKind) -> Result<PathBuf> {
    Ok(account_dir(kind)?.join("feed-settings.sqlite"))
}

pub fn sync_db_path(kind: AccountKind) -> Result<PathBuf> {
    Ok(account_dir(kind)?.join("sync.sqlite"))
}

pub fn favicon_cache_dir() -> Result<PathBuf> {
    Ok(cache_dir()?.join("favicons"))
}

pub fn image_cache_dir() -> Result<PathBuf> {
    Ok(cache_dir()?.join("images"))
}

pub fn video_thumb_cache_dir() -> Result<PathBuf> {
    Ok(cache_dir()?.join("video-thumbs"))
}

pub fn fonts_dir() -> Result<PathBuf> {
    Ok(xdg_home("XDG_DATA_HOME", ".local/share")?
        .join("fonts")
        .join(APP_DIR))
}

/// The user icon-theme root (`$XDG_DATA_HOME/icons`). Bundled sidebar
/// glyphs install into its `hicolor/scalable/apps` subtree so they
/// resolve through the standard fallback chain.
pub fn icons_dir() -> Result<PathBuf> {
    Ok(xdg_home("XDG_DATA_HOME", ".local/share")?.join("icons"))
}

pub fn ensure_dirs() -> Result<()> {
    for dir in [
        data_dir()?,
        cache_dir()?,
        config_dir()?,
        favicon_cache_dir()?,
        image_cache_dir()?,
        video_thumb_cache_dir()?,
        fonts_dir()?,
    ] {
        std::fs::create_dir_all(&dir).map_err(|source| ViaductError::CreateDir {
            path: dir.clone(),
            source,
        })?;
    }
    Ok(())
}

fn xdg_home(var: &str, fallback_under_home: &str) -> Result<PathBuf> {
    if let Ok(value) = env::var(var)
        && !value.is_empty()
    {
        return Ok(PathBuf::from(value));
    }
    let home = env::var("HOME").map_err(|_| ViaductError::MissingHome)?;
    Ok(PathBuf::from(home).join(fallback_under_home))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn with_env<F: FnOnce()>(vars: &[(&str, Option<&str>)], f: F) {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved: Vec<_> = vars.iter().map(|(k, _)| (*k, env::var(k).ok())).collect();
        for (k, v) in vars {
            match v {
                Some(val) => unsafe { env::set_var(k, val) },
                None => unsafe { env::remove_var(k) },
            }
        }
        f();
        for (k, original) in saved {
            match original {
                Some(val) => unsafe { env::set_var(k, val) },
                None => unsafe { env::remove_var(k) },
            }
        }
    }

    #[test]
    fn data_dir_honors_xdg_data_home() {
        with_env(&[("XDG_DATA_HOME", Some("/tmp/xdg-data"))], || {
            assert_eq!(data_dir().unwrap(), PathBuf::from("/tmp/xdg-data/viaduct"));
        });
    }

    #[test]
    fn cache_dir_honors_xdg_cache_home() {
        with_env(&[("XDG_CACHE_HOME", Some("/tmp/xdg-cache"))], || {
            assert_eq!(
                cache_dir().unwrap(),
                PathBuf::from("/tmp/xdg-cache/viaduct")
            );
        });
    }

    #[test]
    fn sync_accounts_keep_their_databases_apart() {
        with_env(&[("XDG_DATA_HOME", Some("/tmp/xdg-data"))], || {
            // The local account's files stay where they have always been.
            assert_eq!(
                articles_db_path(AccountKind::Local).unwrap(),
                PathBuf::from("/tmp/xdg-data/viaduct/articles.sqlite")
            );
            assert_eq!(
                account_opml_path(AccountKind::Local).unwrap(),
                PathBuf::from("/tmp/xdg-data/viaduct/local.opml")
            );
            assert_eq!(
                sync_db_path(AccountKind::FreshRSS).unwrap(),
                PathBuf::from("/tmp/xdg-data/viaduct/accounts/freshrss/sync.sqlite")
            );
        });
    }

    #[test]
    fn data_dir_falls_back_to_home() {
        with_env(
            &[("XDG_DATA_HOME", None), ("HOME", Some("/home/testuser"))],
            || {
                assert_eq!(
                    data_dir().unwrap(),
                    PathBuf::from("/home/testuser/.local/share/viaduct")
                );
            },
        );
    }

    #[test]
    fn empty_xdg_var_falls_back_to_home() {
        with_env(
            &[
                ("XDG_DATA_HOME", Some("")),
                ("HOME", Some("/home/testuser")),
            ],
            || {
                assert_eq!(
                    data_dir().unwrap(),
                    PathBuf::from("/home/testuser/.local/share/viaduct")
                );
            },
        );
    }
}
