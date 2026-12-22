// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Video thumbnail extraction.
//!
//! Detects YouTube / Vimeo URLs in article metadata or HTML body and resolves
//! them to a thumbnail image URL. The resolved URL flows through `ImageCache`
//! (`Kind::VideoThumb`) for the same memory + disk caching the favicon and
//! inline-image paths use.
//!
//! NetNewsWire's analog (`Modules/Articles/Sources/Articles/.../articleImage`)
//! stops at the article-image hint embedded in the feed itself; it does NOT
//! inspect feed HTML for video embeds. We extend the convention because so
//! many tech / video feeds ship items where the only useful preview lives at
//! a YouTube watch URL.
//!
//! Detection priority:
//!   1. `article.external_url` — the canonical "this article IS a video" case
//!      (YouTube channel feeds, Vimeo profile feeds).
//!   2. `article.url` — same but for clients that swap the two fields.
//!   3. `article.content_html` — first matching `<a href>` or bare URL.
//!
//! Vimeo lookups hit the public oEmbed endpoint (`/api/oembed.json`) since the
//! thumbnail URL is not deterministic from the video ID. YouTube thumbnails
//! resolve via the deterministic `i.ytimg.com` path.

use crate::models::Article;

/// Identified video source. Carries enough state to resolve a thumbnail URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoSource {
    YouTube {
        id: String,
    },
    Vimeo {
        id: String,
    },
    /// A video file the feed links or embeds directly (`<video src>`, a
    /// video enclosure): an `.mp4` on a CDN, as RSSHub's X feeds carry.
    /// Played as is, in a plain `<video>` element.
    File {
        url: String,
    },
}

impl VideoSource {
    /// Try to identify a video source from a URL. Returns `None` for URLs that
    /// don't match a recognized provider pattern.
    pub fn from_url(url: &str) -> Option<Self> {
        if let Some(id) = parse_youtube_id(url) {
            return Some(VideoSource::YouTube { id });
        }
        if let Some(id) = parse_vimeo_id(url) {
            return Some(VideoSource::Vimeo { id });
        }
        if is_video_file_url(url) {
            return Some(VideoSource::File {
                url: url.replace("&amp;", "&"),
            });
        }
        None
    }

    /// Embed URL suitable for playback in the app. YouTube uses
    /// `youtube-nocookie.com` (privacy-respecting variant that still
    /// honors video-ID lookups). Vimeo uses `player.vimeo.com`. Both
    /// add `autoplay=1` so the user doesn't have to click play twice.
    pub fn embed_url(&self) -> String {
        match self {
            VideoSource::YouTube { id } => format!(
                "https://www.youtube-nocookie.com/embed/{id}?autoplay=1&rel=0&modestbranding=1"
            ),
            VideoSource::Vimeo { id } => {
                format!("https://player.vimeo.com/video/{id}?autoplay=1")
            }
            VideoSource::File { url } => url.clone(),
        }
    }

    /// Canonical watch URL for the video, suitable for the system handler
    /// (xdg-open / mpv / browser fallback). For YouTube this is the public
    /// `youtube.com/watch?v=…` form; for Vimeo, `vimeo.com/<id>`.
    pub fn watch_url(&self) -> String {
        match self {
            VideoSource::YouTube { id } => format!("https://www.youtube.com/watch?v={id}"),
            VideoSource::Vimeo { id } => format!("https://vimeo.com/{id}"),
            VideoSource::File { url } => url.clone(),
        }
    }
}

/// The video an article is about, rather than one its text mentions: its
/// link leads to one, as in a YouTube channel's feed, or the feed encloses
/// one.
pub fn lead_video(article: &Article) -> Option<VideoSource> {
    [article.external_url.as_deref(), article.url.as_deref()]
        .into_iter()
        .flatten()
        .find_map(VideoSource::from_url)
        .or_else(|| enclosed_video(article))
}

/// Detect a primary video source for an article. Walks `external_url`, `url`,
/// then scans `content_html` / `content_text` / `summary` for the first
/// recognizable provider URL, then the enclosures. Returns `None` when
/// nothing matches.
pub fn detect_video(article: &Article) -> Option<VideoSource> {
    if let Some(url) = article.external_url.as_deref()
        && let Some(src) = VideoSource::from_url(url)
    {
        return Some(src);
    }
    if let Some(url) = article.url.as_deref()
        && let Some(src) = VideoSource::from_url(url)
    {
        return Some(src);
    }
    for body in [
        article.content_html.as_deref(),
        article.content_text.as_deref(),
        article.summary.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(src) = scan_html_for_video(body) {
            return Some(src);
        }
    }
    enclosed_video(article)
}

fn enclosed_video(article: &Article) -> Option<VideoSource> {
    article
        .attachments
        .iter()
        .find(|a| {
            a.mime_type
                .as_deref()
                .is_some_and(|m| m.to_ascii_lowercase().starts_with("video/"))
                || is_video_file_url(&a.url)
        })
        .map(|a| VideoSource::File { url: a.url.clone() })
}

/// File extensions of videos WebKit's `<video>` can be asked to play.
const VIDEO_FILE_EXTENSIONS: &[&str] = &[".mp4", ".m4v", ".webm", ".mov", ".ogv"];

/// Whether `url` is an http(s) link straight to a video file, by its
/// path's extension (the query, such as `?tag=29`, doesn't count).
fn is_video_file_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(&url.replace("&amp;", "&")) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let path = parsed.path().to_ascii_lowercase();
    VIDEO_FILE_EXTENSIONS.iter().any(|ext| path.ends_with(ext))
}

/// Deterministic YouTube thumbnail URL. Uses `hqdefault.jpg` (480×360) which
/// always exists for any valid video ID — `maxresdefault` exists only when
/// the uploader provided a high-res custom thumbnail.
pub fn youtube_thumbnail_url(id: &str) -> String {
    format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
}

/// Resolve a thumbnail URL for a `VideoSource`. YouTube returns synchronously;
/// Vimeo hits the public oEmbed endpoint (no auth required).
pub async fn thumbnail_url(client: &reqwest::Client, source: &VideoSource) -> Option<String> {
    match source {
        VideoSource::YouTube { id } => Some(youtube_thumbnail_url(id)),
        VideoSource::Vimeo { id } => fetch_vimeo_thumbnail_url(client, id).await,
        // The feed's own poster or image stands in; nothing to look up.
        VideoSource::File { .. } => None,
    }
}

async fn fetch_vimeo_thumbnail_url(client: &reqwest::Client, id: &str) -> Option<String> {
    let oembed = format!("https://vimeo.com/api/oembed.json?url=https://vimeo.com/{id}");
    let resp = client.get(&oembed).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let json: serde_json::Value = resp.json().await.ok()?;
    json.get("thumbnail_url")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// Bytes of HTML body to scan when looking for a video URL.
///
/// A video-bearing article almost always references the embed in the
/// first paragraph (lead image / "watch this:" intro) — there's no
/// realistic reason a writer would bury a YouTube link 10 KB into a
/// 100 KB essay and expect the reader-app preview to surface it. So
/// scanning more than the first ~8 KB is wasted work.
///
/// Why this matters: `scan_html_for_video` runs on every timeline row
/// bind via `spawn_video_thumbnail_fetch`. Without the cap, a feed of
/// 100 KB essays paid the full scan cost per visible row on every feed
/// change, even though every one of those scans would return None.
/// The cap turns it into ~8 KB of work per row regardless of article
/// length.
const VIDEO_SCAN_MAX_BYTES: usize = 8192;

fn scan_html_for_video(html: &str) -> Option<VideoSource> {
    // Truncate to the first VIDEO_SCAN_MAX_BYTES, backing off to a
    // valid UTF-8 char boundary so the substring slice stays sound.
    let mut limit = html.len().min(VIDEO_SCAN_MAX_BYTES);
    while limit > 0 && !html.is_char_boundary(limit) {
        limit -= 1;
    }
    let prefix = &html[..limit];
    for token in extract_url_candidates(prefix) {
        if let Some(src) = VideoSource::from_url(token) {
            return Some(src);
        }
    }
    None
}

/// Pull every `http(s)://...` substring out of an HTML blob — we don't need a
/// full HTML parser for this, just the URL tokens. Stops at the first
/// whitespace, quote, or `<` after the scheme.
fn extract_url_candidates(html: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &html[i..];
        let scheme_off = rest.find("http").unwrap_or(usize::MAX);
        if scheme_off == usize::MAX {
            break;
        }
        let start = i + scheme_off;
        let after_scheme = &html[start..];
        if !(after_scheme.starts_with("http://") || after_scheme.starts_with("https://")) {
            i = start + 4;
            continue;
        }
        let end_rel = after_scheme
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '>')
            .unwrap_or(after_scheme.len());
        out.push(&after_scheme[..end_rel]);
        i = start + end_rel;
        if end_rel == 0 {
            i += 1;
        }
    }
    out
}

fn parse_youtube_id(url: &str) -> Option<String> {
    // Matches: youtube.com/watch?v=ID, youtu.be/ID, youtube.com/embed/ID,
    // youtube-nocookie.com/embed/ID, youtube.com/shorts/ID, youtube.com/v/ID.
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let host = host.strip_prefix("m.").unwrap_or(host);
    if host == "youtu.be" {
        let id = parsed.path().trim_start_matches('/');
        return sanitize_id(id);
    }
    if host == "youtube.com" || host == "youtube-nocookie.com" {
        let path = parsed.path();
        if path == "/watch" {
            let id = parsed.query_pairs().find(|(k, _)| k == "v")?.1.into_owned();
            return sanitize_id(&id);
        }
        for prefix in ["/embed/", "/shorts/", "/v/", "/live/"] {
            if let Some(rest) = path.strip_prefix(prefix) {
                let id = rest.split('/').next().unwrap_or("");
                return sanitize_id(id);
            }
        }
    }
    None
}

fn parse_vimeo_id(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    if host != "vimeo.com" && host != "player.vimeo.com" {
        return None;
    }
    let path = parsed.path().trim_start_matches('/');
    let first = path.split('/').next().unwrap_or("");
    let candidate = if first == "video" {
        path.split('/').nth(1).unwrap_or("")
    } else {
        first
    };
    if candidate.chars().all(|c| c.is_ascii_digit()) && !candidate.is_empty() {
        Some(candidate.to_string())
    } else {
        None
    }
}

fn sanitize_id(raw: &str) -> Option<String> {
    let id: String = raw
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if id.is_empty() { None } else { Some(id) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yt(id: &str) -> Option<VideoSource> {
        Some(VideoSource::YouTube { id: id.to_string() })
    }

    fn vm(id: &str) -> Option<VideoSource> {
        Some(VideoSource::Vimeo { id: id.to_string() })
    }

    #[test]
    fn detects_youtube_watch_url() {
        assert_eq!(
            VideoSource::from_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            yt("dQw4w9WgXcQ")
        );
    }

    #[test]
    fn detects_youtu_be_short_url() {
        assert_eq!(
            VideoSource::from_url("https://youtu.be/dQw4w9WgXcQ"),
            yt("dQw4w9WgXcQ")
        );
    }

    #[test]
    fn detects_youtube_embed_url() {
        assert_eq!(
            VideoSource::from_url("https://www.youtube.com/embed/dQw4w9WgXcQ"),
            yt("dQw4w9WgXcQ")
        );
    }

    #[test]
    fn detects_youtube_shorts_url() {
        assert_eq!(
            VideoSource::from_url("https://youtube.com/shorts/dQw4w9WgXcQ?feature=share"),
            yt("dQw4w9WgXcQ")
        );
    }

    #[test]
    fn detects_youtube_nocookie_embed() {
        assert_eq!(
            VideoSource::from_url("https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ"),
            yt("dQw4w9WgXcQ")
        );
    }

    #[test]
    fn detects_vimeo_video() {
        assert_eq!(
            VideoSource::from_url("https://vimeo.com/123456789"),
            vm("123456789")
        );
    }

    #[test]
    fn detects_vimeo_player() {
        assert_eq!(
            VideoSource::from_url("https://player.vimeo.com/video/123456789"),
            vm("123456789")
        );
    }

    #[test]
    fn rejects_non_video_urls() {
        assert_eq!(
            VideoSource::from_url("https://example.com/article/123"),
            None
        );
        assert_eq!(VideoSource::from_url("not a url"), None);
        assert_eq!(VideoSource::from_url("https://vimeo.com/categories"), None);
    }

    #[test]
    fn youtube_thumb_url_is_deterministic() {
        assert_eq!(
            youtube_thumbnail_url("dQw4w9WgXcQ"),
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg"
        );
    }

    #[test]
    fn youtube_embed_url_uses_nocookie_domain() {
        let src = VideoSource::YouTube {
            id: "dQw4w9WgXcQ".into(),
        };
        let embed = src.embed_url();
        assert!(embed.contains("youtube-nocookie.com/embed/dQw4w9WgXcQ"));
        assert!(embed.contains("autoplay=1"));
    }

    #[test]
    fn vimeo_embed_url_uses_player_subdomain() {
        let src = VideoSource::Vimeo {
            id: "123456789".into(),
        };
        let embed = src.embed_url();
        assert!(embed.contains("player.vimeo.com/video/123456789"));
        assert!(embed.contains("autoplay=1"));
    }

    #[test]
    fn watch_urls_match_canonical_host() {
        assert_eq!(
            VideoSource::YouTube { id: "abc".into() }.watch_url(),
            "https://www.youtube.com/watch?v=abc"
        );
        assert_eq!(
            VideoSource::Vimeo { id: "123".into() }.watch_url(),
            "https://vimeo.com/123"
        );
    }

    #[test]
    fn extract_urls_from_html_finds_anchors() {
        let html =
            r#"<p>Check this <a href="https://www.youtube.com/watch?v=abc123XYZ_-">video</a>!</p>"#;
        let urls = extract_url_candidates(html);
        assert!(urls.iter().any(|u| u.contains("youtube.com/watch?v=")));
    }

    #[test]
    fn detect_video_finds_youtube_in_external_url() {
        let mut a = Article {
            article_id: "x".into(),
            feed_id: "f".into(),
            title: None,
            content_html: None,
            content_text: None,
            url: None,
            external_url: Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ".into()),
            summary: None,
            image_url: None,
            date_published: None,
            date_modified: None,
            authors: vec![],
            attachments: vec![],
        };
        assert_eq!(detect_video(&a), yt("dQw4w9WgXcQ"));

        a.external_url = None;
        a.content_html =
            Some(r#"<p>Watch on <a href="https://youtu.be/abc123XYZ-_">YouTube</a></p>"#.into());
        assert_eq!(detect_video(&a), yt("abc123XYZ-_"));
    }

    #[test]
    fn detect_video_returns_none_when_no_match() {
        let a = Article {
            article_id: "x".into(),
            feed_id: "f".into(),
            title: Some("Plain post".into()),
            content_html: Some("<p>Just text, no videos.</p>".into()),
            content_text: None,
            url: Some("https://example.com/post/123".into()),
            external_url: Some("https://example.com/post/123".into()),
            summary: None,
            image_url: None,
            date_published: None,
            date_modified: None,
            authors: vec![],
            attachments: vec![],
        };
        assert_eq!(detect_video(&a), None);
    }

    #[test]
    fn scan_html_for_video_only_reads_first_8kb() {
        // v1.9.1 perf cap: the scan now bails after VIDEO_SCAN_MAX_BYTES
        // (8 KB) of input. A YouTube link buried 10 KB into a 100 KB
        // essay should be intentionally missed — that's the trade we
        // make so non-video long-form articles don't pay the full
        // scan cost on every timeline-row bind.
        let mut html = String::with_capacity(110_000);
        // Pad to ~10 KB with non-URL text.
        html.push_str(&"x".repeat(10_000));
        html.push_str(" https://www.youtube.com/watch?v=dQw4w9WgXcQ ");
        // No URL in the first 8 KB of input → scan misses it.
        assert_eq!(scan_html_for_video(&html), None);
    }

    #[test]
    fn scan_html_for_video_finds_url_within_first_8kb() {
        // Sanity check the inverse: when the URL IS within the first
        // 8 KB, the scan must still find it. Otherwise the cap is
        // pessimistic and we'd be regressing video-bearing articles.
        let mut html = String::with_capacity(10_000);
        html.push_str(&"x".repeat(2_000));
        html.push_str(" https://www.youtube.com/watch?v=dQw4w9WgXcQ ");
        html.push_str(&"y".repeat(5_000));
        assert_eq!(
            scan_html_for_video(&html),
            Some(VideoSource::YouTube {
                id: "dQw4w9WgXcQ".to_string()
            })
        );
    }

    #[test]
    fn a_direct_video_file_is_a_source() {
        let url = "https://video.twimg.com/amplify_video/1/vid/avc1/3840x2160/x.mp4?tag=29";
        assert_eq!(
            VideoSource::from_url(url),
            Some(VideoSource::File { url: url.into() })
        );
        assert_eq!(
            VideoSource::from_url("https://example.com/clip.WEBM"),
            Some(VideoSource::File {
                url: "https://example.com/clip.WEBM".into()
            })
        );
        assert_eq!(VideoSource::from_url("https://example.com/page.html"), None);
        assert_eq!(VideoSource::from_url("https://example.com/mp4"), None);
        assert_eq!(VideoSource::from_url("file:///tmp/x.mp4"), None);
    }

    #[test]
    fn a_video_tag_in_the_body_is_found() {
        let html = r#"<p>Look</p><video controls="controls" poster="https://pbs.twimg.com/p.jpg" src="https://video.twimg.com/v/x.mp4?tag=29&amp;a=1"></video>"#;
        let source = scan_html_for_video(html).unwrap();
        assert_eq!(
            source.embed_url(),
            "https://video.twimg.com/v/x.mp4?tag=29&a=1"
        );
    }

    #[test]
    fn a_video_enclosure_is_found() {
        let a = Article {
            article_id: "x".into(),
            feed_id: "f".into(),
            title: None,
            content_html: Some("<p>No embed here</p>".into()),
            content_text: None,
            url: Some("https://example.com/post".into()),
            external_url: None,
            summary: None,
            image_url: None,
            date_published: None,
            date_modified: None,
            authors: vec![],
            attachments: vec![crate::models::Attachment {
                url: "https://cdn.example.com/media/42".into(),
                mime_type: Some("video/mp4".into()),
                title: None,
                size_in_bytes: None,
                duration_in_seconds: None,
            }],
        };
        let file = Some(VideoSource::File {
            url: "https://cdn.example.com/media/42".into(),
        });
        assert_eq!(detect_video(&a), file);
        assert_eq!(lead_video(&a), file);

        // One that only links to a video isn't that video.
        let linking = Article {
            content_html: Some("See https://youtu.be/dQw4w9WgXcQ".into()),
            attachments: vec![],
            ..a.clone()
        };
        assert_eq!(detect_video(&linking), yt("dQw4w9WgXcQ"));
        assert_eq!(lead_video(&linking), None);
        let on_youtube = Article {
            url: Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ".into()),
            ..linking
        };
        assert_eq!(lead_video(&on_youtube), yt("dQw4w9WgXcQ"));
    }
}
