// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Wirespan was originally based on Viaduct, and people who read with that move
//! over with everything they had: the first start copies Viaduct's feeds,
//! articles, stars and sync account. Viaduct's own files stay as they were.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::{env, fs, io};

use crate::error::Result;
use crate::{network::credentials, paths};

/// Viaduct's folder below each of the XDG base directories.
const FOLDER: &str = "viaduct";

/// Copy Viaduct's files, if there are any and this is the first start.
/// Call before anything creates Wirespan's own folders. Says whether
/// feeds came over.
pub fn import_files() -> Result<bool> {
    // The Inoreader app registration, for those who made one.
    let config = paths::config_dir()?;
    if let Some(old) = found("XDG_CONFIG_HOME", ".config")
        && let Err(error) = copy_once(&old, &config)
    {
        tracing::warn!(%error, "couldn't copy Viaduct's configuration");
    }
    let Some(old) = found("XDG_DATA_HOME", ".local/share") else {
        return Ok(false);
    };
    if !old.join("local.opml").exists() && !old.join("articles.sqlite").exists() {
        return Ok(false);
    }
    let copied = copy_once(&old, &paths::data_dir()?)?;
    if copied {
        tracing::info!(from = %old.display(), "copied Viaduct's feeds and articles");
    }
    Ok(copied)
}

/// Copy the logins Viaduct keeps in the keyring. The desktop may ask for
/// the keyring's password, so only call this when files came over.
pub async fn import_logins() -> Result<usize> {
    credentials::copy_logins_from(FOLDER).await
}

/// Viaduct's folder. Inside a Flatpak the XDG variables point into the
/// sandbox, so the usual place below the home folder is looked at as well.
fn found(variable: &str, below_home: &str) -> Option<PathBuf> {
    let base = |name: &str| {
        env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    [
        base(variable),
        base(&format!("HOST_{variable}")),
        base("HOME").map(|home| home.join(below_home)),
    ]
    .into_iter()
    .flatten()
    .map(|base| base.join(FOLDER))
    .find(|folder| folder.is_dir())
}

/// Copy the folder `from` to `to`, unless `to` is there already. A copy
/// that stops half-way leaves no `to`, so the next start tries again.
fn copy_once(from: &Path, to: &Path) -> io::Result<bool> {
    if to.exists() {
        return Ok(false);
    }
    let mut unfinished = to.as_os_str().to_owned();
    unfinished.push(".importing");
    let unfinished = PathBuf::from(unfinished);
    if unfinished.exists() {
        fs::remove_dir_all(&unfinished)?;
    }
    copy_folder(from, &unfinished)?;
    fs::rename(&unfinished, to)?;
    Ok(true)
}

fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else if kind.is_file() && !is_shared_memory(&entry.file_name()) {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// SQLite's index into its write-ahead log. It belongs to the running
/// processes, and SQLite makes a new one from the log.
fn is_shared_memory(name: &OsStr) -> bool {
    name.as_encoded_bytes().ends_with(b".sqlite-shm")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = env::temp_dir().join(format!("wirespan-import-{name}-{}", std::process::id()));
        fs::remove_dir_all(&folder).ok();
        fs::create_dir_all(&folder).expect("a temporary folder");
        folder
    }

    #[test]
    fn everything_comes_over_once_and_the_original_stays() {
        let base = folder("once");
        let (old, new) = (base.join("viaduct"), base.join("wirespan"));
        fs::create_dir_all(old.join("accounts/freshrss")).unwrap();
        fs::write(old.join("local.opml"), "<opml/>").unwrap();
        fs::write(old.join("articles.sqlite"), "db").unwrap();
        fs::write(old.join("articles.sqlite-wal"), "log").unwrap();
        fs::write(old.join("articles.sqlite-shm"), "index").unwrap();
        fs::write(old.join("accounts/freshrss/sync.sqlite"), "sync").unwrap();

        assert!(copy_once(&old, &new).unwrap());
        let read = |name: &str| fs::read_to_string(new.join(name)).ok();
        assert_eq!(read("local.opml").as_deref(), Some("<opml/>"));
        assert_eq!(read("articles.sqlite-wal").as_deref(), Some("log"));
        assert_eq!(read("articles.sqlite-shm"), None);
        assert_eq!(
            read("accounts/freshrss/sync.sqlite").as_deref(),
            Some("sync")
        );
        assert!(old.join("local.opml").exists());

        // The next start keeps what Wirespan has by then.
        fs::write(new.join("local.opml"), "<opml>mine</opml>").unwrap();
        assert!(!copy_once(&old, &new).unwrap());
        assert_eq!(read("local.opml").as_deref(), Some("<opml>mine</opml>"));
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn a_copy_that_was_cut_short_starts_over() {
        let base = folder("again");
        let (old, new) = (base.join("viaduct"), base.join("wirespan"));
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("local.opml"), "<opml/>").unwrap();
        fs::create_dir_all(base.join("wirespan.importing")).unwrap();
        fs::write(base.join("wirespan.importing/half"), "").unwrap();

        assert!(copy_once(&old, &new).unwrap());
        assert!(new.join("local.opml").exists());
        assert!(!new.join("half").exists());
        assert!(!base.join("wirespan.importing").exists());
        fs::remove_dir_all(base).ok();
    }
}
