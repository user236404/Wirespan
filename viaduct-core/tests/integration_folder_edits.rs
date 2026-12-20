//! Renaming and deleting a folder (the sidebar's Rename and Delete, as
//! in NetNewsWire) on a local account.

use std::sync::Arc;
use tokio::sync::mpsc;
use viaduct_core::database::accounts::Account;
use viaduct_core::database::delegate::{AccountDelegate, LocalAccountDelegate};
use viaduct_core::database::opml::{OpmlFile, parse_opml};
use viaduct_core::database::worker::{spawn_db_worker, spawn_sync_worker};

fn redirect_xdg_to_tempdir() {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::temp_dir().join(format!("viaduct-folders-{}-{}", std::process::id(), ts));
    // SAFETY: this binary holds exactly one test, so no other thread is
    // reading the environment at this point.
    unsafe {
        std::env::set_var("XDG_DATA_HOME", base.join("data"));
        std::env::set_var("XDG_CACHE_HOME", base.join("cache"));
    }
    viaduct_core::paths::ensure_dirs().expect("Failed to create XDG dirs");
}

fn on_disk() -> OpmlFile {
    let xml = std::fs::read_to_string(viaduct_core::paths::opml_path().unwrap()).unwrap();
    parse_opml(&xml).unwrap()
}

fn folder_urls(opml: &OpmlFile, name: &str) -> Option<Vec<String>> {
    opml.folders
        .iter()
        .find(|f| f.name == name)
        .map(|f| f.feeds.iter().map(|feed| feed.url.clone()).collect())
}

#[tokio::test]
async fn folders_are_renamed_and_deleted_with_their_feeds() {
    redirect_xdg_to_tempdir();
    let (db_tx, db_rx) = mpsc::channel(256);
    spawn_db_worker(db_rx).expect("db worker");
    let (sync_tx, sync_rx) = mpsc::channel(256);
    spawn_sync_worker(sync_rx).expect("sync worker");
    let account = Arc::new(
        Account::new_with_delegate(
            db_tx,
            None,
            sync_tx,
            Arc::new(LocalAccountDelegate) as Arc<dyn AccountDelegate>,
        )
        .await
        .expect("account"),
    );

    let a = "https://a.example/feed".to_string();
    let b = "https://b.example/feed".to_string();
    let c = "https://c.example/feed".to_string();
    account
        .add_feed(a.clone(), None, None, Some("News".into()))
        .await
        .unwrap();
    account
        .add_feed(b.clone(), None, None, Some("News".into()))
        .await
        .unwrap();
    account
        .add_feed(c.clone(), None, None, Some("Tech".into()))
        .await
        .unwrap();

    // Rename keeps the feeds; the name is trimmed.
    assert!(
        account
            .rename_folder("News", "  World ".into())
            .await
            .unwrap()
    );
    let opml = on_disk();
    assert_eq!(folder_urls(&opml, "News"), None);
    assert_eq!(
        folder_urls(&opml, "World"),
        Some(vec![a.clone(), b.clone()])
    );

    // Nothing changes for an empty name, the same name, a name another
    // folder has, or a folder that isn't there.
    assert!(!account.rename_folder("World", "   ".into()).await.unwrap());
    assert!(
        !account
            .rename_folder("World", "World".into())
            .await
            .unwrap()
    );
    assert!(!account.rename_folder("World", "Tech".into()).await.unwrap());
    assert!(!account.rename_folder("Gone", "Other".into()).await.unwrap());
    assert_eq!(folder_urls(&on_disk(), "Tech"), Some(vec![c.clone()]));

    // Delete takes the folder and its feeds, and leaves the rest.
    assert!(account.remove_folder("World").await.unwrap());
    let opml = on_disk();
    assert_eq!(folder_urls(&opml, "World"), None);
    assert_eq!(folder_urls(&opml, "Tech"), Some(vec![c.clone()]));
    assert!(opml.standalone_feeds.is_empty());
    assert!(!account.remove_folder("World").await.unwrap());

    // An empty folder can be deleted too.
    assert!(account.create_folder("Empty".into()).await.unwrap());
    assert!(account.remove_folder("Empty").await.unwrap());
    assert_eq!(folder_urls(&on_disk(), "Empty"), None);
}
