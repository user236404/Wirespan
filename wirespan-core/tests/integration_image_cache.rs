//! The image cache asks a server once: for images wanted by several rows at
//! the same time, and for ones that turned out not to exist. Loopback only.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use wirespan_core::network::ImageCache;
use wirespan_core::network::cache::cache_filename;

/// Answers every request with `status` and `body` after a short wait, and
/// counts the requests.
async fn serve(status: &'static str, body: &'static [u8]) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/icon.png", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            counter.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                while reader.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
                    line.clear();
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                socket.write_all(body).await.unwrap();
            });
        }
    });
    (url, requests)
}

/// An empty cache in a directory of its own.
fn cache(name: &str) -> (ImageCache, std::path::PathBuf) {
    static RUNTIME: Once = Once::new();
    RUNTIME.call_once(|| {
        wirespan_core::init_runtime(tokio::runtime::Runtime::new().unwrap());
    });
    let dir = std::env::temp_dir().join(format!("wirespan-images-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cache = ImageCache::new(dir.join("favicons"), dir.join("images"));
    (cache, dir)
}

#[tokio::test]
async fn rows_that_want_the_same_image_share_one_download() {
    let (url, requests) = serve("200 OK", b"GIF89a").await;
    let (cache, dir) = cache("shared");
    let (a, b, c) = tokio::join!(cache.image(&url), cache.image(&url), cache.image(&url));
    for bytes in [a, b, c] {
        assert_eq!(bytes.as_deref(), Some(&b"GIF89a"[..]));
    }
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    // From memory, then from disk.
    assert!(cache.image(&url).await.is_some());
    cache.clear_memory();
    assert!(cache.image(&url).await.is_some());
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_missing_image_is_not_asked_for_again() {
    let (url, requests) = serve("404 Not Found", b"").await;
    let (cache, _) = cache("missing");
    assert!(cache.favicon(&url).await.is_none());
    assert!(cache.favicon(&url).await.is_none());
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    // Until the window was closed to the background and opened again.
    cache.clear_memory();
    assert!(cache.favicon(&url).await.is_none());
    assert_eq!(requests.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_web_page_is_not_kept_as_an_image() {
    let (url, _) = serve("200 OK", b"<!DOCTYPE html><title>Not found</title>").await;
    let (cache, dir) = cache("page");
    assert!(cache.image(&url).await.is_none());
    assert!(!dir.join("images").join(cache_filename(&url)).exists());
}

#[tokio::test]
async fn using_an_image_keeps_it_from_the_clean_up() {
    let (cache, dir) = cache("used");
    let url = "http://127.0.0.1:1/old.png";
    let path = dir.join("images").join(cache_filename(url));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"GIF89a").unwrap();
    let old = SystemTime::now() - Duration::from_secs(90 * 86400);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .and_then(|file| file.set_modified(old))
        .unwrap();

    assert!(cache.image(url).await.is_some());
    let removed = wirespan_core::network::cache_sweep::sweep_by_age(&dir.join("images"), 60);
    assert_eq!(removed, 0);
    std::fs::remove_dir_all(dir).unwrap();
}
