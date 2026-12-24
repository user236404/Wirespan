// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

use crate::models::Article;
use crate::network::ImageCache;
use crate::parser::html::strip_html_to_text;
use crate::text::{decode_entities, sanitized_title};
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
        const NAME: &'static str = "WirespanArticleNode";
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

    /// The read and starred flags as shown now.
    pub fn status(&self) -> (bool, bool) {
        (self.read(), self.starred())
    }

    /// Show the stored flags `(read, starred)`, which were asked for when
    /// the row showed `before`. A flag that was changed since stays: the
    /// stored one is older.
    pub fn set_status(&self, before: (bool, bool), (read, starred): (bool, bool)) {
        if self.read() == before.0 && self.read() != read {
            self.set_read(read);
        }
        if self.starred() == before.1 && self.starred() != starred {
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

/// Most characters of a title or preview a timeline row gets. The row only
/// shows a few lines, but Pango shapes the *entire* text to compute line
/// breaks before ellipsizing: a whole essay on a label costs hundreds of
/// milliseconds per row.
const PREVIEW_MAX_CHARS: usize = 400;

/// The start of an article's text for its timeline row, from text or HTML:
/// no tags, entities decoded, whitespace collapsed. Port of NNW
/// `ArticleStringFormatter.truncatedSummary`.
pub(crate) fn preview_text(html: &str) -> String {
    decode_entities(&strip_html_to_text(html, PREVIEW_MAX_CHARS)).into_owned()
}

/// An article's title for its timeline row. Formatting tags go, but a title
/// about HTML keeps the tags it names. Port of NNW
/// `ArticleStringFormatter.truncatedTitle`.
pub(crate) fn title_text(title: &str) -> String {
    let title = sanitized_title(title, false);
    let mut out = String::new();
    for word in decode_entities(&title).split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() > PREVIEW_MAX_CHARS {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_flags_leave_a_newer_change_alone() {
        let node: ArticleNode = glib::Object::new();
        let before = node.status();
        node.set_read(true);
        node.set_status(before, (false, true));
        assert_eq!(node.status(), (true, true));
        node.set_status(node.status(), (false, false));
        assert_eq!(node.status(), (false, false));
    }

    #[test]
    fn preview_drops_tags_and_collapses_whitespace() {
        let input = "<p>Hello <strong>world</strong>!</p>\n<p>How are\nyou?</p>";
        let out = preview_text(input);
        assert_eq!(out, "Hello world ! How are you?");
    }

    #[test]
    fn preview_decodes_common_entities() {
        let input = "Tom &amp; Jerry &mdash; Mary&#39;s &ldquo;cat&rdquo;";
        let out = preview_text(input);
        assert_eq!(out, "Tom & Jerry — Mary's “cat”");
    }

    #[test]
    fn preview_handles_plain_text() {
        let input = "  Already plain  text  ";
        let out = preview_text(input);
        assert_eq!(out, "Already plain text");
    }

    #[test]
    fn preview_keeps_gt_inside_quoted_attributes() {
        let input = "<source media=\"(resolution >= 2x) and (width >= 700px)\" type=\"image/avif\"><p>Hello</p>";
        assert_eq!(preview_text(input), "Hello");
        assert_eq!(preview_text("<a title=\"a > b\">link</a>"), "link");
        assert_eq!(preview_text("<div data-x='1 > 0'>text</div>"), "text");
    }

    #[test]
    fn preview_caps_long_input_at_400_chars() {
        // The Digital Antiquarian regression: 5000-word essays would
        // pass 60+ KB of stripped text into Pango via set_text(). Cap
        // ensures Pango shapes at most ~PREVIEW_MAX_CHARS regardless
        // of article length.
        let long = "<p>".to_string() + &"abcdefghij ".repeat(2000) + "</p>";
        // 2000 × 11 = 22 000 input chars before tag stripping.
        let out = preview_text(&long);
        assert!(
            out.chars().count() <= PREVIEW_MAX_CHARS + 4,
            "preview len = {} chars; expected <= {}",
            out.chars().count(),
            PREVIEW_MAX_CHARS + 4
        );
    }

    #[test]
    fn preview_short_input_passes_through_uncapped() {
        // Inputs already shorter than the cap shouldn't be touched —
        // the cap is a regression guard, not a forced truncation.
        let short = "<p>Hello <strong>world</strong>.</p>";
        let out = preview_text(short);
        assert!(out.contains("Hello"));
        assert!(out.contains("world"));
        assert!(out.contains('.'));
    }

    #[test]
    fn a_less_than_sign_is_not_a_tag() {
        assert_eq!(preview_text("if a < b then c"), "if a < b then c");
        assert_eq!(preview_text("I <3 this <b>song</b>"), "I <3 this song");
    }

    #[test]
    fn titles_keep_the_tags_they_are_about() {
        assert_eq!(
            title_text("Why <script> is <em>slow</em>"),
            "Why <script> is slow"
        );
        assert_eq!(title_text(" Tom &amp;\n Jerry "), "Tom & Jerry");
        assert_eq!(title_text("Escaping &amp;lt;"), "Escaping &lt;");
    }
}
