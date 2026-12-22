// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Window state restoration, as NetNewsWire's `MainWindowController`
//! restores it (`saveState` / `restoreState`): the window's size and
//! maximized state, the sidebar's and timeline's widths, the selected
//! sidebar row and article, and which folders are collapsed.
//!
//! Everything is saved when the window closes (or hides for background
//! mode) and read back once, while the window is being built. The state is
//! read while the window is still up ([`State::of`]) and written once it is
//! off the screen ([`State::save`]): writing waits for the disk.

use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;
use gtk::{gio, glib};

use crate::ui::sidebar::SidebarItem;
use crate::ui::tree::TreeNode;
use crate::ui::window::WirespanWindow;

/// GSettings keys for the saved state.
pub mod keys {
    pub const WINDOW_WIDTH: &str = "window-width";
    pub const WINDOW_HEIGHT: &str = "window-height";
    pub const WINDOW_MAXIMIZED: &str = "window-maximized";
    pub const SIDEBAR_WIDTH: &str = "sidebar-width";
    pub const TIMELINE_WIDTH: &str = "timeline-width";
    pub const SELECTED_SIDEBAR_ITEM: &str = "selected-sidebar-item";
    pub const SELECTED_ARTICLE_ID: &str = "selected-article-id";
    pub const COLLAPSED_FOLDERS: &str = "collapsed-folders";
}

/// Smallest size a restored window opens at, so a bad value can't open
/// it as a sliver.
const MIN_WIDTH: i32 = 600;
const MIN_HEIGHT: i32 = 400;

/// The key a sidebar row is saved under (the same key the sidebar uses
/// to keep its selection across rebuilds), or `None` for the group
/// headers, which aren't worth coming back to.
pub fn sidebar_item_key(item: &SidebarItem) -> Option<String> {
    match item {
        SidebarItem::SmartFeedGroup | SidebarItem::CustomSmartFeedsGroup => None,
        _ => Some(crate::ui::sidebar_view::sidebar_item_key(item)),
    }
}

fn row_item(row: &glib::Object) -> Option<SidebarItem> {
    row.downcast_ref::<gtk::TreeListRow>()?
        .item()
        .and_downcast::<TreeNode>()
        .and_then(|node| node.represented_object())
        .and_then(|obj| obj.downcast_ref::<SidebarItem>().cloned())
}

/// Size and maximize the window as it was. Call before `present`.
pub fn apply_window_size(window: &WirespanWindow) {
    let Some(settings) = crate::preferences::settings() else {
        return;
    };
    let width = settings.int(keys::WINDOW_WIDTH).max(MIN_WIDTH);
    let height = settings.int(keys::WINDOW_HEIGHT).max(MIN_HEIGHT);
    window.set_default_size(width, height);
    if settings.boolean(keys::WINDOW_MAXIMIZED) {
        window.maximize();
    }
}

/// Put the panes back at their saved widths.
pub fn apply_panes(window: &WirespanWindow) {
    let Some(settings) = crate::preferences::settings() else {
        return;
    };
    let imp = window.imp();
    let sidebar = settings.int(keys::SIDEBAR_WIDTH);
    if sidebar > 0 {
        imp.outer_split_view.set_position(sidebar);
    }
    let timeline = settings.int(keys::TIMELINE_WIDTH);
    if timeline > 0 {
        imp.inner_split_view.set_position(timeline);
    }
}

/// Collapse the folders that were collapsed. The sidebar keeps the set
/// and collapses them again after every rebuild.
pub fn apply_collapsed_folders(window: &WirespanWindow) {
    let Some(settings) = crate::preferences::settings() else {
        return;
    };
    let sidebar = window.imp().sidebar_view.get();
    sidebar.imp().collapsed_folders.replace(
        settings
            .strv(keys::COLLAPSED_FOLDERS)
            .iter()
            .map(|s| s.to_string())
            .collect(),
    );
    sidebar.collapse_remembered_folders();
}

/// Select the saved sidebar row. Returns false when nothing was saved or
/// the row no longer exists (the caller then picks the first feed).
pub fn select_saved_sidebar_item(window: &WirespanWindow) -> bool {
    let Some(settings) = crate::preferences::settings() else {
        return false;
    };
    let saved = settings.string(keys::SELECTED_SIDEBAR_ITEM);
    if saved.is_empty() {
        return false;
    }
    // The article goes back once this row's timeline has loaded; set it
    // first, since selecting the row starts that load.
    let article = settings.string(keys::SELECTED_ARTICLE_ID);
    if !article.is_empty() {
        window
            .imp()
            .pending_article_id
            .replace(Some(article.to_string()));
    }
    if window.imp().sidebar_view.get().select_by_key(&saved) {
        return true;
    }
    window.imp().pending_article_id.replace(None);
    false
}

/// Select the article saved by `select_saved_sidebar_item`, if it's in
/// the timeline that just loaded. Called after each timeline load; does
/// nothing unless a restore is pending.
pub fn select_pending_article(window: &WirespanWindow) {
    let Some(article_id) = window.imp().pending_article_id.take() else {
        return;
    };
    let timeline = window.imp().timeline_view.get();
    let store = timeline.store();
    for i in 0..store.n_items() {
        let matches = store
            .item(i)
            .and_downcast::<crate::ui::timeline::ArticleNode>()
            .and_then(|node| node.article())
            .is_some_and(|article| article.article_id == article_id);
        if matches {
            timeline.selection().set_selected(i);
            timeline
                .list_view()
                .scroll_to(i, gtk::ListScrollFlags::NONE, None);
            return;
        }
    }
}

/// Everything this module restores, as it is right now.
#[derive(Debug, PartialEq)]
pub struct State {
    maximized: bool,
    /// `None` leaves the saved size alone (maximized, fullscreen, too small).
    size: Option<(i32, i32)>,
    /// `None` leaves the saved width alone (the pane is hidden or sliding).
    sidebar_width: Option<i32>,
    timeline_width: Option<i32>,
    sidebar_item: String,
    article_id: String,
    collapsed_folders: Vec<String>,
}

impl State {
    pub fn of(window: &WirespanWindow) -> Self {
        let imp = window.imp();
        let maximized = window.is_maximized();
        let size = Some(window.default_size()).filter(|(width, height)| {
            !maximized && !window.is_fullscreen() && *width >= MIN_WIDTH && *height >= MIN_HEIGHT
        });

        // A hidden or sliding sidebar reports a width of zero or less; keep
        // the last real one.
        let sidebar = imp.sidebar_view.get();
        let sidebar_width =
            Some(imp.outer_split_view.position()).filter(|w| sidebar.is_visible() && *w > 0);
        let timeline_width = Some(imp.inner_split_view.position()).filter(|w| *w > 0);

        let sidebar_item = sidebar
            .selection()
            .selected_item()
            .as_ref()
            .and_then(row_item)
            .and_then(|item| sidebar_item_key(&item))
            .unwrap_or_default();
        let article_id = imp
            .timeline_view
            .get()
            .current_article_node()
            .and_then(|node| node.article())
            .map(|article| article.article_id.clone())
            .unwrap_or_default();

        sidebar.remember_collapsed_folders();
        let mut collapsed_folders: Vec<String> = sidebar
            .imp()
            .collapsed_folders
            .borrow()
            .iter()
            .cloned()
            .collect();
        collapsed_folders.sort();

        Self {
            maximized,
            size,
            sidebar_width,
            timeline_width,
            sidebar_item,
            article_id,
            collapsed_folders,
        }
    }

    /// Write what changed, in one go. In a Flatpak every write rewrites
    /// the settings file and waits until it is on the disk, so eight
    /// separate ones made closing wait for the disk eight times.
    pub fn save(&self) {
        if let Some(settings) = crate::preferences::open_settings() {
            self.write(&settings);
        }
    }

    fn write(&self, settings: &gio::Settings) {
        let mut values = vec![
            (keys::WINDOW_MAXIMIZED, self.maximized.to_variant()),
            (keys::SELECTED_SIDEBAR_ITEM, self.sidebar_item.to_variant()),
            (keys::SELECTED_ARTICLE_ID, self.article_id.to_variant()),
            (keys::COLLAPSED_FOLDERS, self.collapsed_folders.to_variant()),
        ];
        if let Some((width, height)) = self.size {
            values.push((keys::WINDOW_WIDTH, width.to_variant()));
            values.push((keys::WINDOW_HEIGHT, height.to_variant()));
        }
        if let Some(width) = self.sidebar_width {
            values.push((keys::SIDEBAR_WIDTH, width.to_variant()));
        }
        if let Some(width) = self.timeline_width {
            values.push((keys::TIMELINE_WIDTH, width.to_variant()));
        }
        settings.delay();
        for (key, value) in values {
            if settings.value(key) != value
                && let Err(e) = settings.set_value(key, &value)
            {
                tracing::warn!(?e, key, "couldn't save the window's state");
            }
        }
        settings.apply();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Feed, Folder};

    #[test]
    fn keys_name_each_kind_of_row() {
        let feed = Feed {
            id: "id".into(),
            url: "https://example.com/feed.xml".into(),
            name: None,
            edited_name: None,
            home_page_url: None,
        };
        assert_eq!(
            sidebar_item_key(&SidebarItem::Feed(feed)).as_deref(),
            Some("feed:https://example.com/feed.xml")
        );
        let folder = Folder {
            name: "News".into(),
            external_id: None,
            feeds: Vec::new(),
        };
        assert_eq!(
            sidebar_item_key(&SidebarItem::Folder(folder)).as_deref(),
            Some("folder:News")
        );
        assert_eq!(
            sidebar_item_key(&SidebarItem::SmartFeed("Today".into())).as_deref(),
            Some("smart:Today")
        );
        assert_eq!(sidebar_item_key(&SidebarItem::SmartFeedGroup), None);
        assert_eq!(sidebar_item_key(&SidebarItem::CustomSmartFeedsGroup), None);
    }

    /// Closing waits for the disk at most once, and not at all when the
    /// window closes as it opened. (`#[gtk::test]`: a `gio::Settings`
    /// belongs to the thread whose main loop runs.)
    #[gtk::test]
    fn the_state_is_written_in_one_go_and_only_when_it_changed() {
        let dir = std::env::temp_dir().join(format!("wirespan-restore-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("keyfile");
        let schema = crate::preferences::open_settings()
            .and_then(|settings| settings.settings_schema())
            .expect("the schema is in data/");
        let backend = gio::functions::keyfile_settings_backend_new(
            file.to_str().unwrap(),
            "/io/github/user236404/Wirespan/",
            Some("Wirespan"),
        );
        let open = || gio::Settings::new_full(&schema, Some(&backend), None);
        let writes = std::rc::Rc::new(std::cell::Cell::new(0));
        let shared = open();
        let counted = writes.clone();
        // One `change-event` for each write to the store, however many keys
        // it holds.
        shared.connect_local("change-event", false, move |_| {
            counted.set(counted.get() + 1);
            Some(false.to_value())
        });

        let mut state = State {
            maximized: false,
            size: Some((1111, 777)),
            sidebar_width: Some(222),
            timeline_width: None,
            sidebar_item: "folder:News".into(),
            article_id: "article".into(),
            collapsed_folders: vec!["News".into(), "Tech".into()],
        };
        state.write(&open());
        assert_eq!(writes.get(), 1);
        assert_eq!(shared.int(keys::WINDOW_WIDTH), 1111);
        assert_eq!(shared.int(keys::WINDOW_HEIGHT), 777);
        assert_eq!(shared.int(keys::SIDEBAR_WIDTH), 222);
        assert_eq!(shared.string(keys::SELECTED_SIDEBAR_ITEM), "folder:News");
        assert_eq!(shared.string(keys::SELECTED_ARTICLE_ID), "article");
        assert_eq!(shared.strv(keys::COLLAPSED_FOLDERS).len(), 2);

        state.write(&open());
        assert_eq!(writes.get(), 1);

        state.article_id = "another".into();
        state.write(&open());
        assert_eq!(writes.get(), 2);
        assert_eq!(shared.string(keys::SELECTED_ARTICLE_ID), "another");
        std::fs::remove_dir_all(&dir).ok();
    }
}
