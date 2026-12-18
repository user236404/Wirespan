// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! A timeline row's title and summary, sharing one line budget the way
//! `TimelineCellLayout` does: the title takes as many of the
//! `numberOfLines` as it needs (ellipsized past the last), and the summary
//! gets the rest, so a one-line title leaves two summary lines and a
//! three-line title leaves none.
//!
//! Two labels keep their own CSS colors (macOS label and secondaryLabel,
//! both white on a selected row). The container measures height for
//! width by laying the title out at that width, and before allocating
//! sets the summary's `lines` to what is left.

use gtk::glib;
use gtk::pango;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

/// `TimelineCellAppearance.numberOfLines` as the reference screenshots
/// show it.
pub const NUMBER_OF_LINES: i32 = 3;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct RowText {
        pub title: gtk::Label,
        pub summary: gtk::Label,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RowText {
        const NAME: &'static str = "NnwRowText";
        type Type = super::RowText;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("nnw-row-text");
        }
    }

    impl ObjectImpl for RowText {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            for (label, class) in [(&self.title, "nnw-title"), (&self.summary, "nnw-summary")] {
                label.set_wrap(true);
                label.set_wrap_mode(pango::WrapMode::WordChar);
                label.set_ellipsize(pango::EllipsizeMode::End);
                label.set_lines(NUMBER_OF_LINES);
                label.set_xalign(0.0);
                label.set_yalign(0.0);
                // Natural width only seeds the pane; the row wraps to
                // whatever the pane gives it.
                label.set_max_width_chars(40);
                label.add_css_class(class);
                label.set_parent(&*obj);
            }
        }

        fn dispose(&self) {
            self.title.unparent();
            self.summary.unparent();
        }
    }

    impl WidgetImpl for RowText {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                let (title_min, title_nat, _, _) = self.title.measure(orientation, -1);
                let (summary_min, summary_nat, _, _) = self.summary.measure(orientation, -1);
                return (
                    title_min.max(summary_min),
                    title_nat.max(summary_nat),
                    -1,
                    -1,
                );
            }
            let width = if for_size >= 0 {
                for_size
            } else {
                self.obj().measure(gtk::Orientation::Horizontal, -1).1
            };
            let split = self.split(width);
            let height = split.title_height + split.summary_height;
            (height, height, -1, -1)
        }

        fn size_allocate(&self, width: i32, _height: i32, _baseline: i32) {
            let split = self.split(width);
            if split.summary_lines > 0 && self.summary.lines() != split.summary_lines {
                self.summary.set_lines(split.summary_lines);
            }
            self.summary.set_child_visible(split.summary_height > 0);
            self.title.allocate(width, split.title_height, -1, None);
            let below_title = gtk::gsk::Transform::new()
                .translate(&gtk::graphene::Point::new(0.0, split.title_height as f32));
            self.summary
                .allocate(width, split.summary_height, -1, Some(below_title));
        }
    }

    pub struct Split {
        pub title_height: i32,
        pub summary_lines: i32,
        pub summary_height: i32,
    }

    impl RowText {
        /// How the line budget divides at `width`.
        pub fn split(&self, width: i32) -> Split {
            let (title_lines, title_height) = lines_and_height(&self.title, width, NUMBER_OF_LINES);
            let summary_lines = NUMBER_OF_LINES - title_lines;
            let summary_height = if summary_lines > 0 {
                lines_and_height(&self.summary, width, summary_lines).1
            } else {
                0
            };
            Split {
                title_height,
                summary_lines,
                summary_height,
            }
        }
    }

    /// Lines used and pixel height of `label`'s text at `width`, capped at
    /// `max_lines` (ellipsized past it), measured on a copy of the label's
    /// own layout so fonts and attributes match what it draws.
    fn lines_and_height(label: &gtk::Label, width: i32, max_lines: i32) -> (i32, i32) {
        if label.text().is_empty() || width <= 0 {
            return (0, 0);
        }
        let layout = label.layout().copy();
        layout.set_width(width * pango::SCALE);
        layout.set_height(-max_lines);
        (layout.line_count(), layout.pixel_size().1)
    }
}

glib::wrapper! {
    pub struct RowText(ObjectSubclass<imp::RowText>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for RowText {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl RowText {
    /// Set both texts. An article with neither shows "(No Text)" in the
    /// title's place, as `TimelineCellData.summaryText` does.
    pub fn set_texts(&self, title: &str, summary: &str) {
        let imp = self.imp();
        let title = if title.is_empty() && summary.is_empty() {
            "(No Text)"
        } else {
            title
        };
        if imp.title.text() != title {
            imp.title.set_text(title);
        }
        if imp.summary.text() != summary {
            imp.summary.set_text(summary);
        }
        imp.title.set_visible(!title.is_empty());
        self.queue_resize();
    }

    #[cfg(test)]
    fn split(&self, width: i32) -> (i32, i32) {
        let split = self.imp().split(width);
        (NUMBER_OF_LINES - split.summary_lines, split.summary_lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    fn summary_gets_the_lines_the_title_leaves() {
        let text = RowText::default();
        text.set_texts("Short title", "A summary long enough to wrap onto several lines at this width, and then some more words to be sure it does.");
        let (title, summary) = text.split(400);
        assert_eq!((title, summary), (1, 2));

        text.set_texts(
            "A very long title that will certainly need more than three lines at a narrow width like this one",
            "Summary",
        );
        let (title, summary) = text.split(120);
        assert_eq!((title, summary), (NUMBER_OF_LINES, 0));
    }

    #[gtk::test]
    fn empty_article_shows_no_text_placeholder() {
        let text = RowText::default();
        text.set_texts("", "");
        assert_eq!(text.imp().title.text(), "(No Text)");
    }

    #[gtk::test]
    fn height_grows_with_the_lines_used() {
        let text = RowText::default();
        text.set_texts("Title", "");
        let one = text.measure(gtk::Orientation::Vertical, 400).0;
        text.set_texts(
            "Title",
            "Summary line one that wraps when the width is narrow enough to force it",
        );
        let more = text.measure(gtk::Orientation::Vertical, 200).0;
        assert!(one > 0 && more > one, "one line {one}, with summary {more}");
    }
}
