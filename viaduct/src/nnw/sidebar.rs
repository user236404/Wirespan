// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The sidebar of NetNewsWire for Mac (`SidebarCell`,
//! `SidebarCellAppearance`, the source-list outline view), laid over
//! Viaduct's own sidebar rows rather than replacing them: Viaduct's row
//! factory still builds and binds every row (drag and drop, feed-health
//! warnings, unread counts, the context menu), and [`extend`] adds a
//! second bind that restyles the row it just bound.
//!
//! - Section headers ("Smart Feeds", "My Smart Feeds") are plain small
//!   gray text: no icon, count or disclosure, and not selectable.
//! - An account header ("On My Computer") heads the folders and feeds, as
//!   NetNewsWire heads each account. Viaduct's tree has no account node,
//!   so the header is a GTK list section header: [`model`] wraps the tree
//!   model to mark where the account's rows start.
//! - Rows are 32pt apart with an 11pt-inset rounded selection; folders
//!   and feeds sit one level deeper than in Viaduct's tree (under the
//!   account), 13pt per level; icons have a 19pt slot (favicons through
//!   [`IconView`]); smart-feed and folder symbols take their tints.

use std::cell::{Cell, OnceCell};

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::favicons;
use super::icon_view::IconView;
use super::icons;
use crate::ui::sidebar::SidebarItem;
use crate::ui::tree::TreeNode;

/// `SidebarCellAppearance` image size at the medium (default) size.
const ICON_SIZE: i32 = 19;

/// Icon-tint classes this module puts on the symbol image.
const TINTS: [&str; 3] = ["nnw-tint-today", "nnw-tint-accent", "nnw-tint-star"];

// ---- Sections ----------------------------------------------------------

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct SectionedModel {
        pub inner: OnceCell<gio::ListModel>,
        /// Index of the first account row (a top-level folder or feed);
        /// `n_items` when there is none.
        pub split: Cell<u32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SectionedModel {
        const NAME: &'static str = "NnwSectionedModel";
        type Type = super::SectionedModel;
        type Interfaces = (gio::ListModel, gtk::SectionModel);
    }

    impl ObjectImpl for SectionedModel {}

    impl ListModelImpl for SectionedModel {
        fn item_type(&self) -> glib::Type {
            self.inner().item_type()
        }

        fn n_items(&self) -> u32 {
            self.inner().n_items()
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            self.inner().item(position)
        }
    }

    impl SectionModelImpl for SectionedModel {
        fn section(&self, position: u32) -> (u32, u32) {
            let n = self.n_items();
            if position >= n {
                return (n, u32::MAX);
            }
            let split = self.split.get().min(n);
            if split == 0 || split == n {
                (0, n)
            } else if position < split {
                (0, split)
            } else {
                (split, n)
            }
        }
    }

    impl SectionedModel {
        pub fn inner(&self) -> &gio::ListModel {
            self.inner.get().expect("inner model set at construction")
        }
    }
}

glib::wrapper! {
    pub struct SectionedModel(ObjectSubclass<imp::SectionedModel>)
        @implements gio::ListModel, gtk::SectionModel;
}

impl SectionedModel {
    fn new(inner: gio::ListModel) -> Self {
        let model: Self = glib::Object::new();
        model.imp().inner.set(inner.clone()).ok();
        model.imp().split.set(account_start(&inner));
        let weak = model.downgrade();
        inner.connect_items_changed(move |inner, position, removed, added| {
            let Some(model) = weak.upgrade() else {
                return;
            };
            super::motion::note_expanded_rows(inner, position, removed, added);
            model.items_changed(position, removed, added);
            let old = model.imp().split.get();
            let new = account_start(inner);
            if old != new {
                model.imp().split.set(new);
                let (from, to) = (old.min(new), old.max(new));
                let n = inner.n_items();
                if from < n {
                    model.sections_changed(from, (to - from).min(n - from).max(1));
                }
            }
        });
        model
    }
}

/// The sidebar's list model: the tree model itself, or (with this
/// appearance's layout) the tree model wrapped with an account section.
pub fn model(tree: gtk::TreeListModel) -> gio::ListModel {
    if super::layout_enabled() {
        SectionedModel::new(tree.upcast()).upcast()
    } else {
        tree.upcast()
    }
}

/// Index of the first top-level folder or feed, or `n_items`.
fn account_start(model: &gio::ListModel) -> u32 {
    let n = model.n_items();
    (0..n)
        .find(|&i| {
            model
                .item(i)
                .and_downcast::<gtk::TreeListRow>()
                .filter(|row| row.depth() == 0)
                .and_then(|row| sidebar_item(&row))
                .is_some_and(|item| matches!(item, SidebarItem::Folder(_) | SidebarItem::Feed(_)))
        })
        .unwrap_or(n)
}

fn sidebar_item(row: &gtk::TreeListRow) -> Option<SidebarItem> {
    row.item()
        .and_downcast::<TreeNode>()
        .and_then(|node| node.represented_object())
        .and_then(|obj| obj.downcast_ref::<SidebarItem>().cloned())
}

/// The account header's text, as NetNewsWire names its accounts.
pub(crate) fn account_name(account: &crate::database::accounts::Account) -> &'static str {
    if account.is_local_account() {
        "On My Computer"
    } else if account.is_miniflux_account() {
        "Miniflux"
    } else {
        "Inoreader"
    }
}

// ---- Rows --------------------------------------------------------------

/// Restyle Viaduct's sidebar rows, and head the account's rows. Call
/// after Viaduct's own handlers are connected to `factory`, so this bind
/// runs after its bind. Does nothing unless this layout is on.
pub fn extend(list_view: &gtk::ListView, factory: &gtk::SignalListItemFactory) {
    if !super::layout_enabled() {
        return;
    }

    let header_factory = gtk::SignalListItemFactory::new();
    header_factory.connect_setup(|_, header| {
        let header = header
            .downcast_ref::<gtk::ListHeader>()
            .expect("ListHeader");
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.add_css_class("nnw-account-header");
        header.set_child(Some(&label));
    });
    let weak_list = list_view.downgrade();
    header_factory.connect_bind(move |_, header| {
        let header = header
            .downcast_ref::<gtk::ListHeader>()
            .expect("ListHeader");
        let Some(label) = header.child().and_downcast::<gtk::Label>() else {
            return;
        };
        let heads_account = header
            .item()
            .and_downcast::<gtk::TreeListRow>()
            .and_then(|row| sidebar_item(&row))
            .is_some_and(|item| matches!(item, SidebarItem::Folder(_) | SidebarItem::Feed(_)));
        let window = weak_list
            .upgrade()
            .and_then(|l| l.root())
            .and_downcast::<crate::ui::window::ViaductWindow>();
        match window {
            Some(window) if heads_account => {
                label.set_text(account_name(&window.account()));
                label.set_visible(true);
            }
            _ => label.set_visible(false),
        }
    });
    list_view.set_header_factory(Some(&header_factory));

    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("ListItem");
        let Some(parts) = Parts::of(item) else {
            return;
        };
        parts.expander.add_css_class("nnw-sidebar-row");
        parts.content.add_css_class("nnw-sidebar-content");
        parts.content.set_spacing(7);
        parts.content.set_margin_start(0);
        parts.content.set_margin_end(13);
        parts.content.set_margin_top(0);
        parts.content.set_margin_bottom(0);
        // The icon slot starts 4pt after the disclosure column; symbols
        // fill it as SF Symbols fill a 19pt image cell.
        parts.icon_stack.set_margin_start(4);
        parts.symbol.set_pixel_size(ICON_SIZE);
        parts.icon_stack.set_size_request(ICON_SIZE, -1);
        let icon = IconView::new(ICON_SIZE);
        icon.set_valign(gtk::Align::Center);
        parts.icon_stack.add_named(&icon, Some("nnw-icon"));
        // AppKit outline views show a row's name as a tooltip only when
        // the name is cut short; Viaduct's label shows it always.
        if let Some(name) = parts.name_label() {
            name.connect_query_tooltip(|label, _, _, _, _| {
                if !label.layout().is_ellipsized() {
                    label.stop_signal_emission_by_name("query-tooltip");
                }
                false
            });
        }
    });

    let weak_list = list_view.downgrade();
    factory.connect_bind(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("ListItem");
        let (Some(parts), Some(row)) = (
            Parts::of(item),
            item.item().and_downcast::<gtk::TreeListRow>(),
        ) else {
            return;
        };
        let Some(sidebar_item) = sidebar_item(&row) else {
            return;
        };
        let is_group = matches!(
            sidebar_item,
            SidebarItem::SmartFeedGroup | SidebarItem::CustomSmartFeedsGroup
        );
        let is_smart = matches!(
            sidebar_item,
            SidebarItem::SmartFeed(_) | SidebarItem::CustomSmartFeed(_)
        );

        super::motion::appear(&row, parts.expander.upcast_ref());

        // Section headers: text only, not selectable.
        item.set_selectable(!is_group);
        parts.icon_stack.set_visible(!is_group);
        parts.expander.set_hide_expander(is_group);
        parts.expander.set_indent_for_icon(!is_group);
        if is_group {
            parts.expander.add_css_class("nnw-group");
        } else {
            parts.expander.remove_css_class("nnw-group");
        }
        if matches!(sidebar_item, SidebarItem::CustomSmartFeedsGroup) {
            parts.expander.add_css_class("nnw-group-spaced");
        } else {
            parts.expander.remove_css_class("nnw-group-spaced");
        }
        // Smart feeds sit one level under their header, which is where
        // Viaduct's tree already has them; folders and feeds go one
        // level deeper than Viaduct's tree (under the account), which the
        // disclosure-or-indent column provides at depth 0.
        parts.expander.set_indent_for_depth(!is_smart);

        for tint in TINTS {
            parts.symbol.remove_css_class(tint);
        }
        let tint = match &sidebar_item {
            SidebarItem::SmartFeed(name) if name == "Today" => Some("nnw-tint-today"),
            SidebarItem::SmartFeed(name) if name == "Starred" => Some("nnw-tint-star"),
            SidebarItem::SmartFeed(_)
            | SidebarItem::CustomSmartFeed(_)
            | SidebarItem::Folder(_) => Some("nnw-tint-accent"),
            _ => None,
        };
        if let Some(tint) = tint {
            parts.symbol.add_css_class(tint);
        }
        // NetNewsWire's symbols for the smart feeds and folders (Viaduct's
        // bind set its own a moment ago).
        let symbol = match &sidebar_item {
            SidebarItem::SmartFeed(name) if name == "Today" => Some(icons::TODAY),
            SidebarItem::SmartFeed(name) if name == "All Unread" => Some(icons::ALL_UNREAD),
            SidebarItem::SmartFeed(name) if name == "Starred" => Some(icons::STAR_FILL),
            SidebarItem::Folder(_) => Some(icons::FOLDER),
            _ => None,
        };
        if let Some(symbol) = symbol {
            parts.symbol.set_icon_name(Some(symbol));
        }

        let Some(icon) = parts
            .icon_stack
            .child_by_name("nnw-icon")
            .and_downcast::<IconView>()
        else {
            return;
        };
        if let SidebarItem::Feed(feed) = &sidebar_item {
            icon.set_widget_name(&feed.id);
            match favicons::cached(&feed.id) {
                Some(cached) => {
                    icon.set_texture(Some(&cached.texture));
                    parts.icon_stack.set_visible_child_name("nnw-icon");
                }
                None => {
                    // Viaduct's initials avatar stands in until (unless)
                    // an icon arrives.
                    icon.set_texture(None);
                    let window = weak_list
                        .upgrade()
                        .and_then(|l| l.root())
                        .and_downcast::<crate::ui::window::ViaductWindow>();
                    if let Some(window) = window {
                        let stack = parts.icon_stack.downgrade();
                        let feed_id = feed.id.clone();
                        favicons::request(
                            &window.account(),
                            &window.image_cache(),
                            &feed.id,
                            move |loaded| {
                                let (Some(stack), Some(loaded)) = (stack.upgrade(), loaded) else {
                                    return;
                                };
                                let Some(icon) =
                                    stack.child_by_name("nnw-icon").and_downcast::<IconView>()
                                else {
                                    return;
                                };
                                // Stale-row guard: the row may be bound to
                                // another feed by now.
                                if icon.widget_name() == feed_id.as_str() {
                                    icon.set_texture(Some(&loaded.texture));
                                    stack.set_visible_child_name("nnw-icon");
                                }
                            },
                        );
                    }
                }
            }
        } else {
            icon.set_widget_name("");
            icon.set_texture(None);
        }
    });
}

/// The widgets of one of Viaduct's sidebar rows (`sidebar.rs`,
/// `setup_sidebar_list_view`): expander → content box → icon stack
/// (symbol image, avatar), label, warning icon, badge.
struct Parts {
    expander: gtk::TreeExpander,
    content: gtk::Box,
    icon_stack: gtk::Stack,
    symbol: gtk::Image,
}

impl Parts {
    /// The row's name: the first label after the icon.
    fn name_label(&self) -> Option<gtk::Label> {
        let mut child = self.icon_stack.next_sibling();
        while let Some(widget) = child {
            if let Ok(label) = widget.clone().downcast::<gtk::Label>() {
                return Some(label);
            }
            child = widget.next_sibling();
        }
        None
    }

    fn of(item: &gtk::ListItem) -> Option<Self> {
        let expander = item.child().and_downcast::<gtk::TreeExpander>()?;
        let content = expander.child().and_downcast::<gtk::Box>()?;
        let icon_stack = content.first_child().and_downcast::<gtk::Stack>()?;
        let symbol = icon_stack
            .child_by_name("icon")
            .and_downcast::<gtk::Image>()?;
        Some(Self {
            expander,
            content,
            icon_stack,
            symbol,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `#[gtk::test]`: registering the SectionModel interface needs GTK.
    #[gtk::test]
    fn sections_split_at_the_account_rows() {
        let store = gio::ListStore::new::<glib::Object>();
        for _ in 0..5 {
            store.append(&glib::Object::new::<glib::Object>());
        }
        let model: SectionedModel = glib::Object::new();
        model.imp().inner.set(store.upcast()).ok();

        model.imp().split.set(3);
        assert_eq!(model.section(0), (0, 3));
        assert_eq!(model.section(2), (0, 3));
        assert_eq!(model.section(3), (3, 5));
        assert_eq!(model.section(5), (5, u32::MAX));

        // No account rows (or only them): one section.
        model.imp().split.set(5);
        assert_eq!(model.section(4), (0, 5));
        model.imp().split.set(0);
        assert_eq!(model.section(1), (0, 5));
    }
}
