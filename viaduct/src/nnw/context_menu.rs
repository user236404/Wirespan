// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! NetNewsWire's contextual menus for sidebar rows
//! (SidebarViewController+ContextualMenus.swift): the menu a right-click
//! opens and, indented under the selection's name, the selection's part
//! of the status bar's gear menu.
//!
//! The commands act on the sidebar's "clicked" feed or folder, which the
//! caller sets before the menu opens.

use crate::models::Feed;

/// One group of commands, separated from the next as NetNewsWire
/// separates them: each a label and its action.
pub type Group = Vec<(&'static str, &'static str)>;

/// Whether NetNewsWire offers Open Home Page and Copy Home Page URL.
fn has_home_page(feed: &Feed) -> bool {
    feed.home_page_url
        .as_deref()
        .is_some_and(|url| !url.trim().is_empty())
}

/// `menuForFeed`: Mark All as Read while it has unread articles; Open
/// Home Page; Copy Feed URL and Copy Home Page URL; the Notify About New
/// Articles and Always Use Reader View toggles; Rename and Delete. The
/// home page commands only when the feed has a home page.
///
/// Move to Folder… is Viaduct's, after Rename: NetNewsWire moves a feed
/// by dragging it, and a drag here can only drop a feed into a folder,
/// not take it out to the top level.
pub fn feed(feed: &Feed, unread: u32) -> Vec<Group> {
    let mut groups = Vec::new();
    if unread > 0 {
        groups.push(vec![("Mark All as Read", "win.mark-feed-read")]);
    }
    let home_page = has_home_page(feed);
    if home_page {
        groups.push(vec![("Open Home Page", "win.open-home-page")]);
    }
    let mut copies = vec![("Copy Feed URL", "win.copy-feed-url")];
    if home_page {
        copies.push(("Copy Home Page URL", "win.copy-home-page-url"));
    }
    groups.push(copies);
    groups.push(vec![
        ("Notify About New Articles", "win.feed-notify"),
        ("Always Use Reader View", "win.feed-reader-view"),
    ]);
    groups.push(vec![
        ("Rename", "win.rename-feed"),
        ("Move to Folder…", "win.move-feed"),
        ("Delete", "win.delete-feed"),
    ]);
    groups
}

/// `menuForFolder`: Mark All as Read while it has unread articles, then
/// Rename and Delete.
pub fn folder(unread: u32) -> Vec<Group> {
    let mut groups = Vec::new();
    if unread > 0 {
        groups.push(vec![("Mark All as Read", "win.mark-folder-read")]);
    }
    groups.push(vec![
        ("Rename", "win.rename-folder"),
        ("Delete", "win.delete-folder"),
    ]);
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_feed(home_page: Option<&str>) -> Feed {
        Feed {
            id: "https://example.com/feed".into(),
            url: "https://example.com/feed".into(),
            name: Some("Example".into()),
            edited_name: None,
            home_page_url: home_page.map(str::to_owned),
        }
    }

    fn labels(groups: &[Group]) -> Vec<Vec<&'static str>> {
        groups
            .iter()
            .map(|group| group.iter().map(|(label, _)| *label).collect())
            .collect()
    }

    #[test]
    fn a_feed_has_netnewswires_commands() {
        let groups = feed(&a_feed(Some("https://example.com/")), 3);
        assert_eq!(
            labels(&groups),
            vec![
                vec!["Mark All as Read"],
                vec!["Open Home Page"],
                vec!["Copy Feed URL", "Copy Home Page URL"],
                vec!["Notify About New Articles", "Always Use Reader View"],
                vec!["Rename", "Move to Folder…", "Delete"],
            ]
        );
    }

    #[test]
    fn read_feeds_and_feeds_without_a_home_page_have_fewer() {
        let groups = feed(&a_feed(Some("  ")), 0);
        assert_eq!(
            labels(&groups),
            vec![
                vec!["Copy Feed URL"],
                vec!["Notify About New Articles", "Always Use Reader View"],
                vec!["Rename", "Move to Folder…", "Delete"],
            ]
        );
    }

    #[test]
    fn a_folder_has_mark_read_rename_and_delete() {
        assert_eq!(
            labels(&folder(2)),
            vec![vec!["Mark All as Read"], vec!["Rename", "Delete"]]
        );
        assert_eq!(labels(&folder(0)), vec![vec!["Rename", "Delete"]]);
    }
}
