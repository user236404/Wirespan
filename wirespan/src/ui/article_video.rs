// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Videos in the article, played where they stand as NetNewsWire plays
//! them, and in a window of their own when popped out.
//!
//! A feed's `<video>`, and a YouTube or Vimeo frame, becomes a picture
//! with a play button ([`take_out`], [`put_back`]). Nothing is fetched but
//! the picture until it is clicked. The click goes through the article's
//! link interceptor to `ArticlePaneView`, which has `article_video.js` put
//! a player over the picture ([`command`]).
//!
//! The article's page stays locked down. Its content policy lets media and
//! the two sites' players load but no script, the sanitizer drops every
//! player a feed brings, and JavaScript is on only while one of Wirespan's
//! own is in the page ([`unlock`], [`lock`]): WebKit runs no event handler
//! without it, not even the app's.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use serde::{Deserialize, Serialize};
use webkit6::prelude::*;

use crate::network::video_thumbs::{VideoSource, youtube_thumbnail_url};
use crate::ui::article_renderer::{self, encode_image_url};

/// The picture's style, for the article's page.
pub const STYLE: &str = include_str!("article_video.css");
/// The player. It takes a [`command`].
const PLAYER_SCRIPT: &str = include_str!("article_video.js");
/// The script world the player lives in, and where it reports to
/// ([`Message`]). No page script can reach either.
const WORLD: &str = "wirespan-article";
const HANDLER: &str = "wirespanVideo";
/// The `target` of the link on a video's picture, by which the link
/// interceptor knows it.
pub const TARGET: &str = "wirespan-video";

/// The address pages with a player load under, and so the `Referer` the
/// player's frame sends: an HTTPS URL whose host is the app id, which is
/// how YouTube asks apps that embed its player from a WebView to identify
/// themselves (YouTube API Services, Required Minimum Functionality:
/// "Identification through the HTTP Referer"). Since 2025 the embedded
/// player refuses to start without one, showing "Error 153: Video player
/// configuration error". The frame's `strict-origin-when-cross-origin`
/// policy sends only this origin, never a path.
pub fn page_origin() -> String {
    format!(
        "https://{}/",
        crate::preferences::APP_ID.to_ascii_lowercase()
    )
}

// ---- The picture -----------------------------------------------------------

/// A video in an article's HTML.
#[derive(Clone, Debug, PartialEq)]
pub struct Video {
    pub source: VideoSource,
    poster: Option<String>,
    /// Width over height, where the feed says.
    ratio: Option<f64>,
    looped: bool,
    /// Seconds in, where a frame's address says to start there.
    start: u32,
}

impl Video {
    pub fn new(source: VideoSource) -> Self {
        let poster = match &source {
            VideoSource::YouTube { id } => Some(youtube_thumbnail_url(id)),
            VideoSource::Vimeo { .. } | VideoSource::File { .. } => None,
        };
        Self {
            source,
            poster,
            ratio: None,
            looped: false,
            start: 0,
        }
    }

    /// The video with the shape it turned out to have.
    pub fn shaped(self, ratio: f64, looped: bool) -> Self {
        Self {
            ratio: (0.2..=5.0).contains(&ratio).then_some(ratio),
            looped,
            ..self
        }
    }

    fn is_embed(&self) -> bool {
        !matches!(self.source, VideoSource::File { .. })
    }

    /// The video as it stands in a page before it plays.
    fn markup(&self) -> String {
        let mut attributes = String::new();
        if self.is_embed() {
            attributes += &format!(
                " data-player=\"{}\"",
                article_renderer::escape_html(&self.source.embed_url())
            );
        }
        if self.start > 0 {
            attributes += &format!(" data-start=\"{}\"", self.start);
        }
        if self.looped {
            attributes += " data-loop=\"\"";
        }
        // A file's picture gives the box its shape when the feed doesn't.
        let ratio = self
            .ratio
            .or_else(|| (self.is_embed() || self.poster.is_none()).then_some(16.0 / 9.0));
        if let Some(ratio) = ratio {
            attributes += &format!(" style=\"--ratio: {ratio:.4}\"");
        }
        let picture = self.poster.as_deref().map_or_else(String::new, |poster| {
            format!("<img src=\"{}\" alt=\"\">", encode_image_url(poster))
        });
        format!(
            "<span class=\"wirespan-video\"{attributes}><a href=\"{}\" target=\"{TARGET}\" \
             aria-label=\"Play Video\">{picture}</a></span>",
            article_renderer::escape_html(&self.source.watch_url()),
        )
    }
}

/// What stands for video number `n` while the sanitizer runs: characters
/// no text uses. One a feed brought itself could only show a video twice.
fn placeholder(n: usize) -> String {
    format!("\u{e000}video {n}\u{e001}")
}

/// Take the videos Wirespan can play out of an article's HTML, leaving
/// [`placeholder`]s. Relative addresses are already resolved.
pub fn take_out(html: &str) -> (Cow<'_, str>, Vec<Video>) {
    let lower = html.to_ascii_lowercase();
    let mut videos = Vec::new();
    let mut out = String::new();
    let mut at = 0;
    let mut from = 0;
    while let Some((start, name)) = ["video", "iframe"]
        .into_iter()
        .filter_map(|name| Some((from + lower[from..].find(&format!("<{name}"))?, name)))
        .min()
    {
        from = start + 1 + name.len();
        // `<videos>` or the like isn't one.
        if lower[from..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-') {
            continue;
        }
        let Some(tag_end) = lower[start..].find('>').map(|i| start + i + 1) else {
            break;
        };
        // The element runs to its closing tag; one without is just itself.
        let close = lower[tag_end..]
            .find(&format!("</{name}"))
            .map_or(tag_end, |i| tag_end + i);
        let end = match lower[close..].find('>') {
            Some(i) if close > tag_end || lower[close..].starts_with("</") => close + i + 1,
            _ => tag_end,
        };
        let (tag, inner) = (&html[start..tag_end], &html[tag_end..close]);
        let video = match name {
            "video" => file_video(tag, inner),
            _ => framed_video(tag),
        };
        out.push_str(&html[at..start]);
        if let Some(video) = video {
            out.push_str(&placeholder(videos.len()));
            videos.push(video);
        }
        at = end;
        from = end;
    }
    if at == 0 {
        return (Cow::Borrowed(html), videos);
    }
    out.push_str(&html[at..]);
    (Cow::Owned(out), videos)
}

/// Put the videos [`take_out`] took into the sanitized HTML.
pub fn put_back(mut html: String, videos: &[Video]) -> String {
    for (n, video) in videos.iter().enumerate() {
        html = html.replace(&placeholder(n), &video.markup());
    }
    html
}

/// The body with `lead` at its top: the video of an article that is one,
/// such as an item of a YouTube channel's feed. A body that already shows
/// a video stays as it is.
pub fn with_lead(body: String, lead: Option<&VideoSource>) -> String {
    let Some(lead) = lead else {
        return body;
    };
    if !take_out(&body).1.is_empty() {
        return body;
    }
    let address = article_renderer::escape_html(&lead.embed_url());
    let lead = match lead {
        VideoSource::File { .. } => format!("<video src=\"{address}\"></video>"),
        _ => format!("<iframe src=\"{address}\"></iframe>"),
    };
    lead + &article_renderer::extract_body_fragment(&body)
}

/// A `<video>`: its own address or its first source's.
fn file_video(tag: &str, inner: &str) -> Option<Video> {
    let source = attribute_value(tag, "src").or_else(|| {
        let start = inner.to_ascii_lowercase().find("<source")?;
        let end = start + inner[start..].find('>')? + 1;
        attribute_value(&inner[start..end], "src")
    });
    let url = source.filter(|url| is_web(url))?;
    Some(Video {
        poster: attribute_value(tag, "poster").filter(|url| is_web(url)),
        ratio: ratio(tag),
        looped: has_attribute(tag, "loop"),
        ..Video::new(VideoSource::File { url })
    })
}

/// A YouTube or Vimeo player's `<iframe>`.
fn framed_video(tag: &str) -> Option<Video> {
    let mut address = attribute_value(tag, "src").or_else(|| attribute_value(tag, "data-src"))?;
    if address.starts_with("//") {
        address.insert_str(0, "https:");
    }
    let source = VideoSource::from_url(&address)?;
    match &source {
        VideoSource::File { .. } => return None,
        // A playlist, which has no video of its own to show.
        VideoSource::YouTube { id } if id == "videoseries" => return None,
        _ => {}
    }
    let start = url::Url::parse(&address)
        .ok()?
        .query_pairs()
        .find(|(name, _)| name == "start")
        .and_then(|(_, seconds)| seconds.parse().ok())
        .unwrap_or(0);
    Some(Video {
        ratio: ratio(tag),
        start,
        ..Video::new(source)
    })
}

fn is_web(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// Width over height from the tag's attributes, unless they are missing,
/// percentages or make no sense for a video.
fn ratio(tag: &str) -> Option<f64> {
    let side = |name| {
        let value = attribute_value(tag, name)?;
        let value = value.trim();
        value
            .strip_suffix("px")
            .unwrap_or(value)
            .parse::<f64>()
            .ok()
    };
    let ratio = side("width")? / side("height")?;
    (0.2..=5.0).contains(&ratio).then_some(ratio)
}

/// Whether a start tag has the attribute `name`, with or without a value.
fn has_attribute(tag: &str, name: &str) -> bool {
    tag.trim_end_matches(['>', '/'])
        .split_ascii_whitespace()
        .skip(1)
        .any(|part| {
            part.split('=')
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
}

/// An attribute's value in one start tag.
fn attribute_value(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name).map(|i| from + i) {
        from = i + name.len();
        let before_ok = lower[..i]
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_whitespace());
        let rest = lower[from..].trim_start();
        if !before_ok || !rest.starts_with('=') {
            continue;
        }
        let value_at = tag.len() - rest.len() + 1;
        let value = tag[value_at..].trim_start();
        let (text, _) = match value.chars().next()? {
            q @ ('"' | '\'') => {
                let body = &value[1..];
                (body.split(q).next()?, ())
            }
            _ => (
                value
                    .split(|c: char| c.is_ascii_whitespace() || c == '>')
                    .next()?,
                (),
            ),
        };
        return (!text.is_empty()).then(|| text.replace("&amp;", "&"));
    }
    None
}

// ---- The player ------------------------------------------------------------

/// How far a video is and how it plays, handed from the article to the
/// video's own window and back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Playback {
    pub time: f64,
    pub paused: bool,
    pub volume: f64,
    pub muted: bool,
    pub rate: f64,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            time: 0.0,
            paused: false,
            volume: 1.0,
            muted: false,
            rate: 1.0,
        }
    }
}

/// What a player tells the app.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Message {
    /// Open the video in a window of its own.
    PopOut {
        href: String,
        embed: bool,
        ratio: f64,
        #[serde(rename = "loop")]
        looped: bool,
        #[serde(flatten)]
        playback: Playback,
    },
    /// Take it back into the article.
    PopIn,
    /// Where the video in its own window is.
    State(Playback),
    /// Open the address in the browser: the video can't play here.
    Open { href: String },
}

/// Hear what the players in `view` have to say.
pub fn listen(view: &webkit6::WebView, heard: impl Fn(Message) + 'static) {
    let Some(content) = view.user_content_manager() else {
        return;
    };
    content.connect_script_message_received(Some(HANDLER), move |_, value| {
        match serde_json::from_str(&value.to_str()) {
            Ok(message) => heard(message),
            Err(error) => tracing::warn!(%error, "video player sent an unknown message"),
        }
    });
    if !content.register_script_message_handler(HANDLER, Some(WORLD)) {
        tracing::warn!("video player's messages can't be received");
    }
}

/// Run one of the player script's commands; `done` gets its answer.
pub fn command(
    view: &webkit6::WebView,
    command: &serde_json::Value,
    done: impl FnOnce(&str) + 'static,
) {
    view.evaluate_javascript(
        &format!("({PLAYER_SCRIPT})({command})"),
        Some(WORLD),
        None,
        None::<&gio::Cancellable>,
        move |result| match result {
            Ok(answer) => done(&answer.to_str()),
            Err(error) => {
                tracing::warn!(%error, "video player failed");
                done("none");
            }
        },
    );
}

/// Let the article's page run a player. YouTube's and Vimeo's (`embed`)
/// need the scripts of their own page, in its frame, and its storage,
/// which is the article's in-memory session's. The article itself has no
/// script to run: its content policy allows none.
pub fn unlock(view: &webkit6::WebView, embed: bool) {
    let Some(settings) = webkit6::prelude::WebViewExt::settings(view) else {
        return;
    };
    settings.set_enable_javascript(true);
    settings.set_media_playback_requires_user_gesture(false);
    if embed {
        settings.set_enable_javascript_markup(true);
        settings.set_enable_html5_local_storage(true);
    }
}

/// Undo [`unlock`].
pub fn lock(view: &webkit6::WebView) {
    article_renderer::apply_locked_down_settings(view);
}

/// Put `view` in a box and give a video in it the whole screen when it
/// asks. WebKit would make the window around it full screen, sidebar and
/// all, so the view moves to a window of its own until the video is done.
pub fn stage(view: &webkit6::WebView) -> gtk::Box {
    let stage = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stage.append(view);
    let screen = Rc::new(RefCell::new(None::<gtk::Window>));

    view.connect_enter_fullscreen(glib::clone!(
        #[weak]
        stage,
        #[strong]
        screen,
        #[upgrade_or]
        false,
        move |view| {
            if screen.borrow().is_some() {
                return false;
            }
            let home = stage.root().and_downcast::<gtk::Window>();
            let monitor = home
                .as_ref()
                .and_then(|window| window.surface())
                .and_then(|surface| gdk::Display::monitor_at_surface(&surface.display(), &surface));
            stage.remove(view);
            let window = gtk::Window::builder()
                .title("Video")
                .decorated(false)
                .child(view)
                .build();
            window.set_transient_for(home.as_ref());
            // Closing it leaves full screen, which brings the view back.
            window.connect_close_request(glib::clone!(
                #[weak]
                view,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_| {
                    view.evaluate_javascript(
                        "document.exitFullscreen(); 0",
                        Some(WORLD),
                        None,
                        None::<&gio::Cancellable>,
                        |_| {},
                    );
                    glib::Propagation::Stop
                }
            ));
            match monitor {
                Some(monitor) => window.fullscreen_on_monitor(&monitor),
                None => window.fullscreen(),
            }
            window.present();
            view.grab_focus();
            screen.replace(Some(window));
            false
        }
    ));
    view.connect_leave_fullscreen(glib::clone!(
        #[weak]
        stage,
        #[upgrade_or]
        false,
        move |view| {
            if let Some(window) = screen.take() {
                window.set_child(gtk::Widget::NONE);
                stage.append(view);
                window.destroy();
                view.grab_focus();
            }
            false
        }
    ));
    stage
}

// ---- The video's own window ------------------------------------------------

/// A video in a window of its own.
pub struct VideoWindow {
    window: gtk::Window,
    /// The address its picture links to.
    href: String,
    playback: Rc<RefCell<Playback>>,
    /// Whether the video goes on in the article as it was, once this
    /// closes, rather than waiting there.
    play_on: Rc<Cell<bool>>,
}

impl VideoWindow {
    /// Open `video` over `parent`, playing from where `playback` says.
    /// With `home` set it came out of the article on display and offers
    /// to go back. `closed` gets where it had got to, paused unless it is
    /// to play on in the article.
    pub fn open(
        parent: Option<&gtk::Window>,
        title: &str,
        video: &Video,
        playback: Playback,
        home: bool,
        closed: impl FnOnce(Playback) + 'static,
    ) -> Self {
        // The window opens to play: WebKit's default lets only silent
        // media start by itself.
        let policies = webkit6::WebsitePolicies::builder()
            .autoplay(webkit6::AutoplayPolicy::Allow)
            .build();
        let view = webkit6::WebView::builder()
            .website_policies(&policies)
            .hexpand(true)
            .vexpand(true)
            .build();
        if let Some(settings) = webkit6::prelude::WebViewExt::settings(&view) {
            settings.set_javascript_can_access_clipboard(false);
            settings.set_javascript_can_open_windows_automatically(false);
            settings.set_enable_offline_web_application_cache(false);
            settings.set_enable_developer_extras(false);
            settings.set_enable_back_forward_navigation_gestures(false);
            settings.set_enable_fullscreen(true);
            settings.set_media_playback_requires_user_gesture(false);
        }
        article_renderer::install_link_interceptor(&view);

        let (width, height) = window_size(video.ratio.unwrap_or(16.0 / 9.0));
        let window = gtk::Window::builder()
            .title(title)
            .default_width(width)
            .default_height(height)
            .build();
        // Not modal, so the articles stay usable, but above them.
        window.set_transient_for(parent);
        // The header bar is the window's title bar. Packed into the
        // content instead, the desktop drew its own above it.
        window.set_titlebar(Some(&gtk::HeaderBar::new()));
        crate::nnw::glass::frame_video(&window, &stage(&view));
        crate::ui::close_on_escape(&window);

        let playback = Rc::new(RefCell::new(playback));
        let play_on = Rc::new(Cell::new(false));
        listen(
            &view,
            glib::clone!(
                #[weak]
                window,
                #[strong]
                playback,
                #[strong]
                play_on,
                move |message| match message {
                    Message::State(now) => {
                        playback.replace(now);
                    }
                    Message::PopIn => {
                        play_on.set(true);
                        window.close();
                    }
                    Message::Open { href } => open_in_browser(&window, &href),
                    Message::PopOut { .. } => {}
                }
            ),
        );

        let play = serde_json::json!({
            "name": "play",
            "href": video.source.watch_url(),
            "options": { "popped": true, "home": home, "state": *playback.borrow() },
        });
        view.connect_load_changed(move |view, event| {
            if event == webkit6::LoadEvent::Finished {
                command(view, &play, |_| {});
            }
        });
        view.load_html(&window_page(video), Some(&page_origin()));

        // Stop the sound with the window, by ending its web process.
        let closed = Cell::new(Some(closed));
        window.connect_close_request(glib::clone!(
            #[strong]
            playback,
            #[strong]
            play_on,
            move |_| {
                view.load_uri("about:blank");
                view.try_close();
                if let Some(closed) = closed.take() {
                    let mut playback = playback.borrow().clone();
                    playback.paused |= !play_on.get();
                    closed(playback);
                }
                glib::Propagation::Proceed
            }
        ));
        window.present();
        Self {
            window,
            href: video.source.watch_url(),
            playback,
            play_on,
        }
    }

    /// Whether this is the window of the video linked to `href`.
    pub fn shows(&self, href: &str) -> bool {
        self.href == href
    }

    pub fn present(&self) {
        self.window.present();
    }

    pub fn close(&self) {
        self.window.close();
    }

    /// Close it and play on in the article.
    pub fn return_home(&self) {
        self.playback.borrow_mut().paused = false;
        self.play_on.set(true);
        self.window.close();
    }
}

/// The page of the video's own window: the video's box and nothing else.
/// It names an empty icon, or WebKit asks the made-up address for one.
fn window_page(video: &Video) -> String {
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\">\
         <meta name=\"referrer\" content=\"no-referrer\">\
         <link rel=\"icon\" href=\"data:,\">\
         <style>{STYLE} html, body {{ margin: 0; height: 100%; overflow: hidden; \
         background: #000; }} .wirespan-video {{ margin: 0; }} \
         .wirespan-video > a {{ display: none; }}</style></head><body>{}</body></html>",
        video.markup()
    )
}

/// The window's size for a video this wide for its height, frame included
/// (`nnw::glass::frame_video`).
fn window_size(ratio: f64) -> (i32, i32) {
    const FRAME: (f64, f64) = (16.0, 50.0);
    // As much picture as 800 by 450, no taller than fits a small screen.
    let height = (800.0 * 450.0 / ratio).sqrt().clamp(200.0, 640.0);
    let width = (height * ratio).max(320.0);
    (
        (width + FRAME.0).round() as i32,
        (height + FRAME.1).round() as i32,
    )
}

/// Open a video's address outside the app.
pub fn open_in_browser(widget: &impl IsA<gtk::Widget>, href: &str) {
    if article_renderer::is_openable_url(href) {
        crate::ui::open_uri::open(widget, href, "Couldn't open the video");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::article_renderer::sanitize_and_rewrite_image_srcs as page_html;

    #[test]
    fn a_video_becomes_its_picture_linked_to_it() {
        let html = page_html(
            r#"<p>Look</p><video controls autoplay loop width="1280" height="720" poster="https://pbs.twimg.com/p.jpg" src="https://video.twimg.com/x.mp4?tag=29&amp;a=1"><source src="https://video.twimg.com/y.mp4"></video><p>After</p>"#,
        );
        assert!(
            html.contains(
                r#"<a href="https://video.twimg.com/x.mp4?tag=29&amp;a=1" target="wirespan-video""#
            ),
            "{html}"
        );
        assert!(html.contains(r#"<img src="wirespan-img://i/"#), "{html}");
        assert!(
            html.contains(r#"data-loop="" style="--ratio: 1.7778""#),
            "{html}"
        );
        assert!(
            !html.contains("<video") && !html.contains("y.mp4"),
            "{html}"
        );
        assert!(html.contains("<p>After</p>"), "{html}");
    }

    /// Without a picture there is still a box to click, and an address
    /// WebKit can't be given leaves nothing.
    #[test]
    fn a_video_needs_no_picture_but_a_web_address() {
        let html = page_html(
            r#"<VIDEO controls><source src="https://cdn.example.com/c.webm" type="video/webm"></VIDEO>"#,
        );
        assert!(
            html.contains(r#"href="https://cdn.example.com/c.webm""#)
                && html.contains("--ratio: 1.7778")
                && !html.contains("<img"),
            "{html}"
        );
        assert_eq!(page_html(r#"a<video src="blob:x"></video>b"#), "ab");
        assert_eq!(page_html("<videos>a</videos>"), "a");
    }

    #[test]
    fn youtube_and_vimeo_frames_stay_in_the_article() {
        let html = page_html(
            r#"<div><iframe src="https://www.youtube-nocookie.com/embed/abc-123?rel=0&amp;start=90" width="728" height="409"></iframe></div><iframe src="//player.vimeo.com/video/42"></iframe>"#,
        );
        assert!(
            html.contains(r#"href="https://www.youtube.com/watch?v=abc-123""#),
            "{html}"
        );
        assert!(html.contains(r#"data-start="90""#), "{html}");
        assert!(
            html.contains(
                r#"data-player="https://www.youtube-nocookie.com/embed/abc-123?autoplay=1&amp;"#
            ),
            "{html}"
        );
        assert!(html.contains(r#"href="https://vimeo.com/42""#), "{html}");
        assert!(!html.contains("<iframe"), "{html}");
    }

    /// Any other frame goes, as does a link's `target`, which would pass
    /// it off as a video's picture.
    #[test]
    fn feeds_bring_no_players_of_their_own() {
        let html = page_html(
            r#"<iframe src="https://evil.example/embed/abc"></iframe><a href="https://evil.example/x" target="wirespan-video">x</a><span class="wirespan-video" data-player="https://evil.example">y</span>"#,
        );
        assert!(
            !html.contains("iframe") && !html.contains("target") && !html.contains("data-player"),
            "{html}"
        );
        assert!(!html.contains("class"), "{html}");
    }

    #[test]
    fn an_article_that_is_a_video_shows_it_once() {
        let video = VideoSource::YouTube { id: "abc".into() };
        let body = with_lead("<p>About it</p>".to_owned(), Some(&video));
        let html = page_html(&body);
        assert!(html.starts_with("<span class=\"wirespan-video\""), "{html}");
        assert!(html.ends_with("<p>About it</p>"), "{html}");
        // The feed embeds it already.
        assert_eq!(with_lead(body.clone(), Some(&video)), body);
        assert_eq!(with_lead(String::new(), None), "");
    }

    #[test]
    fn messages_from_the_player() {
        let message = r#"{"type":"popOut","href":"https://a.example/x.mp4","embed":false,"ratio":1.5,"loop":true,"time":12.5,"paused":true,"volume":0.5,"muted":false,"rate":2}"#;
        assert_eq!(
            serde_json::from_str::<Message>(message).unwrap(),
            Message::PopOut {
                href: "https://a.example/x.mp4".to_owned(),
                embed: false,
                ratio: 1.5,
                looped: true,
                playback: Playback {
                    time: 12.5,
                    paused: true,
                    volume: 0.5,
                    muted: false,
                    rate: 2.0,
                },
            }
        );
        // YouTube's player reports only where it is.
        assert_eq!(
            serde_json::from_str::<Message>(r#"{"type":"state","time":3,"paused":false}"#).unwrap(),
            Message::State(Playback {
                time: 3.0,
                ..Playback::default()
            })
        );
        assert_eq!(
            serde_json::from_str::<Message>(r#"{"type":"popIn"}"#).unwrap(),
            Message::PopIn
        );
    }

    #[test]
    fn the_window_fits_the_video() {
        assert_eq!(window_size(16.0 / 9.0), (816, 500));
        let (width, height) = window_size(9.0 / 16.0);
        assert!(height > width && height <= 690, "{width} {height}");
    }

    #[test]
    fn the_page_identifies_the_app_to_youtube() {
        assert_eq!(page_origin(), "https://io.github.user236404.wirespan/");
    }
}
