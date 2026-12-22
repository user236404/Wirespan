// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

use crate::models::Article;
use crate::network::ImageCache;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

glib::wrapper! {
    /// A GObject wrapper around the domain `Article` so it can be used in `gio::ListModel`.
    pub struct ArticleNode(ObjectSubclass<imp::ArticleNode>);
}

pub mod imp {
    use super::*;
    use std::cell::Cell;

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::ArticleNode)]
    pub struct ArticleNode {
        pub article: RefCell<Option<Rc<Article>>>,
        /// Optional FTS5 snippet for search-result rows. When set, the timeline
        /// row renders this in the preview area instead of the article summary.
        pub snippet: RefCell<Option<String>>,
        /// Cached status from the `statuses` table. Exposed as glib properties so
        /// the row factory can subscribe to `notify::read` and re-style the title
        /// without waiting for a recycle.
        #[property(get, set)]
        pub read: Cell<bool>,
        #[property(get, set)]
        pub starred: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ArticleNode {
        const NAME: &'static str = "ViaductArticleNode";
        type Type = super::ArticleNode;
    }

    #[glib::derived_properties]
    impl ObjectImpl for ArticleNode {}
}

impl ArticleNode {
    pub fn new(article: Article) -> Self {
        let node: Self = glib::Object::builder().build();
        node.imp().article.replace(Some(Rc::new(article)));
        node
    }

    pub fn with_snippet(article: Article, snippet: String) -> Self {
        let node = Self::new(article);
        node.imp().snippet.replace(Some(snippet));
        node
    }

    /// Shared, not copied: an article carries its whole text, and the
    /// timeline is walked row by row to find or mark one.
    pub fn article(&self) -> Option<Rc<Article>> {
        self.imp().article.borrow().clone()
    }

    pub fn snippet(&self) -> Option<String> {
        self.imp().snippet.borrow().clone()
    }

    pub fn is_read(&self) -> bool {
        self.read()
    }

    pub fn is_starred(&self) -> bool {
        self.starred()
    }

    pub fn set_status(&self, read: bool, starred: bool) {
        if self.read() != read {
            self.set_read(read);
        }
        if self.starred() != starred {
            self.set_starred(starred);
        }
    }
}

/// Resolver from `feed_id` to display name. Built off the OPML tree once at
/// load time and rebuilt on every OPML mutation. The timeline row factory
/// reads through it on each bind, falling back to the feed_id (URL) when the
/// feed isn't in the map yet.
pub type FeedNameMap = Rc<RefCell<HashMap<String, String>>>;

/// Sets up the Timeline ListView with models and the row factory.
/// Returns the `SingleSelection` so the caller can drive article rendering.
pub fn setup_timeline_list_view(
    list_view: &gtk::ListView,
    list_store: &gtk::gio::ListStore,
    feed_names: FeedNameMap,
    image_cache: Arc<ImageCache>,
) -> gtk::SingleSelection {
    // The timeline starts under a spacer header, so its model comes in
    // one section (the positions are the store's).
    let model: gtk::gio::ListModel = crate::nnw::scroll_edge::timeline_model(list_store);
    let selection_model = gtk::SingleSelection::new(Some(model));
    selection_model.set_autoselect(false);
    selection_model.set_can_unselect(true);
    list_view.set_model(Some(&selection_model));

    let factory = crate::nnw::timeline::factory(list_view, feed_names, image_cache);
    list_view.set_factory(Some(&factory));
    crate::nnw::scroll_edge::inset_timeline(list_view, &selection_model);
    selection_model
}

/// Drop tags, decode the most common HTML entities, and collapse whitespace
/// so a feed-supplied HTML preview lands as a clean two-line string in
/// the timeline row. Skipped when the input is already plain text.
///
/// **v1.9.1 hard cap at 400 output chars.** The preview label only
/// shows two lines, but Pango shapes the *entire* text to compute
/// line breaks before ellipsizing. Setting a 60-KB stripped article
/// onto the label costs hundreds of milliseconds of Pango shaping per
/// row bind, which is what made Digital Antiquarian (5000-word
/// essays) take seconds to display in the timeline. Capping the
/// output means Pango shapes at most ~400 chars regardless of
/// article length.
const PREVIEW_MAX_CHARS: usize = 400;

pub(crate) fn strip_html_for_preview(input: &str) -> String {
    let mut out = String::with_capacity(PREVIEW_MAX_CHARS * 2);
    let mut in_tag = false;
    let mut in_quote = false;
    let mut quote_char = '\0';
    let mut last_was_space = false;
    let mut counted: usize = 0;
    for ch in input.chars() {
        // Early-exit when we've collected enough output. Real article
        // content can run to 60–100 KB; the preview only renders ~120
        // visible chars, so 400 leaves generous headroom for entity
        // decoding without scanning more than necessary.
        if counted >= PREVIEW_MAX_CHARS {
            break;
        }
        if in_tag {
            // Track quoted attribute values so that a '>' inside one reads
            // as a literal rather than the end of the tag. Responsive-image
            // markup is full of them: <source media="(width >= 700px)" …>
            // used to close at the '>' in the media query and leak the rest
            // of the attributes into the preview text.
            if ch == '"' || ch == '\'' {
                if !in_quote {
                    in_quote = true;
                    quote_char = ch;
                } else if ch == quote_char {
                    in_quote = false;
                }
                continue;
            }
            if ch == '>' && !in_quote {
                in_tag = false;
                if !last_was_space {
                    out.push(' ');
                    last_was_space = true;
                    counted += 1;
                }
            }
            continue;
        }
        if ch == '<' {
            in_tag = true;
            continue;
        }
        if ch.is_whitespace() {
            if !last_was_space && !out.is_empty() {
                out.push(' ');
                last_was_space = true;
                counted += 1;
            }
            continue;
        }
        out.push(ch);
        counted += 1;
        last_was_space = false;
    }
    decode_common_entities(out.trim())
}

fn decode_common_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&hellip;", "…")
        .replace("&mdash;", "—")
        .replace("&ndash;", "–")
        .replace("&rsquo;", "’")
        .replace("&lsquo;", "‘")
        .replace("&rdquo;", "”")
        .replace("&ldquo;", "“")
        .replace("&infin;", "∞")
        // NNW 3a948b755. The parser decodes these for us now (quick-xml's
        // escape-html), but a CDATA body carries its entities through
        // literally, so preview text can still arrive holding them. Both are
        // invisible once decoded, which is the point: left alone they render
        // as the visible string "&zwj;".
        .replace("&zwj;", "\u{200D}")
        .replace("&zwnj;", "\u{200C}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_html_drops_tags_and_collapses_whitespace() {
        let input = "<p>Hello <strong>world</strong>!</p>\n<p>How are\nyou?</p>";
        let out = strip_html_for_preview(input);
        assert_eq!(out, "Hello world ! How are you?");
    }

    #[test]
    fn strip_html_decodes_common_entities() {
        let input = "Tom &amp; Jerry &mdash; Mary&#39;s &ldquo;cat&rdquo;";
        let out = strip_html_for_preview(input);
        assert_eq!(out, "Tom & Jerry — Mary's “cat”");
    }

    #[test]
    fn strip_html_handles_plain_text() {
        let input = "  Already plain  text  ";
        let out = strip_html_for_preview(input);
        assert_eq!(out, "Already plain text");
    }

    #[test]
    fn strip_html_keeps_gt_inside_quoted_attributes() {
        let input = "<source media=\"(resolution >= 2x) and (width >= 700px)\" type=\"image/avif\"><p>Hello</p>";
        assert_eq!(strip_html_for_preview(input), "Hello");
        assert_eq!(
            strip_html_for_preview("<a title=\"a > b\">link</a>"),
            "link"
        );
        assert_eq!(
            strip_html_for_preview("<div data-x='1 > 0'>text</div>"),
            "text"
        );
    }

    #[test]
    fn strip_html_caps_long_input_at_400_chars() {
        // The Digital Antiquarian regression: 5000-word essays would
        // pass 60+ KB of stripped text into Pango via set_text(). Cap
        // ensures Pango shapes at most ~PREVIEW_MAX_CHARS regardless
        // of article length.
        let long = "<p>".to_string() + &"abcdefghij ".repeat(2000) + "</p>";
        // 2000 × 11 = 22 000 input chars before tag stripping.
        let out = strip_html_for_preview(&long);
        assert!(
            out.chars().count() <= PREVIEW_MAX_CHARS + 4,
            "preview len = {} chars; expected <= {}",
            out.chars().count(),
            PREVIEW_MAX_CHARS + 4
        );
    }

    #[test]
    fn strip_html_short_input_passes_through_uncapped() {
        // Inputs already shorter than the cap shouldn't be touched —
        // the cap is a regression guard, not a forced truncation.
        let short = "<p>Hello <strong>world</strong>.</p>";
        let out = strip_html_for_preview(short);
        assert!(out.contains("Hello"));
        assert!(out.contains("world"));
        assert!(out.contains('.'));
    }
}
