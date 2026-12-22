//! Each account keeps its own articles, read and starred flags, feed
//! settings and queued status changes.

use std::sync::Arc;
use viaduct_core::database::accounts::Account;
use viaduct_core::database::articles::ArticleSource;
use viaduct_core::database::delegate::{
    AccountDelegate, LocalAccountDelegate, MinifluxAccountDelegate,
};
use viaduct_core::models::{Feed, ParsedItem};
use viaduct_core::paths::{AccountKind, account_dir, articles_db_path};

fn redirect_xdg_to_tempdir() {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::temp_dir().join(format!("viaduct-storage-{}-{}", std::process::id(), ts));
    // SAFETY: this binary holds exactly one test, so no other thread is
    // reading the environment at this point.
    unsafe {
        std::env::set_var("XDG_DATA_HOME", base.join("data"));
        std::env::set_var("XDG_CACHE_HOME", base.join("cache"));
        std::env::set_var("XDG_CONFIG_HOME", base.join("config"));
    }
    viaduct_core::paths::ensure_dirs().expect("Failed to create XDG dirs");
}

async fn open(delegate: Arc<dyn AccountDelegate>) -> Arc<Account> {
    Arc::new(Account::open(delegate).await.expect("account"))
}

fn item(id: &str) -> ParsedItem {
    ParsedItem {
        id: id.to_string(),
        title: Some(format!("Article {id}")),
        content_html: Some("<p>Body</p>".to_string()),
        content_text: None,
        url: None,
        external_url: None,
        summary: None,
        image_url: None,
        date_published: Some(jiff::Timestamp::now()),
        date_modified: None,
        authors: Vec::new(),
        attachments: Vec::new(),
    }
}

fn miniflux() -> Arc<dyn AccountDelegate> {
    Arc::new(MinifluxAccountDelegate::new())
}

async fn subscribe(account: &Account, id: &str, url: &str) {
    let feed = Feed {
        id: id.into(),
        url: url.into(),
        name: None,
        edited_name: None,
        home_page_url: None,
    };
    account
        .update_opml(|opml| {
            opml.standalone_feeds.push(feed);
            (true, ())
        })
        .await
        .unwrap();
}

async fn article_ids(account: &Account, feed_id: &str) -> Vec<String> {
    account
        .fetch_articles(
            ArticleSource::Feed(feed_id.into()),
            Default::default(),
            0,
            true,
        )
        .await
        .unwrap()
        .into_iter()
        .map(|a| a.article_id)
        .collect()
}

/// Signing in to a sync account and out again used to delete the local
/// account's articles: the databases were shared, and the start-up
/// cleanup only knew the active account's subscriptions.
#[tokio::test]
async fn signing_in_to_a_sync_account_keeps_local_articles() {
    redirect_xdg_to_tempdir();

    let local = open(Arc::new(LocalAccountDelegate)).await;
    let feed = local
        .add_feed("https://local.example/feed".into(), None, None, None)
        .await
        .unwrap();
    local
        .update_feed(feed.id.clone(), vec![item("1"), item("2")], false, 30)
        .await
        .unwrap();
    let ids = article_ids(&local, &feed.id).await;
    assert_eq!(ids.len(), 2);
    local
        .set_articles_starred(vec![ids[0].clone()], true)
        .await
        .unwrap();
    drop(local);

    // A sync account with its own subscription, started twice: the
    // second start runs the clean-up against that subscription list.
    let sync = open(miniflux()).await;
    subscribe(&sync, "7", "https://remote.example/feed").await;
    assert!(
        sync.fetch_unread_article_ids().await.unwrap().is_empty(),
        "the sync account sees the local account's unread articles"
    );
    drop(sync);
    drop(open(miniflux()).await);

    let local = open(Arc::new(LocalAccountDelegate)).await;
    assert_eq!(
        article_ids(&local, &feed.id).await.len(),
        2,
        "local articles were deleted"
    );
    let starred = local.fetch_starred_article_ids().await.unwrap();
    assert!(starred.contains(&ids[0]), "the local star was lost");
    drop(local);

    // The sign-in window saves the server's address for the account that
    // takes over at the next start, not for the one that's running.
    let local = open(Arc::new(LocalAccountDelegate)).await;
    local
        .db_info_set_for(
            AccountKind::Miniflux,
            "miniflux-endpoint",
            "https://m.example",
        )
        .await
        .unwrap();
    assert_eq!(local.db_info_get("miniflux-endpoint").await.unwrap(), None);
    drop(local);
    let sync = open(miniflux()).await;
    assert_eq!(
        sync.db_info_get("miniflux-endpoint")
            .await
            .unwrap()
            .as_deref(),
        Some("https://m.example")
    );
    drop(sync);

    a_sync_account_takes_over_the_shared_databases().await;
}

/// An install from before separate databases, with Miniflux active: its
/// articles sit in the shared files and move to the account's folder.
async fn a_sync_account_takes_over_the_shared_databases() {
    std::fs::remove_dir_all(account_dir(AccountKind::Miniflux).unwrap()).unwrap();
    let shared = open(Arc::new(LocalAccountDelegate)).await;
    let local_feed = "https://local.example/feed";
    // The old start-up clean-up left only the active account's articles.
    shared
        .update_opml(|opml| {
            opml.standalone_feeds.clear();
            (true, ())
        })
        .await
        .unwrap();
    subscribe(&shared, "other", "https://other.example/feed").await;
    drop(shared);
    let shared = open(Arc::new(LocalAccountDelegate)).await;
    assert!(article_ids(&shared, local_feed).await.is_empty());
    shared
        .update_feed("7".into(), vec![item("a"), item("b")], false, 30)
        .await
        .unwrap();
    for (key, value) in [
        ("miniflux-endpoint", "https://m.example"),
        ("miniflux-last-article-fetch", "1700000000"),
    ] {
        shared.db_info_set(key, value).await.unwrap();
    }
    drop(shared);

    let sync = open(miniflux()).await;
    assert_eq!(article_ids(&sync, "7").await.len(), 2);
    assert_eq!(
        sync.db_info_get("miniflux-endpoint")
            .await
            .unwrap()
            .as_deref(),
        Some("https://m.example")
    );
    assert!(articles_db_path(AccountKind::Miniflux).unwrap().exists());
    drop(sync);
    let local = open(Arc::new(LocalAccountDelegate)).await;
    assert!(local.fetch_unread_article_ids().await.unwrap().is_empty());
}
