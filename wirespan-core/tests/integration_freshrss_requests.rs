//! The Reader API client against a loopback server that answers the
//! way FreshRSS's `/api/greader.php` does: ClientLogin, the edit token,
//! the subscription and tag lists, the unread ids and the item contents.
//! Synthetic credentials only.

use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use wirespan_core::network::inoreader::{
    ConditionalGetHeaders, ItemIDType, ReaderAPICaller, ReaderAPIVariant,
};

const AUTH: &str = "alice/8e6845e089457af25303abc6f53356eb60bdb5f8";
const EDIT_TOKEN: &str = "8e6845e089457af25303abc6f53356eb60bdb5f8ZZZZZZZZZZZZZZZZZ";

/// One request as the server saw it.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    target: String,
    headers: String,
    body: String,
}

/// FreshRSS's answer to one request, or a 404 for anything it doesn't
/// serve under `/api/greader.php`.
fn answer(seen: &Seen) -> (u16, &'static str, String) {
    let path = seen.target.split('?').next().unwrap_or_default();
    let authorized = seen.headers.contains(&format!(
        "authorization: googlelogin auth={}",
        AUTH.to_ascii_lowercase()
    ));
    let Some(path) = path.strip_prefix("/api/greader.php") else {
        return (404, "text/plain", "not found".into());
    };
    match path {
        "/accounts/ClientLogin" => {
            if seen.body.contains("Email=alice") && seen.body.contains("Passwd=api-password") {
                (
                    200,
                    "text/plain",
                    format!("SID={AUTH}\nLSID=null\nAuth={AUTH}\n"),
                )
            } else {
                (401, "text/plain", "Error=BadAuthentication\n".into())
            }
        }
        _ if !authorized => (401, "text/plain", "Unauthorized!".into()),
        "/reader/api/0/token" => (200, "text/plain", format!("{EDIT_TOKEN}\n")),
        "/reader/api/0/subscription/list" => (
            200,
            "application/json",
            r#"{"subscriptions":[{"id":"feed/2","title":"Example Blog","categories":[{"id":"user/-/label/Tech","label":"Tech"}],"url":"https://blog.example/feed.xml","htmlUrl":"https://blog.example/","iconUrl":""},{"id":"feed/3","title":"Uncategorized Feed","categories":[],"url":"https://other.example/rss","htmlUrl":"https://other.example/","iconUrl":""}]}"#.into(),
        ),
        "/reader/api/0/tag/list" => (
            200,
            "application/json",
            r#"{"tags":[{"id":"user/-/state/com.google/starred"},{"id":"user/-/label/Tech","type":"folder","unread_count":1}]}"#.into(),
        ),
        // Not what FreshRSS does: page after page with no end.
        "/reader/api/0/stream/items/ids" if seen.target.contains("starred") => (
            200,
            "application/json",
            r#"{"itemRefs":[{"id":"312840"}],"continuation":"312840"}"#.into(),
        ),
        "/reader/api/0/stream/items/ids" => (
            200,
            "application/json",
            r#"{"itemRefs":[{"id":"312840"}]}"#.into(),
        ),
        "/reader/api/0/stream/items/contents" => {
            if !seen.body.contains(&format!("T={EDIT_TOKEN}")) {
                return (401, "text/plain", "Unauthorized!".into());
            }
            (
                200,
                "application/json",
                r#"{"id":"user/-/state/com.google/reading-list","updated":1700000100,"items":[{"id":"tag:google.com,2005:reader/item/000000000004c608","crawlTimeMsec":"1700000000000","timestampUsec":"1700000000000000","published":1700000000,"title":"Hello, FreshRSS","summary":{"content":"<p>First article.</p>"},"alternate":[{"href":"https://blog.example/hello"}],"categories":["user/-/state/com.google/reading-list","user/-/label/Tech"],"origin":{"streamId":"feed/2","htmlUrl":"https://blog.example/","title":"Example Blog"},"author":"Alice"}]}"#.into(),
            )
        }
        _ => (404, "text/plain", "not found".into()),
    }
}

/// A server answering every connection with [`answer`], recording what
/// it was sent. Returns the base address the user would type.
async fn freshrss() -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let log_for_server = log.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let log = log_for_server.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(&mut socket);
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).await.unwrap_or(0) == 0 {
                    return;
                }
                let mut parts = request_line.split_whitespace();
                let method = parts.next().unwrap_or_default().to_string();
                let target = parts.next().unwrap_or_default().to_string();
                let mut headers = String::new();
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(value) = lower.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    headers.push_str(&lower);
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).await.unwrap();
                let seen = Seen {
                    method,
                    target,
                    headers,
                    body: String::from_utf8_lossy(&body).into_owned(),
                };
                let (status, content_type, reply_body) = answer(&seen);
                log.lock().unwrap().push(seen);
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply_body}",
                    reply_body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    (base, log)
}

#[tokio::test]
async fn freshrss_login_subscriptions_and_first_articles() {
    let (base, log) = freshrss().await;
    let caller = ReaderAPICaller::with_endpoint(ReaderAPIVariant::FreshRSS, Some(&base));

    // ClientLogin at the API path under the base the user typed.
    let auth = caller
        .validate_credentials("alice", "api-password")
        .await
        .expect("login");
    assert_eq!(auth, AUTH);

    let subscriptions = caller
        .retrieve_subscriptions(&auth, &ConditionalGetHeaders::default())
        .await
        .expect("subscription list")
        .items
        .expect("a list, not a 304");
    assert_eq!(subscriptions.len(), 2);
    assert_eq!(subscriptions[0].feed_id, "feed/2");
    assert_eq!(subscriptions[0].title, "Example Blog");
    assert_eq!(subscriptions[0].categories[0].id, "user/-/label/Tech");

    let tags = caller
        .retrieve_tags(&auth, &ConditionalGetHeaders::default())
        .await
        .expect("tag list")
        .items
        .expect("a list, not a 304");
    assert!(tags.iter().any(|t| t.id == "user/-/label/Tech"));

    // The first sync's article fetch: unread ids, then their contents.
    let unread = caller
        .retrieve_item_ids(&auth, ItemIDType::Unread)
        .await
        .expect("unread ids");
    assert_eq!(unread, vec!["312840".to_string()]);
    let entries = caller
        .retrieve_entries(&auth, &unread)
        .await
        .expect("contents");
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.unique_id_for(ReaderAPIVariant::FreshRSS), "312840");
    assert_eq!(entry.title.as_deref(), Some("Hello, FreshRSS"));
    assert_eq!(entry.origin.stream_id.as_deref(), Some("feed/2"));

    let seen = log.lock().unwrap().clone();
    for request in &seen {
        assert!(
            request.target.starts_with("/api/greader.php/"),
            "{request:?}"
        );
        // FreshRSS gets no Inoreader app registration.
        assert!(!request.headers.contains("appid:"), "{request:?}");
        assert!(!request.headers.contains("appkey:"), "{request:?}");
    }
    let contents = seen
        .iter()
        .find(|r| r.target.contains("/stream/items/contents"))
        .expect("contents request");
    assert_eq!(contents.method, "POST");
    // The id goes out in its long hex form.
    assert!(
        contents
            .body
            .contains("i=tag%3Agoogle.com%2C2005%3Areader%2Fitem%2F000000000004c608"),
        "{}",
        contents.body
    );
    let ids = seen
        .iter()
        .find(|r| r.target.contains("/stream/items/ids"))
        .expect("ids request");
    assert!(
        ids.target
            .contains("xt=user%2F-%2Fstate%2Fcom.google%2Fread"),
        "{}",
        ids.target
    );
}

#[tokio::test]
async fn freshrss_rejected_login_is_an_auth_error() {
    let (base, _log) = freshrss().await;
    let caller = ReaderAPICaller::with_endpoint(ReaderAPIVariant::FreshRSS, Some(&base));
    let err = caller
        .validate_credentials("alice", "wrong")
        .await
        .expect_err("a rejected login");
    assert!(
        matches!(
            err,
            wirespan_core::error::WirespanError::Network(wirespan_core::error::NetworkError::Auth(
                _
            ))
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn freshrss_api_url_typed_in_full_is_used_as_is() {
    let (base, log) = freshrss().await;
    let caller = ReaderAPICaller::with_endpoint(
        ReaderAPIVariant::FreshRSS,
        Some(&format!("{base}/api/greader.php")),
    );
    caller
        .validate_credentials("alice", "api-password")
        .await
        .expect("login");
    let seen = log.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].target, "/api/greader.php/accounts/ClientLogin");
}

/// A server whose list never ends used to keep the sync going, and its
/// memory growing, until Wirespan was closed.
#[tokio::test]
async fn an_endless_item_list_is_an_error() {
    let (base, log) = freshrss().await;
    let caller = ReaderAPICaller::with_endpoint(ReaderAPIVariant::FreshRSS, Some(&base));

    let ids = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        caller.retrieve_item_ids(AUTH, ItemIDType::Starred),
    )
    .await
    .expect("the sync goes on");
    assert!(ids.is_err());

    // Ids that can't be sent make no request at all.
    let before = log.lock().unwrap().len();
    let entries = caller
        .retrieve_entries(AUTH, &["not-a-number".to_string()])
        .await
        .expect("nothing to fetch");
    assert!(entries.is_empty());
    assert_eq!(log.lock().unwrap().len(), before);
}
