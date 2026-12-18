// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Which image stands for an article in the timeline: a port of
//! NetNewsWire's `ArticleThumbnailFinder` (Modules/Images), with its
//! `SignificantImageFilter` and `HTMLImageParser` (Modules/RSParser/HTML).
//!
//! Sources, in order: the article's image, its first significant image
//! attachment, then the first few significant images in its HTML. Tracking
//! pixels, share buttons, emoji, avatars and placeholders are skipped, as
//! are images too small or too narrow to be thumbnails. Viaduct's articles
//! have no separate thumbnail link, so NetNewsWire's small and large modes
//! try the same sources here.
//!
//! Pure functions; [`super::thumbnails`] loads the images and remembers
//! the ones that failed.

use url::Url;

use crate::models::{Article, Attachment};

/// `SignificantImageFilter.minimumDimension`: narrower or shorter images
/// aren't thumbnails.
pub const MINIMUM_DIMENSION: u32 = 64;
/// `SignificantImageFilter.maximumAspectRatio`.
pub const MAXIMUM_ASPECT_RATIO: f64 = 6.0;
/// `ArticleThumbnailFinder.maxHTMLThumbnailURLsPerArticle`: HTML images
/// kept per article, so one that fails falls through to the next.
const MAX_HTML_IMAGES: usize = 3;
/// `ImageParserDelegate.preferredSrcsetWidth`: wide enough for a timeline
/// thumbnail at its largest.
const PREFERRED_SRCSET_WIDTH: f64 = 1200.0;

/// The article's thumbnail candidates, best first, none repeated.
pub fn candidates(article: &Article) -> Vec<String> {
    let mut urls = Vec::new();
    let mut push = |url: String| {
        if !urls.contains(&url) {
            urls.push(url);
        }
    };
    if let Some(image) = article.image_url.as_deref().and_then(normalized)
        && is_significant(&image, None, None, None, None)
    {
        push(image);
    }
    if let Some(attachment) = article
        .attachments
        .iter()
        .find(|a| is_image(a) && is_significant(&a.url, None, None, None, None))
    {
        push(attachment.url.clone());
    }
    let html = article
        .content_html
        .as_deref()
        .or(article.summary.as_deref())
        .unwrap_or("");
    let base = article
        .url
        .as_deref()
        .or(article.external_url.as_deref())
        .and_then(|u| Url::parse(u).ok());
    for url in significant_image_urls(html, base.as_ref(), MAX_HTML_IMAGES) {
        push(url);
    }
    urls
}

/// `Attachment.displayMedium == .image`: an image MIME type, or with no
/// MIME type an image file extension. (Viaduct's parser records Media RSS
/// thumbnails as attachments without one.)
fn is_image(attachment: &Attachment) -> bool {
    if let Some(mime) = attachment.mime_type.as_deref() {
        let mime = mime.to_ascii_lowercase();
        if mime.starts_with("image/") {
            return true;
        }
        if mime.starts_with("audio/") || mime.starts_with("video/") {
            return false;
        }
    }
    const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "heic", "avif"];
    Url::parse(&attachment.url).ok().is_some_and(|url| {
        let file = url.path().rsplit('/').next().unwrap_or("");
        file.rsplit_once('.')
            .is_some_and(|(_, ext)| IMAGE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
    })
}

/// `ArticleThumbnailFinder.normalizedURLString`: spaces encoded.
fn normalized(link: &str) -> Option<String> {
    let link = link.trim();
    (!link.is_empty()).then(|| link.replace(' ', "%20"))
}

// ---- SignificantImageFilter ------------------------------------------

/// `htmlClass` is an `<img>`'s `class`; `enclosing_link` the `href` of the
/// `<a>` it's inside.
pub fn is_significant(
    url: &str,
    width: Option<u32>,
    height: Option<u32>,
    html_class: Option<&str>,
    enclosing_link: Option<&str>,
) -> bool {
    has_significant_dimensions(width, height)
        && !is_blocked_url(url)
        && !has_decorative_class(html_class)
        && !is_sharing_link(enclosing_link)
}

pub fn has_significant_dimensions(width: Option<u32>, height: Option<u32>) -> bool {
    if width.is_some_and(|w| w < MINIMUM_DIMENSION) || height.is_some_and(|h| h < MINIMUM_DIMENSION)
    {
        return false;
    }
    match (width, height) {
        (Some(w), Some(h)) => {
            f64::from(w.max(h)) / f64::from(w.min(h).max(1)) <= MAXIMUM_ASPECT_RATIO
        }
        _ => true,
    }
}

type HostAndPathPrefix = (&'static str, &'static str);

const DECORATIVE_CLASSES: &[&str] = &["emoji", "wp-smiley"];
/// File names, without extension, of tracking pixels and placeholders.
const BLOCKED_FILE_NAMES: &[&str] = &["1x1", "blank", "pixel", "spacer", "transparent"];
/// Path components of open- and click-tracking URLs.
const BLOCKED_PATH_COMPONENTS: &[&str] = &["open", "track"];
/// A URL ending in one of these isn't blocked by its path components. GIF
/// isn't one: it's the usual format of tracking pixels.
const PHOTO_EXTENSIONS: &[&str] = &["avif", "heic", "jpeg", "jpg", "png", "webp"];
/// Share buttons, badges, tracking pixels. Hosts include subdomains.
const BLOCKED_IMAGE_PREFIXES: &[HostAndPathPrefix] = &[
    ("addtoany.com", "/"),
    ("feedburner.com", "/"),
    ("feeds.wordpress.com", "/"),
    ("pixel.wp.com", "/"),
    ("s.w.org", "/images/core/emoji/"),
    ("s0.wp.com", "/i/blank.jpg"),
    ("stats.wordpress.com", "/"),
];
const PLACEHOLDER_IMAGE_PREFIXES: &[HostAndPathPrefix] = &[(
    "boston.com",
    "/wp-content/themes/bdc-2020/assets/images/feed-placeholder.png",
)];
/// Share endpoints.
const SHARING_LINK_PREFIXES: &[HostAndPathPrefix] = &[
    ("addtoany.com", "/"),
    ("bsky.app", "/intent/"),
    ("digg.com", "/submit"),
    ("facebook.com", "/dialog/"),
    ("facebook.com", "/share"),
    ("flipboard.com", "/bookmarklet"),
    ("getpocket.com", "/save"),
    ("linkedin.com", "/cws/share"),
    ("linkedin.com", "/sharearticle"),
    ("linkedin.com", "/sharing/"),
    ("news.ycombinator.com", "/submitlink"),
    ("pinterest.com", "/pin/create"),
    ("reddit.com", "/submit"),
    ("shareaholic.com", "/"),
    ("sharethis.com", "/"),
    ("t.me", "/share"),
    ("threads.net", "/intent/"),
    ("tumblr.com", "/share"),
    ("tumblr.com", "/widgets/share"),
    ("twitter.com", "/intent/"),
    ("twitter.com", "/share"),
    ("whatsapp.com", "/send"),
    ("x.com", "/intent/"),
    ("x.com", "/share"),
];

fn matches(host: &str, path: &str, prefixes: &[HostAndPathPrefix]) -> bool {
    prefixes.iter().any(|(h, p)| {
        (host == *h || host.strip_suffix(h).is_some_and(|rest| rest.ends_with('.')))
            && path.starts_with(p)
    })
}

/// Host (lowercase) and path (lowercase, percent-decoded) of a URL.
fn host_and_path(url: &Url) -> Option<(String, String)> {
    let host = url.host_str()?.to_ascii_lowercase();
    let path = percent_decode(url.path()).to_lowercase();
    Some((host, path))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A site's stand-in for an article with no image of its own.
pub fn is_placeholder(url: &str) -> bool {
    Url::parse(url)
        .ok()
        .and_then(|u| host_and_path(&u))
        .is_some_and(|(host, path)| matches(&host, &path, PLACEHOLDER_IMAGE_PREFIXES))
}

fn is_blocked_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return true;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return true;
    }
    let Some((host, path)) = host_and_path(&parsed) else {
        return true;
    };
    let file = path.rsplit('/').next().unwrap_or("");
    let (stem, extension) = match file.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, ext),
        _ => (file, ""),
    };
    if extension == "svg" || BLOCKED_FILE_NAMES.contains(&stem) {
        return true;
    }
    if !PHOTO_EXTENSIONS.contains(&extension)
        && path
            .split('/')
            .any(|component| BLOCKED_PATH_COMPONENTS.contains(&component))
    {
        return true;
    }
    if matches(&host, &path, BLOCKED_IMAGE_PREFIXES)
        || matches(&host, &path, PLACEHOLDER_IMAGE_PREFIXES)
    {
        return true;
    }
    // `MediaRSS.isGravatar`.
    (host == "gravatar.com" || host.ends_with(".gravatar.com")) && path.starts_with("/avatar/")
}

/// Includes `mailto:`, the usual target of an email-this-article button.
fn is_sharing_link(link: Option<&str>) -> bool {
    let Some(parsed) = link.and_then(|l| Url::parse(l).ok()) else {
        return false;
    };
    if parsed.scheme() == "mailto" {
        return true;
    }
    host_and_path(&parsed).is_some_and(|(host, path)| matches(&host, &path, SHARING_LINK_PREFIXES))
}

fn has_decorative_class(class: Option<&str>) -> bool {
    class.is_some_and(|c| {
        c.split_whitespace()
            .any(|name| DECORATIVE_CLASSES.contains(&name.to_lowercase().as_str()))
    })
}

// ---- HTMLImageParser -------------------------------------------------

/// Absolute URLs of significant `<img>`s, resolved against `base`, in
/// document order, none repeated, at most `maximum`.
pub fn significant_image_urls(html: &str, base: Option<&Url>, maximum: usize) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    let mut enclosing_link: Option<String> = None;
    if maximum == 0 {
        return urls;
    }
    scan(html, |tag| {
        match tag {
            Tag::End(name) => {
                if name.eq_ignore_ascii_case("a") {
                    enclosing_link = None;
                }
            }
            Tag::Start(name, attributes) => {
                let attr = |key: &str| {
                    attributes
                        .iter()
                        .find(|(k, _)| k == key)
                        .map(|(_, v)| v.as_str())
                };
                if name.eq_ignore_ascii_case("a") {
                    enclosing_link = resolved(attr("href"), base);
                    return true;
                }
                if !name.eq_ignore_ascii_case("img") {
                    return true;
                }
                let style = style_properties(attr("style"));
                let style_value = |key: &str| {
                    style
                        .iter()
                        .find(|(k, _)| k == key)
                        .map(|(_, v)| v.as_str())
                };
                if attr("hidden").is_some()
                    || style_value("display").is_some_and(|d| d.starts_with("none"))
                {
                    return true;
                }
                // CSS overrides the attributes.
                let width =
                    pixel_dimension(style_value("width")).or(pixel_dimension(attr("width")));
                let height =
                    pixel_dimension(style_value("height")).or(pixel_dimension(attr("height")));
                // Before resolving any URL: tracking pixels are common.
                if !has_significant_dimensions(width, height) {
                    return true;
                }
                let class = attr("class");
                let mut sources: Vec<String> = ["data-lazy-srcset", "data-srcset"]
                    .iter()
                    .filter_map(|k| attr(k).and_then(preferred_srcset_candidate))
                    .collect();
                sources.extend(
                    ["data-lazy-src", "data-src", "data-original"]
                        .iter()
                        .filter_map(|k| attr(k).map(str::to_owned)),
                );
                sources.extend(attr("srcset").and_then(preferred_srcset_candidate));
                sources.extend(attr("src").map(str::to_owned));
                for source in sources {
                    let Some(url) = resolved(Some(&source), base) else {
                        continue;
                    };
                    if is_significant(&url, width, height, class, enclosing_link.as_deref()) {
                        if !urls.contains(&url) {
                            urls.push(url);
                        }
                        return urls.len() < maximum;
                    }
                }
            }
        }
        true
    });
    urls
}

/// Absolute, or `None` for an empty string or a `data:` URL.
fn resolved(url: Option<&str>, base: Option<&Url>) -> Option<String> {
    let url = url?.trim();
    if url.is_empty()
        || url
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        return None;
    }
    let parsed = match base {
        Some(base) => base.join(url).ok()?,
        None => Url::parse(url).ok()?,
    };
    Some(parsed.to_string())
}

/// The narrowest URL with a width descriptor of at least
/// [`PREFERRED_SRCSET_WIDTH`]; otherwise the one with the largest width or
/// density. No descriptor counts as `1x`.
fn preferred_srcset_candidate(srcset: &str) -> Option<String> {
    let mut narrowest_wide_enough: Option<(&str, f64)> = None;
    let mut largest: Option<(&str, f64)> = None;
    let mut rest = srcset;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if rest.is_empty() {
            break;
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let mut url = &rest[..end];
        rest = &rest[end..];
        // A URL ending in a comma has no descriptor.
        let mut descriptor = "";
        if url.ends_with(',') {
            url = url.trim_end_matches(',');
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            descriptor = &rest[..end];
            rest = &rest[end..];
        }
        // A descriptor can have a second part, as in `400w 300h`.
        let size_descriptor = descriptor.split_whitespace().next().unwrap_or("");
        let size = size_descriptor
            .get(..size_descriptor.len().saturating_sub(1))
            .and_then(|n| n.parse::<f64>().ok())
            .unwrap_or(1.0);
        if url.is_empty() {
            continue;
        }
        if size_descriptor.ends_with('w')
            && size >= PREFERRED_SRCSET_WIDTH
            && narrowest_wide_enough.is_none_or(|(_, s)| size < s)
        {
            narrowest_wide_enough = Some((url, size));
        }
        if largest.is_none_or(|(_, s)| size > s) {
            largest = Some((url, size));
        }
    }
    narrowest_wide_enough
        .or(largest)
        .map(|(url, _)| url.to_owned())
}

/// Lowercase names and values from a `style` attribute.
fn style_properties(style: Option<&str>) -> Vec<(String, String)> {
    style
        .unwrap_or("")
        .split(';')
        .filter_map(|declaration| {
            let (name, value) = declaration.split_once(':')?;
            Some((name.trim().to_lowercase(), value.trim().to_lowercase()))
        })
        .collect()
}

/// `"300"` and `"300px"` are pixel dimensions; percentages and other
/// units are not.
fn pixel_dimension(value: Option<&str>) -> Option<u32> {
    let value = value?.trim().to_lowercase();
    value.strip_suffix("px").unwrap_or(&value).parse().ok()
}

// ---- A small HTML tag scanner ----------------------------------------

enum Tag<'a> {
    /// Name as written; attributes with lowercase names and decoded values.
    Start(&'a str, Vec<(String, String)>),
    End(&'a str),
}

/// Calls `on_tag` for each start and end tag until it returns false.
/// Skips comments, doctypes and the contents of raw-text elements.
fn scan<'a>(html: &'a str, mut on_tag: impl FnMut(Tag<'a>) -> bool) {
    let bytes = html.as_bytes();
    let mut i = 0;
    while let Some(offset) = html[i..].find('<') {
        i += offset;
        let rest = &html[i..];
        if rest.starts_with("<!--") {
            i += rest.find("-->").map_or(rest.len(), |end| end + 3);
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            i += rest.find('>').map_or(rest.len(), |end| end + 1);
            continue;
        }
        let closing = rest.starts_with("</");
        let name_start = i + if closing { 2 } else { 1 };
        if !bytes.get(name_start).is_some_and(u8::is_ascii_alphabetic) {
            i += 1;
            continue;
        }
        let mut j = name_start;
        while j < bytes.len()
            && !matches!(
                bytes[j],
                b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'/' | b'>'
            )
        {
            j += 1;
        }
        let name = &html[name_start..j];
        if closing {
            i = j + html[j..].find('>').map_or(html.len() - j, |end| end + 1);
            if !on_tag(Tag::End(name)) {
                return;
            }
            continue;
        }
        let (attributes, end) = attributes(html, j);
        i = end;
        if !on_tag(Tag::Start(name, attributes)) {
            return;
        }
        // Raw text: no tags inside.
        if ["script", "style", "textarea", "title"]
            .iter()
            .any(|raw| name.eq_ignore_ascii_case(raw))
        {
            let close = format!("</{}", name.to_ascii_lowercase());
            let lower = html[i..].to_ascii_lowercase();
            i += lower.find(&close).unwrap_or(lower.len());
        }
    }
}

/// Attributes from `start` to the tag's `>`, and the index after it.
fn attributes(html: &str, start: usize) -> (Vec<(String, String)>, usize) {
    let bytes = html.as_bytes();
    let mut attributes = Vec::new();
    let mut i = start;
    loop {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            return (attributes, i);
        }
        if bytes[i] == b'>' {
            return (attributes, i + 1);
        }
        let name_start = i;
        while i < bytes.len()
            && !matches!(bytes[i], b'=' | b'>' | b'/')
            && !bytes[i].is_ascii_whitespace()
        {
            i += 1;
        }
        let name = html[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if bytes.get(i) == Some(&b'=') {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            match bytes.get(i) {
                Some(&quote @ (b'"' | b'\'')) => {
                    let value_start = i + 1;
                    let end = html[value_start..]
                        .find(quote as char)
                        .map_or(html.len(), |e| value_start + e);
                    value = decode_entities(&html[value_start..end]);
                    i = (end + 1).min(html.len());
                }
                _ => {
                    let value_start = i;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    value = decode_entities(&html[value_start..i]);
                }
            }
        }
        if !name.is_empty() {
            attributes.push((name, value));
        }
    }
}

/// The character references attribute values use in practice.
fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest[..rest.len().min(12)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "lt" => Some('<'),
            "gt" => Some('>'),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(html: &str) -> Vec<String> {
        let base = Url::parse("https://example.com/posts/1").unwrap();
        significant_image_urls(html, Some(&base), 3)
    }

    #[test]
    fn dimensions_follow_the_filter() {
        assert!(has_significant_dimensions(None, None));
        assert!(has_significant_dimensions(Some(64), Some(64)));
        assert!(!has_significant_dimensions(Some(63), None));
        assert!(!has_significant_dimensions(Some(700), Some(100)));
        assert!(has_significant_dimensions(Some(600), Some(100)));
    }

    #[test]
    fn pixels_buttons_and_avatars_are_blocked() {
        for url in [
            "https://example.com/1x1.gif",
            "https://example.com/images/spacer.png",
            "https://example.com/logo.svg",
            "https://example.com/email/open/123",
            "https://feeds.feedburner.com/~ff/x?d=1",
            "https://pixel.wp.com/b.gif",
            "https://s.w.org/images/core/emoji/14.0.0/72x72/1f600.png",
            "https://secure.gravatar.com/avatar/abc?s=96",
            "data:image/png;base64,AAAA",
            "ftp://example.com/a.jpg",
        ] {
            assert!(!is_significant(url, None, None, None, None), "{url}");
        }
        // A photo extension overrides a tracking-looking path.
        assert!(is_significant(
            "https://example.com/track/photo.jpg",
            None,
            None,
            None,
            None
        ));
        assert!(is_placeholder(
            "https://www.boston.com/wp-content/themes/bdc-2020/assets/images/feed-placeholder.png"
        ));
    }

    #[test]
    fn html_images_resolve_in_order_and_skip_the_insignificant() {
        let html = r#"
            <p><img src="/a.jpg" width="1" height="1"></p>
            <!-- <img src="/commented.jpg"> -->
            <script>var s = "<img src='/scripted.jpg'>";</script>
            <img class="wp-smiley" src="/smile.png">
            <a href="https://twitter.com/intent/tweet?u=x"><img src="/share.png"></a>
            <img src="/hero.jpg?w=800&amp;h=600" alt="Hero">
            <img style="display: none" src="/hidden.jpg">
            <img src=/b.png>
            <img src="/hero.jpg?w=800&h=600">
            <img data-src="/lazy.jpg" src="/placeholder-lazy.gif">
            <img src="/fourth.jpg">
        "#;
        assert_eq!(
            urls(html),
            [
                "https://example.com/hero.jpg?w=800&h=600",
                "https://example.com/b.png",
                "https://example.com/lazy.jpg",
            ]
        );
    }

    #[test]
    fn srcset_prefers_the_narrowest_wide_enough() {
        assert_eq!(
            preferred_srcset_candidate("a.jpg 640w, b.jpg 1280w, c.jpg 2400w").as_deref(),
            Some("b.jpg")
        );
        assert_eq!(
            preferred_srcset_candidate("a.jpg 1x, b.jpg 2x").as_deref(),
            Some("b.jpg")
        );
        assert_eq!(
            preferred_srcset_candidate("a.jpg, b.jpg 640w").as_deref(),
            Some("b.jpg")
        );
        assert_eq!(
            urls(r#"<img srcset="/s.jpg 400w, /l.jpg 1600w" src="/x.jpg">"#),
            ["https://example.com/l.jpg"]
        );
    }

    #[test]
    fn candidates_put_the_articles_own_image_first() {
        let article = Article {
            article_id: "a".into(),
            feed_id: "f".into(),
            title: None,
            content_html: Some(r#"<img src="https://example.com/in-body.jpg">"#.into()),
            content_text: None,
            url: Some("https://example.com/post".into()),
            external_url: None,
            summary: None,
            image_url: Some("https://example.com/lead image.jpg".into()),
            date_published: None,
            date_modified: None,
            authors: Vec::new(),
            attachments: vec![Attachment {
                url: "https://example.com/attached.png".into(),
                mime_type: Some("image/png".into()),
                title: None,
                size_in_bytes: None,
                duration_in_seconds: None,
            }],
        };
        assert_eq!(
            candidates(&article),
            [
                "https://example.com/lead%20image.jpg",
                "https://example.com/attached.png",
                "https://example.com/in-body.jpg",
            ]
        );
    }

    #[test]
    fn attachments_without_a_mime_type_go_by_extension() {
        let attachment = |url: &str, mime: Option<&str>| Attachment {
            url: url.into(),
            mime_type: mime.map(str::to_owned),
            title: None,
            size_in_bytes: None,
            duration_in_seconds: None,
        };
        assert!(is_image(&attachment("https://e.com/a/240/x.JPG", None)));
        assert!(is_image(&attachment("https://e.com/x", Some("image/jpeg"))));
        assert!(!is_image(&attachment("https://e.com/x.mp3", None)));
        assert!(!is_image(&attachment(
            "https://e.com/x.jpg",
            Some("audio/mpeg")
        )));
        assert!(!is_image(&attachment("https://e.com/x", None)));
    }

    #[test]
    fn entities_decode_in_attribute_values() {
        assert_eq!(decode_entities("a&amp;b&#38;c&#x26;d"), "a&b&c&d");
        assert_eq!(decode_entities("fish & chips"), "fish & chips");
    }
}
