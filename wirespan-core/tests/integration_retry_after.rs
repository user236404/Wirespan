//! A server's `Retry-After` can hold any number. An absurd one used to
//! overflow the date arithmetic: the download task died, and the refresh
//! that was waiting for it never finished.

use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use wirespan_core::network::fetcher::Fetcher;

async fn spawn_server(retry_after: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = [0u8; 4096];
            let _ = socket.read(&mut request).await;
            let response = format!(
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: {retry_after}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });
    port
}

#[tokio::test]
async fn an_absurd_retry_after_does_not_hang_the_refresh() {
    let port = spawn_server("9223372036854775807").await;
    let url = format!("http://127.0.0.1:{port}/feed");
    let fetcher = Fetcher::new();
    let result = tokio::time::timeout(Duration::from_secs(5), fetcher.fetch(&url, None, None))
        .await
        .expect("the fetch never finished")
        .expect("a 429 is a response, not a failure");
    assert_eq!(result.status, 429);

    // The host still gets its rest, for a day at most.
    let refused = tokio::time::timeout(Duration::from_secs(5), fetcher.fetch(&url, None, None))
        .await
        .expect("the second fetch never finished");
    let error = refused.expect_err("the host asked for a pause").to_string();
    assert!(error.contains("rate limited"), "{error}");
}
