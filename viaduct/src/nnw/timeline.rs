// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The timeline row of NetNewsWire for Mac (`TimelineTableCellView`,
//! laid out by `TimelineCellLayout` with `TimelineCellAppearance`'s
//! metrics), as the timeline's list item factory.
//!
//! ```text
//!  ● [icon]  Title, as many of three lines as it needs
//!            summary in the lines the title leaves…
//!            Feed name or byline                     Date
//! ```
//!
//! - The dot column is 8 px plus an 8 px gap; a starred article shows the
//!   star there instead of the dot (`updateUnreadIndicator`).
//! - The 48 px feed icon shows in multi-feed views (smart feeds, folders,
//!   search), where the bottom line names the feed; a single feed shows
//!   the article's byline instead (`TimelineShowFeedName`).
//! - Dates are the time for today's articles, else a medium date
//!   (`ArticleStringFormatter.dateString`).
//!
//! Read articles are not dimmed: NetNewsWire marks them only by the
//! missing dot.
//!
//! With thumbnails on ([`super::thumbnails`]), a small one sits at the
//! right of the text, a large one under the text and icon; a row whose
//! article has no usable image shows none.

use std::cell::RefCell;
use std::sync::Arc;

use chrono::{DateTime, Local, Utc};
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::favicons::{self, Luminance};
use super::icon_view::{self, IconView};
use super::row_text::RowText;
use super::thumbnails::{self, ThumbnailView};
use crate::models::{Article, Author};
use crate::network::ImageCache;
use crate::ui::timeline::{ArticleNode, FeedNameMap};

/// `TimelineCellAppearance`: icon side, and the star's side.
const ICON_SIZE: i32 = 48;
const STAR_SIZE: i32 = 13;
/// How far the star reaches left of the unread dot: (13 - 8) / 2,
/// rounded up.
const STAR_OVERHANG: i32 = 3;

mod imp {
    use super::*;

    pub struct TimelineRow {
        pub dot: gtk::Box,
        pub star: gtk::Image,
        pub icon: IconView,
        pub text: RowText,
        pub byline: gtk::Label,
        pub date: gtk::Label,
        /// The bound node and its `notify::read` / `notify::starred`
        /// handlers, disconnected on unbind.
        pub handlers: RefCell<Option<(ArticleNode, Vec<glib::SignalHandlerId>)>>,
        pub small: ThumbnailView,
        pub large: ThumbnailView,
        /// The article and mode a thumbnail is loading or showing for,
        /// so a late image doesn't land on a rebound row.
        pub thumbnail_for: RefCell<Option<(String, thumbnails::Mode)>>,
        pub image_cache: RefCell<Option<Arc<ImageCache>>>,
        /// The list item showing this row, whose accessible label a
        /// screen reader announces.
        pub list_item: glib::WeakRef<gtk::ListItem>,
        /// The label's fixed part: title, feed or author, date.
        pub accessible_text: RefCell<String>,
    }

    impl Default for TimelineRow {
        fn default() -> Self {
            Self {
                dot: gtk::Box::default(),
                star: gtk::Image::default(),
                icon: IconView::new(ICON_SIZE),
                text: RowText::default(),
                byline: gtk::Label::default(),
                date: gtk::Label::default(),
                handlers: RefCell::default(),
                small: ThumbnailView::new(thumbnails::Mode::Small),
                large: ThumbnailView::new(thumbnails::Mode::Large),
                thumbnail_for: RefCell::default(),
                image_cache: RefCell::default(),
                list_item: glib::WeakRef::new(),
                accessible_text: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TimelineRow {
        const NAME: &'static str = "NnwTimelineRow";
        type Type = super::TimelineRow;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for TimelineRow {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.add_css_class("nnw-timeline-row");
            // The row's line, then the large thumbnail under it.
            obj.set_orientation(gtk::Orientation::Vertical);
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            obj.append(&line);

            // Dot and star share the leading column. The star (13 px) is
            // centred on the dot (8 px) and sits 4 px higher, as
            // `rectForStar` places it. The star overhangs the dot by 3 px
            // on the left, so the column starts 3 px early (the row's
            // padding is 3 px less) and nothing sits at a negative x,
            // which GtkFixed clips.
            let indicator = gtk::Fixed::new();
            indicator.set_size_request(STAR_OVERHANG + 16, -1);
            self.dot.set_size_request(8, 8);
            self.dot.add_css_class("nnw-unread-dot");
            self.star.set_icon_name(Some(crate::nnw::icons::STAR_FILL));
            self.star.set_pixel_size(STAR_SIZE);
            self.star.add_css_class("nnw-star");
            indicator.put(&self.dot, f64::from(STAR_OVERHANG), 6.0);
            indicator.put(&self.star, 0.0, 2.0);
            line.append(&indicator);

            self.icon.set_valign(gtk::Align::Start);
            self.icon.set_margin_top(4);
            self.icon.set_margin_end(8);
            line.append(&self.icon);

            // NSTextField insets its text 2pt from the text box.
            let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
            column.set_hexpand(true);
            column.set_margin_start(2);
            column.append(&self.text);
            let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            bottom.set_margin_top(1);
            self.byline.set_xalign(0.0);
            self.byline.set_hexpand(true);
            self.byline.set_ellipsize(gtk::pango::EllipsizeMode::End);
            self.byline.set_width_chars(8);
            self.byline.add_css_class("nnw-byline");
            self.date.set_margin_start(8);
            self.date.add_css_class("nnw-date");
            bottom.append(&self.byline);
            bottom.append(&self.date);
            column.append(&bottom);
            line.append(&column);

            // Lined up with the title; the large one starts at the
            // icon's left edge (the text's when there is no icon).
            self.small.set_valign(gtk::Align::Start);
            self.small.set_margin_start(thumbnails::SMALL_MARGIN);
            line.append(&self.small);
            self.large.set_margin_top(thumbnails::LARGE_MARGIN);
            obj.append(&self.large);

            ROWS.with_borrow_mut(|rows| {
                rows.retain(|row| row.upgrade().is_some());
                rows.push(obj.downgrade());
            });
        }
    }

    impl WidgetImpl for TimelineRow {}
    impl BoxImpl for TimelineRow {}
}

glib::wrapper! {
    pub struct TimelineRow(ObjectSubclass<imp::TimelineRow>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl Default for TimelineRow {
    fn default() -> Self {
        glib::Object::new()
    }
}

thread_local! {
    /// Every row, to show or hide thumbnails when the setting changes.
    static ROWS: RefCell<Vec<glib::WeakRef<TimelineRow>>> = RefCell::default();
}

impl TimelineRow {
    /// Show the article's thumbnail as the setting asks, or none.
    fn show_thumbnail(&self, article: &Article) {
        let imp = self.imp();
        for view in [&imp.small, &imp.large] {
            view.set_texture(None);
            view.set_visible(false);
        }
        imp.thumbnail_for.replace(None);
        let Some(mode) = thumbnails::mode() else {
            return;
        };
        let candidates = super::image_finder::candidates(article);
        if thumbnails::url_for(&candidates).is_none() {
            return;
        }
        let Some(cache) = imp.image_cache.borrow().clone() else {
            return;
        };
        let view = match mode {
            thumbnails::Mode::Small => imp.small.clone(),
            thumbnails::Mode::Large => {
                // The indicator column, plus the text's inset without an
                // icon.
                imp.large
                    .set_margin_start(STAR_OVERHANG + if imp.icon.get_visible() { 16 } else { 18 });
                imp.large.clone()
            }
        };
        view.set_visible(true);
        let key = (article.article_id.clone(), mode);
        imp.thumbnail_for.replace(Some(key.clone()));
        let wanted = {
            let (row, key) = (self.downgrade(), key.clone());
            move || {
                row.upgrade()
                    .is_some_and(|row| row.imp().thumbnail_for.borrow().as_ref() == Some(&key))
            }
        };
        let row = self.downgrade();
        thumbnails::request(&cache, candidates, mode, wanted, move |texture| {
            let Some(row) = row.upgrade() else {
                return;
            };
            if row.imp().thumbnail_for.borrow().as_ref() != Some(&key) {
                return;
            }
            match texture {
                Some(texture) => view.set_texture(Some(&texture)),
                None => view.set_visible(false),
            }
        });
    }

    /// The setting changed: show the bound article's thumbnail anew.
    fn refresh_thumbnail(&self) {
        let node = self
            .imp()
            .handlers
            .borrow()
            .as_ref()
            .map(|(node, _)| node.clone());
        if let Some(article) = node.and_then(|node| node.article()) {
            self.show_thumbnail(&article);
        }
    }

    fn show_status(&self, read: bool, starred: bool) {
        let imp = self.imp();
        imp.dot.set_visible(!read && !starred);
        imp.star.set_visible(starred);
        // The dot and the star are pictures, so a screen reader would
        // never learn the row's state: say it in the label (VoiceOver
        // reads NetNewsWire's rows the same way).
        let label = accessible_label(&imp.accessible_text.borrow(), read, starred);
        if let Some(item) = imp.list_item.upgrade() {
            item.set_accessible_label(&label);
        }
        self.update_property(&[gtk::accessible::Property::Label(&label)]);
    }

    fn show_icon(&self, icon: Option<&favicons::FeedIcon>) {
        let view = &self.imp().icon;
        view.set_texture(icon.map(|icon| &icon.texture));
        // `IconView.draw`: a backdrop shows where the image leaves the
        // box's height uncovered, and behind icons that would vanish
        // into the window (dark ones in dark mode, bright ones in light).
        let backdrop = icon.is_some_and(|icon| {
            let uncovered = icon_view::leaves_height_uncovered(
                (icon.texture.width(), icon.texture.height()),
                ICON_SIZE,
            );
            let vanishes = match icon.luminance {
                Luminance::Dark => crate::theme::is_dark(),
                Luminance::Bright => !crate::theme::is_dark(),
                Luminance::Regular => false,
            };
            uncovered || vanishes
        });
        if backdrop {
            view.add_css_class("nnw-icon-backdrop");
        } else {
            view.remove_css_class("nnw-icon-backdrop");
        }
    }

    fn bind(&self, node: &ArticleNode, view: &ViewContext) {
        let imp = self.imp();
        let Some(article) = node.article() else {
            return;
        };

        let title =
            crate::ui::timeline::strip_html_for_preview(article.title.as_deref().unwrap_or(""));
        let summary = node.snippet().unwrap_or_else(|| {
            article
                .summary
                .as_deref()
                .or(article.content_text.as_deref())
                .or(article.content_html.as_deref())
                .unwrap_or("")
                .to_owned()
        });
        imp.text.set_texts(
            &title,
            &crate::ui::timeline::strip_html_for_preview(&summary),
        );

        let feed_name = view
            .feed_names
            .borrow()
            .get(&article.feed_id)
            .cloned()
            .unwrap_or_else(|| article.feed_id.clone());
        let bottom_line = if view.single_feed {
            Some(byline(&article.authors, &feed_name))
                .filter(|b| !b.is_empty())
                .unwrap_or(feed_name)
        } else {
            feed_name
        };
        imp.byline.set_text(&bottom_line);
        let date = article
            .date_published
            .map(|d| date_string(d, Local::now()))
            .unwrap_or_default();
        imp.date.set_text(&date);
        imp.accessible_text.replace(
            [title.as_str(), bottom_line.as_str(), date.as_str()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(", "),
        );

        self.show_status(node.read(), node.starred());
        let mut handlers = Vec::new();
        for property in ["read", "starred"] {
            let row = self.downgrade();
            handlers.push(node.connect_notify_local(Some(property), move |node, _| {
                if let Some(row) = row.upgrade() {
                    row.show_status(node.read(), node.starred());
                }
            }));
        }
        imp.handlers.replace(Some((node.clone(), handlers)));

        imp.icon.set_visible(!view.single_feed);
        self.show_icon(None);
        if !view.single_feed {
            let feed_id = article.feed_id.clone();
            imp.icon.set_widget_name(&feed_id);
            if let Some(account) = &view.account {
                let row = self.downgrade();
                favicons::request(account, &view.image_cache, &feed_id.clone(), move |icon| {
                    // Stale-row guard: the row may have been rebound.
                    if let Some(row) = row.upgrade()
                        && row.imp().icon.widget_name() == feed_id.as_str()
                    {
                        row.show_icon(icon);
                    }
                });
            }
        }

        imp.image_cache.replace(Some(view.image_cache.clone()));
        self.show_thumbnail(&article);

        // The right-click menu finds the article by walking up from the
        // picked widget to the first one carrying this key (window.rs,
        // `pick_article_at`).
        unsafe {
            self.set_data::<Article>("viaduct-article", article);
        }
    }

    fn unbind(&self) {
        if let Some((node, handlers)) = self.imp().handlers.take() {
            for handler in handlers {
                node.disconnect(handler);
            }
        }
    }
}

/// What a bind needs to know about the timeline as a whole.
struct ViewContext {
    feed_names: FeedNameMap,
    image_cache: Arc<ImageCache>,
    account: Option<Arc<crate::database::accounts::Account>>,
    /// One feed is selected in the sidebar (bylines, no icons).
    single_feed: bool,
}

/// The factory for the timeline's list view.
pub fn factory(
    list_view: &gtk::ListView,
    feed_names: FeedNameMap,
    image_cache: Arc<ImageCache>,
) -> gtk::SignalListItemFactory {
    if let Some(settings) = crate::preferences::settings() {
        settings.connect_changed(Some(super::keys::TIMELINE_THUMBNAILS), |_, _| {
            let rows: Vec<_> =
                ROWS.with_borrow(|rows| rows.iter().filter_map(|r| r.upgrade()).collect());
            for row in rows {
                row.refresh_thumbnail();
            }
        });
    }
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("ListItem");
        let row = TimelineRow::default();
        row.imp().list_item.set(Some(item));
        item.set_child(Some(&row));
    });

    let list_view = list_view.downgrade();
    factory.connect_bind(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("ListItem");
        let (Some(row), Some(node)) = (
            item.child().and_downcast::<TimelineRow>(),
            item.item().and_downcast::<ArticleNode>(),
        ) else {
            return;
        };
        let list_view = list_view.upgrade();
        let window = list_view
            .as_ref()
            .and_then(|l| l.root())
            .and_downcast::<crate::ui::window::ViaductWindow>();
        let single_feed = list_view
            .as_ref()
            .and_then(|l| l.ancestor(crate::ui::timeline_view::TimelineView::static_type()))
            .and_downcast::<crate::ui::timeline_view::TimelineView>()
            .is_some_and(|view| view.selected_feed_id().is_some());
        let context = ViewContext {
            feed_names: feed_names.clone(),
            image_cache: image_cache.clone(),
            account: window.map(|w| w.account()),
            single_feed,
        };
        row.bind(&node, &context);
    });
    factory.connect_unbind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("ListItem");
        if let Some(row) = item.child().and_downcast::<TimelineRow>() {
            row.unbind();
        }
    });
    factory
}

/// A row's accessible label: its state, then title, feed or author and
/// date ("Unread, Starred, Title, Feed, Dec 20").
fn accessible_label(text: &str, read: bool, starred: bool) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if !read {
        parts.push("Unread");
    }
    if starred {
        parts.push("Starred");
    }
    if !text.is_empty() {
        parts.push(text);
    }
    parts.join(", ")
}

/// `Article.byline()` (ArticleUtilities.swift): the authors, unless the
/// only author is the feed itself. Empty when there is nothing to show;
/// the caller then falls back to the feed name.
pub(crate) fn byline(authors: &[Author], feed_name: &str) -> String {
    if let [author] = authors
        && author.name.as_deref() == Some(feed_name)
    {
        return String::new();
    }
    authors
        .iter()
        .map(|author| {
            let email = author
                .email
                .as_deref()
                .filter(|e| !(e.contains("noreply@") || e.contains("no-reply@")));
            match (author.name.as_deref(), email) {
                // Probably "Name <address>" already.
                (_, Some(email)) if email.contains(' ') => email.to_owned(),
                (Some(name), Some(email)) => format!("{name} <{email}>"),
                (Some(name), None) => name.to_owned(),
                (None, Some(email)) => format!("<{email}>"),
                (None, None) => author.url.clone().unwrap_or_default(),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `ArticleStringFormatter.dateString`: the short time for today's
/// articles, otherwise the medium date.
pub(crate) fn date_string(date: DateTime<Utc>, now: DateTime<Local>) -> String {
    let local = date.with_timezone(&Local);
    if local.date_naive() == now.date_naive() {
        short_time(&local)
    } else {
        local.format("%b %-d, %Y").to_string()
    }
}

/// A time in `DateFormatter`'s `.short` style: "4:31 PM" or "16:31".
pub(crate) fn short_time(local: &DateTime<Local>) -> String {
    if uses_12_hour_clock() {
        // macOS puts a narrow no-break space before AM/PM.
        local.format("%-I:%M\u{202f}%p").to_string()
    } else {
        local.format("%H:%M").to_string()
    }
}

/// Whether the locale's time format is 12-hour (as `DateFormatter`'s
/// `.short` time style follows the locale).
fn uses_12_hour_clock() -> bool {
    thread_local! {
        static TWELVE: bool = glib::DateTime::from_local(2000, 1, 1, 15, 0, 0.0)
            .and_then(|t| t.format("%X"))
            .map(|s| !s.contains("15"))
            .unwrap_or(false);
    }
    TWELVE.with(|t| *t)
}

thread_local! {
    /// Recomputes the timeline's `nnw-reading` class; set by
    /// [`follow_reading_focus`].
    static FOLLOW_READING: std::cell::RefCell<Option<std::rc::Rc<dyn Fn()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Keep the timeline's selection in its focused (blue) colors while you
/// move through articles with the keyboard. NetNewsWire keeps the focus in
/// the timeline then; Viaduct hands it to the article (so Space pages the
/// article), which would gray the selection at every arrow key.
///
/// The list gets `nnw-reading` while the focus is in it, or in the article
/// only because moving through the timeline handed it there
/// (`arrows::handed_off`). Going to the article yourself, with Right or a
/// click in it, ends that, and the selection grays as it does when the
/// focus goes anywhere else (the sidebar, the search field).
pub fn follow_reading_focus(
    window: &impl IsA<gtk::Window>,
    list: &gtk::ListView,
    article: &gtk::Widget,
) {
    use std::rc::Rc;

    let window = window.upcast_ref::<gtk::Window>();
    let follow: Rc<dyn Fn()> = {
        let window = window.downgrade();
        let list = list.downgrade();
        let article = article.downgrade();
        Rc::new(move || {
            let (Some(window), Some(list), Some(article)) =
                (window.upgrade(), list.upgrade(), article.upgrade())
            else {
                return;
            };
            let focus = GtkWindowExt::focus(&window);
            let reading = focus.is_some_and(|focus| {
                reading_focus(
                    within(&focus, list.upcast_ref()),
                    within(&focus, &article),
                    super::arrows::handed_off(),
                )
            });
            if reading {
                list.add_css_class("nnw-reading");
            } else {
                list.remove_css_class("nnw-reading");
            }
        })
    };
    FOLLOW_READING.with(|slot| slot.replace(Some(follow.clone())));
    follow();
    window.connect_focus_widget_notify(move |_| follow());
}

/// Look again at whether the timeline shows its focused colors: the
/// article's hand-off began or ended, which needn't move the focus.
pub fn refresh_reading_focus() {
    let follow = FOLLOW_READING.with(|slot| slot.borrow().clone());
    if let Some(follow) = follow {
        follow();
    }
}

fn within(focus: &gtk::Widget, widget: &gtk::Widget) -> bool {
    focus == widget || focus.is_ancestor(widget)
}

/// Whether the timeline's selection shows its focused colors: the focus
/// is in the timeline, or in the article only because moving through the
/// timeline handed it there.
fn reading_focus(in_timeline: bool, in_article: bool, handed_off: bool) -> bool {
    in_timeline || (in_article && handed_off)
}

#[cfg(test)]
mod tests {

    #[test]
    fn accessible_label_says_the_state_first() {
        assert_eq!(
            accessible_label("Title, Feed", false, true),
            "Unread, Starred, Title, Feed"
        );
        assert_eq!(accessible_label("Title", true, false), "Title");
        assert_eq!(accessible_label("", false, false), "Unread");
    }

    use super::*;

    #[test]
    fn the_selection_is_blue_only_while_the_timeline_has_the_keys() {
        // In the timeline.
        assert!(reading_focus(true, false, false));
        // In the article because Up or Down handed it there.
        assert!(reading_focus(false, true, true));
        // In the article by Right or a click.
        assert!(!reading_focus(false, true, false));
        // Anywhere else.
        assert!(!reading_focus(false, false, false));
    }
    use chrono::TimeZone;

    fn author(name: Option<&str>, email: Option<&str>) -> Author {
        Author {
            name: name.map(str::to_owned),
            url: None,
            avatar_url: None,
            email: email.map(str::to_owned),
        }
    }

    #[test]
    fn byline_hides_an_author_named_like_the_feed() {
        assert_eq!(
            byline(&[author(Some("bellingcat"), None)], "bellingcat"),
            ""
        );
        assert_eq!(
            byline(&[author(Some("Galen Reich"), None)], "bellingcat"),
            "Galen Reich"
        );
    }

    #[test]
    fn byline_joins_authors_and_drops_noreply_addresses() {
        let authors = [
            author(Some("A"), Some("a@example.com")),
            author(Some("B"), Some("noreply@example.com")),
            author(None, Some("c@example.com")),
        ];
        assert_eq!(
            byline(&authors, "Feed"),
            "A <a@example.com>, B, <c@example.com>"
        );
    }

    #[test]
    fn dates_show_the_time_today_and_the_date_otherwise() {
        let now = Local.with_ymd_and_hms(2026, 12, 17, 18, 0, 0).unwrap();
        let earlier_today = Local
            .with_ymd_and_hms(2026, 12, 17, 15, 30, 0)
            .unwrap()
            .with_timezone(&Utc);
        let today = date_string(earlier_today, now);
        assert!(today == "15:30" || today == "3:30\u{202f}PM", "got {today}");

        let before = Local
            .with_ymd_and_hms(2026, 12, 16, 9, 0, 0)
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(date_string(before, now), "Dec 16, 2026");
    }
}
