// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

use std::fs::File;
use std::io::Write;
use std::path::Path;

/// Replace the file at `path` with `contents`: write a temp file beside
/// it, fsync that, then rename it into place. A crash or power cut leaves
/// either the old file or the new one, never an empty or cut-off one (the
/// rename alone doesn't guarantee that). Blocking; call it off the GTK
/// thread.
pub fn write_atomically(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    replace(path, contents, true)
}

/// The same for a file that can be fetched again: it doesn't wait for the
/// disk, so a power cut can leave it empty.
pub(crate) fn write_cache_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    replace(path, contents, false)
}

fn replace(path: &Path, contents: &[u8], sync: bool) -> std::io::Result<()> {
    let mut temp_name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("not a file path"))?
        .to_os_string();
    temp_name.push(".tmp");
    let temp_path = path.with_file_name(temp_name);

    let written = File::create(&temp_path).and_then(|mut temp| {
        temp.write_all(contents)?;
        if sync {
            temp.sync_all()?;
        }
        drop(temp);
        std::fs::rename(&temp_path, path)
    });
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temp_path);
        return Err(e);
    }
    if sync
        && let Some(dir) = path.parent()
        && let Ok(dir) = File::open(dir)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_the_file_and_leaves_no_temp_file() {
        let dir = std::env::temp_dir().join(format!("wirespan-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("list.opml");
        write_atomically(&path, b"first").unwrap();
        write_atomically(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
