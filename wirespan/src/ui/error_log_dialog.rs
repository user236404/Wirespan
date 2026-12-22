// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Error Log window (NetNewsWire 7 `ErrorLogWindowController`, Window ›
//! Error Log, Command-9).
//!
//! NNW keeps its errors in an on-disk `ErrorLogDatabase`; Wirespan lists the
//! failures still in the session's Activity Log ring (HTTP, network, parse
//! and database errors), newest first: when, which feed, what went wrong.
//! A search field narrows the list and Copy puts the listed entries on the
//! clipboard as text (NNW `copyContents:`). The window follows new failures
//! while it's open, as NNW's appends each `appDidEncounterError`.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use std::cell::RefCell;
use std::rc::Rc;

use crate::network::activity::ActivityEvent;
use crate::ui::activity_dialog::{display_subtitle, display_title, status_page};
use crate::ui::rows;
use crate::ui::window::WirespanWindow;

thread_local! {
    /// The open Error Log, so a second Ctrl+9 raises it rather than
    /// opening another (NNW keeps one `errorLogWindowController`).
    static OPEN: RefCell<glib::WeakRef<gtk::Window>> = RefCell::new(glib::WeakRef::new());
}

pub fn present(parent: &WirespanWindow) {
    if let Some(window) = OPEN.with(|open| open.borrow().upgrade()) {
        window.present();
        return;
    }
    let log = parent.activity_log();
    // The refresher logs feeds by id and URL; name them as the sidebar does.
    let feed_names = parent.imp().sidebar_view.get().feed_names();

    let copy_btn = gtk::Button::with_label("Copy");
    copy_btn.set_tooltip_text(Some("Copy the listed errors"));
    let header = gtk::HeaderBar::new();
    header.pack_end(&copy_btn);

    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Filter by feed or message"));
    search.set_margin_top(12);
    search.set_margin_start(18);
    search.set_margin_end(18);

    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .valign(gtk::Align::Start)
        .build();
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_vexpand(true);
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 0);
    inner.set_margin_top(12);
    inner.set_margin_bottom(18);
    inner.set_margin_start(18);
    inner.set_margin_end(18);
    inner.append(&list);
    scroller.set_child(Some(&inner));

    let empty = status_page(
        "object-select-symbolic",
        "No errors",
        "Feeds that fail to refresh are listed here: HTTP, network, parse and database errors.",
    );
    let no_match = status_page("system-search-symbolic", "No matching errors", "");

    let stack = gtk::Stack::new();
    stack.add_named(&scroller, Some("content"));
    stack.add_named(&empty, Some("empty"));
    stack.add_named(&no_match, Some("no-match"));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&search);
    content.append(&stack);

    // The entries currently listed, for Copy.
    let shown: Rc<RefCell<Vec<ActivityEvent>>> = Rc::default();
    let refresh = {
        let log = log.clone();
        let list = list.clone();
        let stack = stack.clone();
        let search = search.downgrade();
        let copy_btn = copy_btn.downgrade();
        let shown = shown.clone();
        Rc::new(move || {
            let query = search.upgrade().map(|s| s.text().to_string());
            let mut failures = log.failures();
            let names = feed_names.borrow();
            for ev in &mut failures {
                if ev.feed_name.is_none() {
                    ev.feed_name = names.get(&ev.feed_id).cloned();
                }
            }
            drop(names);
            let matching = filter(&failures, query.as_deref().unwrap_or(""));
            populate(&list, &matching);
            stack.set_visible_child_name(if failures.is_empty() {
                "empty"
            } else if matching.is_empty() {
                "no-match"
            } else {
                "content"
            });
            if let Some(btn) = copy_btn.upgrade() {
                btn.set_sensitive(!matching.is_empty());
            }
            shown.replace(matching);
        })
    };
    refresh();

    let refresh_on_search = refresh.clone();
    search.connect_search_changed(move |_| refresh_on_search());

    let shown_for_copy = shown.clone();
    copy_btn.connect_clicked(move |btn| {
        let text = copy_text(&shown_for_copy.borrow());
        btn.clipboard().set_text(&text);
    });

    let window = gtk::Window::builder()
        .title("Error Log")
        .transient_for(parent)
        .default_width(720)
        .default_height(520)
        .child(&content)
        .build();
    window.set_titlebar(Some(&header));
    crate::ui::close_on_escape(&window);
    search.grab_focus();

    // Follow new failures while open: a cheap generation check once a
    // second, rebuilt only when something changed.
    let seen = std::cell::Cell::new(log.failure_generation());
    let weak = window.downgrade();
    glib::timeout_add_local(std::time::Duration::from_secs(1), move || {
        if weak.upgrade().is_none() {
            return glib::ControlFlow::Break;
        }
        let now = log.failure_generation();
        if now != seen.get() {
            seen.set(now);
            refresh();
        }
        glib::ControlFlow::Continue
    });

    OPEN.with(|open| open.replace(window.downgrade()));
    window.present();
}

/// The failures whose feed name, URL or message contains `query`
/// (case-insensitive); every failure for an empty query.
fn filter(failures: &[ActivityEvent], query: &str) -> Vec<ActivityEvent> {
    let query = query.trim().to_lowercase();
    failures
        .iter()
        .filter(|ev| {
            query.is_empty()
                || display_title(ev).to_lowercase().contains(&query)
                || ev.feed_url.to_lowercase().contains(&query)
                || display_subtitle(ev).to_lowercase().contains(&query)
        })
        .cloned()
        .collect()
}

fn populate(list: &gtk::ListBox, events: &[ActivityEvent]) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    for ev in events {
        let stamp = gtk::Label::new(Some(&format_when(ev.at)));
        stamp.add_css_class("dim-label");
        stamp.add_css_class("caption");
        stamp.add_css_class("numeric");
        list.append(&rows::row(
            &display_title(ev),
            Some(&display_subtitle(ev)),
            Some(stamp.upcast_ref()),
        ));
    }
}

/// NNW `DateFormatter.logTimestamp`: a full local timestamp, since the log
/// is read later and copied into bug reports.
fn format_when(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// One line per entry, as NNW's log text reads:
/// `[timestamp] Feed: message`.
fn copy_text(events: &[ActivityEvent]) -> String {
    events
        .iter()
        .map(|ev| {
            format!(
                "[{}] {}: {}\n",
                format_when(ev.at),
                display_title(ev),
                display_subtitle(ev)
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::activity::{ActivityKind, ActivityLog};

    fn ev(feed: &str, kind: ActivityKind) -> ActivityEvent {
        ActivityEvent {
            at: Timestamp::now(),
            feed_id: feed.to_string(),
            feed_url: format!("https://{feed}.example/feed"),
            feed_name: Some(feed.to_string()),
            kind,
        }
    }

    #[test]
    fn filter_matches_feed_url_and_message() {
        let failures = vec![
            ev(
                "Alpha",
                ActivityKind::HttpError {
                    status: 404,
                    response_body: None,
                },
            ),
            ev(
                "Beta",
                ActivityKind::NetworkError {
                    detail: "connection refused".into(),
                },
            ),
        ];
        assert_eq!(filter(&failures, "").len(), 2);
        assert_eq!(filter(&failures, "alpha")[0].feed_id, "Alpha");
        assert_eq!(filter(&failures, "REFUSED")[0].feed_id, "Beta");
        assert_eq!(filter(&failures, "beta.example")[0].feed_id, "Beta");
        assert!(filter(&failures, "nothing like it").is_empty());
    }

    #[test]
    fn copy_text_has_one_line_per_entry() {
        let text = copy_text(&[ev(
            "Alpha",
            ActivityKind::HttpError {
                status: 500,
                response_body: None,
            },
        )]);
        assert!(text.ends_with("] Alpha: HTTP 500\n"));
        assert_eq!(text.lines().count(), 1);
    }

    #[test]
    fn only_failures_are_listed() {
        let log = ActivityLog::new();
        log.push(ev("a", ActivityKind::NotModified));
        log.push(ev(
            "b",
            ActivityKind::ParseError {
                detail: "bad xml".into(),
            },
        ));
        assert_eq!(log.failures().len(), 1);
    }
}
