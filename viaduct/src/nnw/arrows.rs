// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! NetNewsWire's arrow keys (`SidebarKeyboardShortcuts.plist`,
//! `TimelineKeyboardShortcuts.plist`, `DetailKeyboardShortcuts.plist`):
//!
//! - In the sidebar, Up and Down move its selection; Right goes to the
//!   timeline; Left closes an open folder, or goes up to the folder the
//!   selection is in (NSOutlineView's own Left); Ctrl+Right and Ctrl+Left
//!   open and close the selected folder (Command on the Mac).
//! - In the timeline, Up and Down move its selection; Left goes to the
//!   sidebar; Right goes to the article.
//! - In the article, Up and Down scroll it; Left goes back to the
//!   timeline.
//!
//! Going to the timeline selects its first article when none is selected
//! (`TimelineViewController.focus`). Going to a hidden sidebar does
//! nothing (`SidebarViewController.focus`).

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;

use crate::ui::window::ViaductWindow;

/// What an arrow does from one pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Move {
    ToTimeline,
    ToSidebar,
    ToArticle,
    Expand,
    Collapse,
    /// NSOutlineView's Left: close the open folder, or go up to its folder.
    CollapseOrParent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pane {
    Sidebar,
    Timeline,
    Article,
}

/// The move an arrow makes from `pane`, if it makes one.
fn move_for(pane: Pane, key: gdk::Key, state: gdk::ModifierType) -> Option<Move> {
    let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
    let others = state.intersects(
        gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK,
    );
    if others {
        return None;
    }
    let left = matches!(key, gdk::Key::Left | gdk::Key::KP_Left);
    let right = matches!(key, gdk::Key::Right | gdk::Key::KP_Right);
    match (pane, left, right, ctrl) {
        (Pane::Sidebar, false, true, false) => Some(Move::ToTimeline),
        (Pane::Sidebar, true, false, false) => Some(Move::CollapseOrParent),
        (Pane::Sidebar, false, true, true) => Some(Move::Expand),
        (Pane::Sidebar, true, false, true) => Some(Move::Collapse),
        (Pane::Timeline, true, false, false) => Some(Move::ToSidebar),
        (Pane::Timeline, false, true, false) => Some(Move::ToArticle),
        (Pane::Article, true, false, false) => Some(Move::ToTimeline),
        _ => None,
    }
}

/// Add the arrows to each pane. Called once from [`super::install`].
pub fn install(window: &ViaductWindow) {
    let imp = window.imp();
    watch(window, &imp.sidebar_view.get().list_view(), Pane::Sidebar);
    watch(window, &imp.timeline_view.get().list_view(), Pane::Timeline);
    if let Some(web_view) = imp.article_pane.get().web_view() {
        watch(window, &web_view, Pane::Article);
    }
}

/// Handle the arrows while `widget` (or a row in it) has the focus, in
/// the capture phase so they beat the list's and WebKit's own handling.
fn watch(window: &ViaductWindow, widget: &impl IsA<gtk::Widget>, pane: Pane) {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let window = window.downgrade();
    keys.connect_key_pressed(move |_, key, _, state| {
        let (Some(window), Some(step)) = (window.upgrade(), move_for(pane, key, state)) else {
            return glib::Propagation::Proceed;
        };
        if perform(&window, step) {
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    widget.as_ref().add_controller(keys);
}

/// Make the move; false when there is nothing to do (the key then goes
/// on as it would have).
fn perform(window: &ViaductWindow, step: Move) -> bool {
    match step {
        Move::ToTimeline => focus_timeline(window),
        Move::ToSidebar => focus_sidebar(window),
        Move::ToArticle => window.imp().article_pane.get().focus_article(),
        Move::Expand => set_selected_expanded(window, true),
        Move::Collapse => set_selected_expanded(window, false),
        Move::CollapseOrParent => {
            set_selected_expanded(window, false) || select_selected_parent(window)
        }
    }
}

/// `TimelineViewController.focus`: the focus to the timeline, selecting
/// its first article if none is selected.
fn focus_timeline(window: &ViaductWindow) -> bool {
    let timeline = window.imp().timeline_view.get();
    let selection = timeline.selection();
    let list = timeline.list_view();
    if selection.selected() == gtk::INVALID_LIST_POSITION && selection.n_items() > 0 {
        selection.set_selected(0);
    }
    let position = selection.selected();
    if position != gtk::INVALID_LIST_POSITION {
        // Focus the selected row itself, so the next Up or Down moves on
        // from it.
        list.scroll_to(position, gtk::ListScrollFlags::FOCUS, None);
    }
    list.grab_focus();
    true
}

/// `SidebarViewController.focus`: nothing while the sidebar is hidden.
fn focus_sidebar(window: &ViaductWindow) -> bool {
    let sidebar = window.imp().sidebar_view.get();
    if !sidebar.is_visible() {
        return false;
    }
    let list = sidebar.list_view();
    let position = sidebar.selection().selected();
    if position != gtk::INVALID_LIST_POSITION {
        list.scroll_to(position, gtk::ListScrollFlags::FOCUS, None);
    }
    list.grab_focus();
    true
}

/// The sidebar's selected row.
fn selected_row(window: &ViaductWindow) -> Option<(gtk::SingleSelection, gtk::TreeListRow)> {
    let selection = window.imp().sidebar_view.get().selection();
    let row = selection
        .selected_item()
        .and_downcast::<gtk::TreeListRow>()?;
    Some((selection, row))
}

/// Open or close the selected folder; false if it can't change.
fn set_selected_expanded(window: &ViaductWindow, expanded: bool) -> bool {
    let Some((_, row)) = selected_row(window) else {
        return false;
    };
    if !row.is_expandable() || row.is_expanded() == expanded {
        return false;
    }
    row.set_expanded(expanded);
    true
}

/// Select the folder the selected row is in; false at the top level.
fn select_selected_parent(window: &ViaductWindow) -> bool {
    let Some((selection, row)) = selected_row(window) else {
        return false;
    };
    let Some(parent) = row.parent() else {
        return false;
    };
    // The selection's model may wrap the tree's (sections): find the
    // parent row by identity rather than by its tree position.
    let n = selection.n_items();
    let start = parent.position().min(n.saturating_sub(1));
    let found = (0..=start).rev().find(|&i| {
        selection
            .item(i)
            .is_some_and(|item| item == *parent.upcast_ref::<glib::Object>())
    });
    let Some(position) = found else {
        return false;
    };
    // Section headers ("Smart Feeds") can't be selected.
    let header = parent
        .item()
        .and_downcast::<crate::ui::tree::TreeNode>()
        .is_some_and(|node| node.is_group_item());
    if header {
        return false;
    }
    selection.set_selected(position);
    window.imp().sidebar_view.get().list_view().scroll_to(
        position,
        gtk::ListScrollFlags::FOCUS,
        None,
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: gdk::ModifierType = gdk::ModifierType::empty();
    const CTRL: gdk::ModifierType = gdk::ModifierType::CONTROL_MASK;

    #[test]
    fn the_arrows_move_as_netnewswire_binds_them() {
        let (down, left, right, up) = (
            gdk::Key::Down,
            gdk::Key::Left,
            gdk::Key::Right,
            gdk::Key::Up,
        );
        assert_eq!(move_for(Pane::Sidebar, right, NONE), Some(Move::ToTimeline));
        assert_eq!(
            move_for(Pane::Sidebar, left, NONE),
            Some(Move::CollapseOrParent)
        );
        assert_eq!(move_for(Pane::Sidebar, right, CTRL), Some(Move::Expand));
        assert_eq!(move_for(Pane::Sidebar, left, CTRL), Some(Move::Collapse));
        assert_eq!(move_for(Pane::Timeline, left, NONE), Some(Move::ToSidebar));
        assert_eq!(move_for(Pane::Timeline, right, NONE), Some(Move::ToArticle));
        assert_eq!(move_for(Pane::Article, left, NONE), Some(Move::ToTimeline));
        // Right in the article and Up and Down anywhere are left alone
        // here: the lists and WebKit handle them.
        assert_eq!(move_for(Pane::Article, right, NONE), None);
        assert_eq!(move_for(Pane::Sidebar, up, NONE), None);
        assert_eq!(move_for(Pane::Timeline, down, NONE), None);
        // Shift and Alt arrows keep their usual meanings.
        assert_eq!(
            move_for(Pane::Timeline, left, gdk::ModifierType::SHIFT_MASK),
            None
        );
    }
}
