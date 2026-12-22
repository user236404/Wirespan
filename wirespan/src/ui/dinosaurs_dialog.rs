// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Dinosaurs window (NetNewsWire 7 `DinosaursWindowController` /
//! `DinosaursViewModel`, Window › Dinosaurs, Command-6).
//!
//! Feeds whose newest article is older than a threshold in months, oldest
//! first: likely dead feeds worth unsubscribing from. The threshold uses
//! NNW's control and default (a 1–350 month stepper, 6 by default) and
//! persists in `dinosaurs-month-threshold`. Newest dates come from
//! `Account::latest_article_dates_by_feed` (NNW `fetchLastUpdateDates`) on
//! the runtime. Unlike NNW, a feed with no articles at all is listed too,
//! as "Never". Delete removes the selected feeds through the sidebar's
//! delete-feed path, with its confirmation.

use gtk::glib;
use gtk::prelude::*;

use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::models::Feed;
use crate::ui::activity_dialog::status_page;
use crate::ui::rows;
use crate::ui::window::WirespanWindow;

/// NNW `DinosaursWindowController.savedMonthThreshold` default and
/// `applyTypedThreshold` bounds.
const DEFAULT_MONTHS: i32 = 6;
const MAX_MONTHS: i32 = 350;

thread_local! {
    static OPEN: RefCell<glib::WeakRef<gtk::Window>> = RefCell::new(glib::WeakRef::new());
}

/// One listed feed and its newest article date (`None`: no articles).
#[derive(Debug, Clone)]
struct Dinosaur {
    feed: Feed,
    newest: Option<Timestamp>,
}

pub fn present(parent: &WirespanWindow) {
    if let Some(window) = OPEN.with(|open| open.borrow().upgrade()) {
        window.present();
        return;
    }
    let settings = crate::preferences::settings();
    let key = crate::preferences::keys::DINOSAURS_MONTH_THRESHOLD;
    let months = settings
        .as_ref()
        .map(|s| s.int(key))
        .unwrap_or(DEFAULT_MONTHS)
        .clamp(1, MAX_MONTHS);

    let delete_btn = gtk::Button::with_label("Delete");
    delete_btn.add_css_class("destructive-action");
    delete_btn.set_sensitive(false);
    let header = gtk::HeaderBar::new();
    header.pack_end(&delete_btn);

    let spin = gtk::SpinButton::with_range(1.0, f64::from(MAX_MONTHS), 1.0);
    spin.set_value(f64::from(months));
    spin.set_valign(gtk::Align::Center);
    let threshold = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    threshold.set_margin_top(12);
    threshold.set_margin_start(18);
    threshold.set_margin_end(18);
    threshold.append(&gtk::Label::new(Some("Feeds with no new articles in")));
    threshold.append(&spin);
    threshold.append(&gtk::Label::new(Some("months")));

    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Multiple)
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
        "No dinosaurs",
        "Every feed has a new article within the period.",
    );
    let loading = gtk::Spinner::builder()
        .spinning(true)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    let stack = gtk::Stack::new();
    stack.add_named(&loading, Some("loading"));
    stack.add_named(&scroller, Some("content"));
    stack.add_named(&empty, Some("empty"));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&threshold);
    content.append(&stack);

    let window = gtk::Window::builder()
        .title("Dinosaurs")
        .transient_for(parent)
        .default_width(640)
        .default_height(520)
        .child(&content)
        .build();
    window.set_titlebar(Some(&header));
    crate::ui::close_on_escape(&window);

    // The rows on show, in list order, for Delete.
    let shown: Rc<RefCell<Vec<Dinosaur>>> = Rc::default();

    // Re-query (the dates change as feeds refresh or are deleted) and
    // re-list for the spin button's threshold.
    let reload = {
        let parent = parent.downgrade();
        let list = list.clone();
        let stack = stack.clone();
        let spin = spin.downgrade();
        let shown = shown.clone();
        let delete_btn = delete_btn.downgrade();
        Rc::new(move || {
            let Some(parent) = parent.upgrade() else {
                return;
            };
            let account = parent.account();
            let (tx, rx) = tokio::sync::oneshot::channel();
            // The subscriptions come from the account too, not the
            // sidebar's snapshot: after a delete the sidebar reloads on its
            // own schedule.
            crate::spawn_on_runtime(async move {
                let opml = account.load_opml().await;
                let dates = account.latest_article_dates_by_feed().await;
                let _ = tx.send((opml, dates));
            });
            let list = list.clone();
            let stack = stack.clone();
            let spin = spin.clone();
            let shown = shown.clone();
            let delete_btn = delete_btn.clone();
            glib::spawn_future_local(async move {
                let Ok((opml, dates)) = rx.await else {
                    return;
                };
                let feeds = match opml {
                    Ok(opml) => all_feeds(&opml),
                    Err(e) => {
                        tracing::warn!(?e, "dinosaurs: loading the subscriptions failed");
                        Vec::new()
                    }
                };
                let latest = dates.unwrap_or_else(|e| {
                    tracing::warn!(?e, "dinosaurs: latest article dates failed");
                    HashMap::new()
                });
                let Some(spin) = spin.upgrade() else {
                    return;
                };
                let months = spin.value_as_int().clamp(1, MAX_MONTHS) as u32;
                let rows = dinosaurs(&feeds, &latest, cutoff(Timestamp::now(), months));
                populate(&list, &rows);
                stack.set_visible_child_name(if rows.is_empty() { "empty" } else { "content" });
                shown.replace(rows);
                if let Some(btn) = delete_btn.upgrade() {
                    btn.set_sensitive(false);
                }
            });
        })
    };
    reload();

    let reload_on_spin = reload.clone();
    spin.connect_value_changed(move |spin| {
        if let Some(s) = crate::preferences::settings()
            && let Err(e) = s.set_int(key, spin.value_as_int())
        {
            tracing::warn!(?e, "failed to write dinosaurs-month-threshold");
        }
        reload_on_spin();
    });

    let delete_for_selection = delete_btn.downgrade();
    list.connect_selected_rows_changed(move |list| {
        if let Some(btn) = delete_for_selection.upgrade() {
            btn.set_sensitive(!list.selected_rows().is_empty());
        }
    });

    let parent_for_delete = parent.downgrade();
    let window_for_delete = window.downgrade();
    let list_for_delete = list.clone();
    delete_btn.connect_clicked(move |_| {
        let (Some(parent), Some(window)) =
            (parent_for_delete.upgrade(), window_for_delete.upgrade())
        else {
            return;
        };
        let feeds: Vec<Feed> = {
            let shown = shown.borrow();
            list_for_delete
                .selected_rows()
                .iter()
                .filter_map(|row| usize::try_from(row.index()).ok())
                .filter_map(|i| shown.get(i).map(|d| d.feed.clone()))
                .collect()
        };
        let reload = reload.clone();
        parent.confirm_delete_feeds(feeds, &window, move || reload());
    });

    OPEN.with(|open| open.replace(window.downgrade()));
    window.present();
}

/// Every subscribed feed in `opml`.
fn all_feeds(opml: &crate::database::opml::OpmlFile) -> Vec<Feed> {
    opml.standalone_feeds
        .iter()
        .chain(opml.folders.iter().flat_map(|f| f.feeds.iter()))
        .cloned()
        .collect()
}

/// NNW `Calendar.date(byAdding: .month, value: -monthThreshold, to: Date())`.
fn cutoff(now: Timestamp, months: u32) -> Timestamp {
    now.to_zoned_datetime(TimeZone::UTC)
        .checked_sub(i64::from(months).months())
        .map_or(Timestamp::MIN, |date| date.timestamp())
}

/// The feeds whose newest article predates `cutoff`, and those with none,
/// oldest first ("Never" before any date), by name within a date. A feed
/// in two folders is listed once.
fn dinosaurs(
    feeds: &[Feed],
    latest: &HashMap<String, Timestamp>,
    cutoff: Timestamp,
) -> Vec<Dinosaur> {
    let mut seen = std::collections::HashSet::new();
    let mut rows: Vec<Dinosaur> = feeds
        .iter()
        .filter(|feed| seen.insert(feed.id.clone()))
        .filter_map(|feed| {
            let newest = latest.get(&feed.id).copied();
            newest.is_none_or(|date| date < cutoff).then(|| Dinosaur {
                feed: feed.clone(),
                newest,
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        a.newest.cmp(&b.newest).then_with(|| {
            a.feed
                .display_name()
                .to_lowercase()
                .cmp(&b.feed.display_name().to_lowercase())
        })
    });
    rows
}

fn populate(list: &gtk::ListBox, rows: &[Dinosaur]) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    for row in rows {
        let date = gtk::Label::new(Some(&newest_text(row.newest)));
        date.add_css_class("dim-label");
        date.add_css_class("numeric");
        let list_row = rows::row(
            &row.feed.display_name(),
            Some(&row.feed.url),
            Some(date.upcast_ref()),
        );
        list_row.set_selectable(true);
        list.append(&list_row);
    }
}

fn newest_text(newest: Option<Timestamp>) -> String {
    match newest {
        Some(date) => date
            .to_zoned_datetime(TimeZone::system())
            .strftime("%b %-d, %Y")
            .to_string(),
        None => "Never".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(id: &str, name: &str) -> Feed {
        Feed {
            id: id.into(),
            url: format!("https://{id}.example/feed"),
            name: Some(name.into()),
            edited_name: None,
            home_page_url: None,
        }
    }

    fn at(y: i16, m: i8, d: i8) -> Timestamp {
        jiff::civil::date(y, m, d)
            .at(12, 0, 0, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap()
            .timestamp()
    }

    #[test]
    fn cutoff_goes_back_whole_months() {
        assert_eq!(cutoff(at(2026, 12, 21), 6), at(2026, 6, 21));
        assert_eq!(cutoff(at(2026, 12, 21), 12), at(2025, 12, 21));
    }

    #[test]
    fn lists_old_and_empty_feeds_oldest_first() {
        let feeds = vec![
            feed("fresh", "Fresh"),
            feed("old", "Old"),
            feed("older", "Older"),
            feed("empty", "Empty"),
            // The same feed again, as when it sits in two folders.
            feed("old", "Old"),
        ];
        let latest = HashMap::from([
            ("fresh".to_string(), at(2026, 12, 1)),
            ("old".to_string(), at(2026, 3, 1)),
            ("older".to_string(), at(2025, 1, 1)),
        ]);
        let rows = dinosaurs(&feeds, &latest, cutoff(at(2026, 12, 21), 6));
        let ids: Vec<&str> = rows.iter().map(|r| r.feed.id.as_str()).collect();
        assert_eq!(ids, ["empty", "older", "old"]);
        assert_eq!(newest_text(rows[0].newest), "Never");
    }
}
