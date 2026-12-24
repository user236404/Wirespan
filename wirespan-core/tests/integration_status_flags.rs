//! What marking articles read and starred stores and sends.
//!
//! A read change and a star change made at the same time must both stick:
//! each call read the stored pair of flags and wrote both back, so of two
//! simultaneous calls on one article the later write restored the other
//! call's old flag.

use std::sync::Arc;
use wirespan_core::database::accounts::Account;
use wirespan_core::database::delegate::{
    AccountDelegate, LocalAccountDelegate, MinifluxAccountDelegate,
};

/// Both tests share one data folder; the account kinds have their own files.
fn redirect_xdg_to_tempdir() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("wirespan-flags-{}-{}", std::process::id(), ts));
        // SAFETY: both tests come through here before anything reads the
        // environment, and only one of them gets to change it.
        unsafe {
            std::env::set_var("XDG_DATA_HOME", base.join("data"));
            std::env::set_var("XDG_CACHE_HOME", base.join("cache"));
        }
        wirespan_core::paths::ensure_dirs().expect("Failed to create XDG dirs");
    });
}

/// One account at a time, as in the app: a sync account that opens for the
/// first time looks into the local account's databases, and SQLite calls
/// them locked if they are being created just then.
async fn open_account(delegate: Arc<dyn AccountDelegate>) -> Account {
    static OPENING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one_at_a_time = OPENING.lock().await;
    Account::open(delegate).await.expect("account")
}

#[tokio::test]
async fn simultaneous_read_and_star_both_stick() {
    redirect_xdg_to_tempdir();
    let account = open_account(Arc::new(LocalAccountDelegate)).await;
    for i in 0..32 {
        let id = format!("item{i}");
        let (read, star) = tokio::join!(
            account.set_articles_read(vec![id.clone()], true),
            account.set_articles_starred(vec![id.clone()], true)
        );
        read.unwrap();
        star.unwrap();
        let flags = account
            .fetch_statuses_by_ids(vec![id.clone()])
            .await
            .unwrap();
        assert_eq!(flags.get(&id), Some(&(true, true)), "{id} lost a flag");
    }

    // An article opened from a notification is marked read just before the
    // timeline asks for its rows' flags. The answer has to have the change.
    for i in 0..32 {
        let id = format!("opened{i}");
        let (read, flags) = tokio::join!(
            account.set_articles_read(vec![id.clone()], true),
            account.fetch_statuses_after_changes(vec![id.clone()])
        );
        read.unwrap();
        assert_eq!(flags.unwrap().get(&id), Some(&(true, false)), "{id}");
    }
}

/// Only what the user changed goes to the server. Marking a starred article
/// read must not send its star, which another app may have taken off since.
#[tokio::test]
async fn a_sync_account_queues_only_the_changed_flag() {
    redirect_xdg_to_tempdir();
    let account = open_account(Arc::new(MinifluxAccountDelegate::new())).await;
    let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // From the server: a is starred, b is read.
    account
        .update_statuses_starred(ids(&["a"]), true)
        .await
        .unwrap();
    account
        .update_statuses_read(ids(&["a"]), false)
        .await
        .unwrap();
    account
        .update_statuses_read(ids(&["b"]), true)
        .await
        .unwrap();

    let changed = account
        .set_articles_read(ids(&["a", "b", "a", "new"]), true)
        .await
        .unwrap();
    assert_eq!(changed, ["a", "new"]);
    account
        .set_articles_starred(ids(&["b"]), true)
        .await
        .unwrap();

    let mut queued: Vec<(String, String, bool)> = account
        .select_sync_statuses_for_processing()
        .await
        .unwrap()
        .into_iter()
        .map(|s| (s.article_id, s.key, s.flag))
        .collect();
    queued.sort();
    assert_eq!(
        queued,
        [("a", "read"), ("b", "starred"), ("new", "read")].map(|(id, key)| (
            id.to_string(),
            key.to_string(),
            true
        ))
    );
    let flags = account
        .fetch_statuses_by_ids(ids(&["a", "b"]))
        .await
        .unwrap();
    assert_eq!(flags["a"], (true, true));
    assert_eq!(flags["b"], (true, true));
}
