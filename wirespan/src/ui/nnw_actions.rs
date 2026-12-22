// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! NetNewsWire commands Wirespan lacked: Mark Above / Below as Read, Clean
//! Up, Go to Today / All Unread / Starred, previous and next subscription
//! (`a` / `z`), and the sidebar's outline keys (`,` `.` `;` `'` and
//! Delete). Ports of `MainWindowController` and
//! `SidebarViewController` keyboard actions.

use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;

use crate::ui::sidebar::SidebarItem;
use crate::ui::timeline::ArticleNode;
use crate::ui::tree::TreeNode;
use crate::ui::window::WirespanWindow;

fn row_sidebar_item(row: &gtk::TreeListRow) -> Option<SidebarItem> {
    row.item()
        .and_downcast::<TreeNode>()
        .and_then(|node| node.represented_object())
        .and_then(|obj| obj.downcast_ref::<SidebarItem>().cloned())
}

/// Rows a / z stop at: everything but the group headers.
fn is_navigable(item: &SidebarItem) -> bool {
    !matches!(
        item,
        SidebarItem::SmartFeedGroup | SidebarItem::CustomSmartFeedsGroup
    )
}

impl WirespanWindow {
    /// The unread article ids in the timeline rows before (`above`) or
    /// after the selected row, in display order.
    fn unread_ids_beside_selection(&self, above: bool) -> Vec<String> {
        let timeline = self.imp().timeline_view.get();
        let selected = timeline.selection().selected();
        if selected == gtk::INVALID_LIST_POSITION {
            return Vec::new();
        }
        let store = timeline.store();
        let range: Box<dyn Iterator<Item = u32>> = if above {
            Box::new(0..selected)
        } else {
            Box::new(selected + 1..store.n_items())
        };
        range
            .filter_map(|i| store.item(i).and_downcast::<ArticleNode>())
            .filter(|node| !node.is_read())
            .filter_map(|node| node.article().map(|a| a.article_id.clone()))
            .collect()
    }

    /// Port of NNW `markAboveArticlesAsRead:`.
    pub(crate) fn act_mark_above_read(&self) {
        let ids = self.unread_ids_beside_selection(true);
        self.set_read_ids(ids, true);
    }

    /// Port of NNW `markBelowArticlesAsRead:`.
    pub(crate) fn act_mark_below_read(&self) {
        let ids = self.unread_ids_beside_selection(false);
        self.set_read_ids(ids, true);
    }

    /// Port of NNW `cleanUp:`: take the read articles out of the timeline
    /// now, keeping the selected one, without turning on Hide Read
    /// Articles.
    pub(crate) fn act_clean_up(&self) {
        let timeline = self.imp().timeline_view.get();
        let store = timeline.store();
        let selected = timeline.selection().selected_item();
        // From the end, so removals don't shift the rows still to visit.
        for i in (0..store.n_items()).rev() {
            let Some(node) = store.item(i).and_downcast::<ArticleNode>() else {
                continue;
            };
            let is_selected = selected
                .as_ref()
                .is_some_and(|s| s.downcast_ref::<ArticleNode>() == Some(&node));
            if node.is_read() && !is_selected {
                store.remove(i);
            }
        }
    }

    /// Go > Today / All Unread / Starred (NNW `gotoToday:` and friends).
    pub(crate) fn act_go_to_smart_feed(&self, name: &str) {
        let sidebar = self.imp().sidebar_view.get();
        sidebar.select_by_key(&format!("smart:{name}"));
        sidebar.list_view().grab_focus();
    }

    /// `a` / `z`: the previous or next row of the sidebar (NNW
    /// `goToPreviousSubscription:` / `goToNextSubscription:`), skipping the
    /// group headers. Stops at either end.
    pub(crate) fn act_go_to_adjacent_subscription(&self, forward: bool) {
        let selection = self.imp().sidebar_view.get().selection();
        let Some(model) = selection.model() else {
            return;
        };
        let n = model.n_items();
        if n == 0 {
            return;
        }
        let current = selection.selected();
        let mut i: i64 = if current == gtk::INVALID_LIST_POSITION {
            if forward { -1 } else { n as i64 }
        } else {
            current as i64
        };
        loop {
            i += if forward { 1 } else { -1 };
            if i < 0 || i >= n as i64 {
                return;
            }
            let navigable = model
                .item(i as u32)
                .and_downcast::<gtk::TreeListRow>()
                .and_then(|row| row_sidebar_item(&row))
                .is_some_and(|item| is_navigable(&item));
            if navigable {
                selection.set_selected(i as u32);
                self.imp().sidebar_view.get().list_view().scroll_to(
                    i as u32,
                    gtk::ListScrollFlags::NONE,
                    None,
                );
                return;
            }
        }
    }

    fn selected_sidebar_row(&self) -> Option<gtk::TreeListRow> {
        self.imp()
            .sidebar_view
            .get()
            .selection()
            .selected_item()
            .and_downcast::<gtk::TreeListRow>()
    }

    /// `,` / `.`: collapse or expand the selected folder (NNW
    /// `collapseSelectedRows:` / `expandSelectedRows:`).
    pub(crate) fn act_set_selected_folder_expanded(&self, expanded: bool) {
        if let Some(row) = self.selected_sidebar_row()
            && row.is_expandable()
        {
            row.set_expanded(expanded);
        }
    }

    /// `;` / `'`: collapse or expand every folder (NNW
    /// `collapseAllExceptForGroupItems:` / `expandAll:`). The Smart Feeds
    /// and account groups stay open.
    pub(crate) fn act_set_all_folders_expanded(&self, expanded: bool) {
        let sidebar = self.imp().sidebar_view.get();
        let selection = sidebar.selection();
        let Some(model) = selection.model() else {
            return;
        };
        // A selected feed inside a folder would vanish with it, and the
        // selection would land on some other row and load its timeline:
        // move it up to the folder first, as NSOutlineView does.
        if !expanded
            && let Some(parent) = self.selected_sidebar_row().and_then(|row| row.parent())
            && matches!(row_sidebar_item(&parent), Some(SidebarItem::Folder(_)))
            && let Some(position) = (0..model.n_items()).find(|&i| {
                model
                    .item(i)
                    .is_some_and(|item| item == *parent.upcast_ref::<gtk::glib::Object>())
            })
        {
            // By identity: Hide Read Feeds filters the tree's rows, so the
            // folder's tree position isn't its list position.
            selection.set_selected(position);
        }
        // From the end, so collapsing doesn't shift the rows still to visit.
        for i in (0..model.n_items()).rev() {
            let Some(row) = model.item(i).and_downcast::<gtk::TreeListRow>() else {
                continue;
            };
            if matches!(row_sidebar_item(&row), Some(SidebarItem::Folder(_)))
                && row.is_expanded() != expanded
            {
                row.set_expanded(expanded);
            }
        }
    }

    /// Delete in the sidebar: the feed or folder's own Delete command,
    /// with its confirmation (NNW `delete:`).
    pub(crate) fn act_delete_selected_sidebar_item(&self) {
        let Some(item) = self
            .selected_sidebar_row()
            .and_then(|r| row_sidebar_item(&r))
        else {
            return;
        };
        let sidebar = self.imp().sidebar_view.get();
        match item {
            SidebarItem::Feed(feed) => {
                *sidebar.imp().right_clicked_feed.borrow_mut() = Some(feed);
                self.act_delete_clicked_feed();
            }
            SidebarItem::Folder(folder) => {
                *sidebar.imp().right_clicked_folder.borrow_mut() = Some(folder);
                self.act_delete_clicked_folder();
            }
            _ => {}
        }
    }
}

/// The sidebar's own keys (NNW `SidebarKeyboardShortcuts.plist`), active
/// while the sidebar list has the focus. Capture phase, so the list's own
/// type-ahead doesn't take them first.
pub fn install_sidebar_keys(window: &WirespanWindow) {
    const BINDINGS: &[(&str, &str)] = &[
        ("comma", "win.collapse-folder"),
        ("period", "win.expand-folder"),
        ("semicolon", "win.collapse-all-folders"),
        ("apostrophe", "win.expand-all-folders"),
        ("Delete", "win.delete-sidebar-item"),
        ("BackSpace", "win.delete-sidebar-item"),
    ];
    let controller = gtk::ShortcutController::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    for (trigger, action) in BINDINGS {
        if let Some(trigger) = gtk::ShortcutTrigger::parse_string(trigger) {
            controller.add_shortcut(gtk::Shortcut::new(
                Some(trigger),
                Some(gtk::NamedAction::new(action)),
            ));
        }
    }
    window
        .imp()
        .sidebar_view
        .get()
        .list_view()
        .add_controller(controller);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_headers_are_skipped() {
        assert!(!is_navigable(&SidebarItem::SmartFeedGroup));
        assert!(!is_navigable(&SidebarItem::CustomSmartFeedsGroup));
        assert!(is_navigable(&SidebarItem::SmartFeed("Today".into())));
    }
}
