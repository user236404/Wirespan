// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Window state restoration, as NetNewsWire's `MainWindowController`
//! restores it (`saveState` / `restoreState`): the window's size and
//! maximized state, the sidebar's and timeline's widths, the selected
//! sidebar row and article, and which folders are collapsed.
//!
//! Everything is saved when the window closes (or hides for background
//! mode) and read back once, while the window is being built.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;

use crate::ui::sidebar::SidebarItem;
use crate::ui::tree::TreeNode;
use crate::ui::window::ViaductWindow;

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
pub fn apply_window_size(window: &ViaductWindow) {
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
pub fn apply_panes(window: &ViaductWindow) {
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
pub fn apply_collapsed_folders(window: &ViaductWindow) {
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
pub fn select_saved_sidebar_item(window: &ViaductWindow) -> bool {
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
pub fn select_pending_article(window: &ViaductWindow) {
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

/// Save everything this module restores.
pub fn save(window: &ViaductWindow) {
    let Some(settings) = crate::preferences::settings() else {
        return;
    };
    let imp = window.imp();

    let maximized = window.is_maximized();
    let _ = settings.set_boolean(keys::WINDOW_MAXIMIZED, maximized);
    if !maximized && !window.is_fullscreen() {
        let (width, height) = window.default_size();
        if width >= MIN_WIDTH && height >= MIN_HEIGHT {
            let _ = settings.set_int(keys::WINDOW_WIDTH, width);
            let _ = settings.set_int(keys::WINDOW_HEIGHT, height);
        }
    }

    // A hidden or sliding sidebar reports a width of zero or less; keep
    // the last real one.
    let sidebar = imp.sidebar_view.get();
    let sidebar_width = imp.outer_split_view.position();
    if sidebar.is_visible() && sidebar_width > 0 {
        let _ = settings.set_int(keys::SIDEBAR_WIDTH, sidebar_width);
    }
    let timeline_width = imp.inner_split_view.position();
    if timeline_width > 0 {
        let _ = settings.set_int(keys::TIMELINE_WIDTH, timeline_width);
    }

    let selection = sidebar.selection();
    let selected_key = selection
        .selected_item()
        .as_ref()
        .and_then(row_item)
        .and_then(|item| sidebar_item_key(&item))
        .unwrap_or_default();
    let _ = settings.set_string(keys::SELECTED_SIDEBAR_ITEM, &selected_key);

    let article_id = imp
        .timeline_view
        .get()
        .current_article_node()
        .and_then(|node| node.article())
        .map(|article| article.article_id)
        .unwrap_or_default();
    let _ = settings.set_string(keys::SELECTED_ARTICLE_ID, &article_id);

    sidebar.remember_collapsed_folders();
    let mut collapsed: Vec<String> = sidebar
        .imp()
        .collapsed_folders
        .borrow()
        .iter()
        .cloned()
        .collect();
    collapsed.sort();
    let collapsed: Vec<&str> = collapsed.iter().map(String::as_str).collect();
    let _ = settings.set_strv(keys::COLLAPSED_FOLDERS, collapsed.as_slice());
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
}
