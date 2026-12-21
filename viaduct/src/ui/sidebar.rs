// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

use crate::database::accounts::Account;
use crate::database::opml::OpmlFile;
use crate::models::{Feed, Folder};
use crate::network::ImageCache;
use crate::ui::tree::{TreeController, TreeControllerDelegate, TreeNode};
use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// Enum representing the items that can appear in the sidebar.
/// This acts as the `representedObject` in the `TreeNode`.
#[derive(Clone)]
pub enum SidebarItem {
    SmartFeedGroup,
    SmartFeed(String), // e.g., "Today", "All Unread", "Starred"
    /// v2.7.0 — header row for the user-defined Smart Feeds section.
    /// Only populated when at least one custom Smart Feed exists.
    CustomSmartFeedsGroup,
    /// v2.7.0 — a user-defined Smart Feed. Carries the full record
    /// (name + rules) so the timeline-fetch can run without a second
    /// store lookup.
    CustomSmartFeed(crate::smart_feeds::SmartFeed),
    Folder(Folder),
    Feed(Feed),
}

/// Port of `SidebarTreeControllerDelegate`. NetNewsWire's
/// `isReadFiltered` / `filterExceptions` live on [`ReadFeedsFilter`]
/// instead: the read filter needs the unread counts, which arrive after
/// the tree is built, so it filters the flattened rows rather than the
/// delegate's child lists.
pub struct SidebarTreeControllerDelegate {
    pub opml_file: RefCell<Option<Rc<OpmlFile>>>,
    /// v2.7.0 — user-defined Smart Feeds. Empty by default; set via
    /// `set_custom_smart_feeds` after Account loads them. The delegate
    /// emits a top-level `CustomSmartFeedsGroup` only when the list
    /// is non-empty so first-launch doesn't show an empty section.
    pub custom_smart_feeds: RefCell<Vec<crate::smart_feeds::SmartFeed>>,
}

impl Default for SidebarTreeControllerDelegate {
    fn default() -> Self {
        Self::new()
    }
}

impl SidebarTreeControllerDelegate {
    pub fn new() -> Self {
        Self {
            opml_file: RefCell::new(None),
            custom_smart_feeds: RefCell::new(Vec::new()),
        }
    }

    pub fn set_opml_file(&self, opml_file: OpmlFile) {
        self.opml_file.replace(Some(Rc::new(opml_file)));
    }

    /// v2.7.0 — replace the user-defined Smart Feed list. Call before
    /// `controller.rebuild()` so the new list lands in the next tree
    /// build.
    pub fn set_custom_smart_feeds(&self, feeds: Vec<crate::smart_feeds::SmartFeed>) {
        self.custom_smart_feeds.replace(feeds);
    }

    fn child_nodes_for_root(&self, root_node: &TreeNode) -> Vec<TreeNode> {
        let mut top_level_nodes = Vec::new();

        // Smart Feeds group
        let smart_feeds_obj = Rc::new(SidebarItem::SmartFeedGroup);
        // We recreate or find existing - for simplicity, recreate.
        let smart_feeds_node = TreeNode::new(smart_feeds_obj, Some(root_node));
        smart_feeds_node.set_can_have_child_nodes(true);
        smart_feeds_node.set_is_group_item(true);
        top_level_nodes.push(smart_feeds_node);

        // v2.7.0 — Custom Smart Feeds group, only when the user has
        // any. The empty-state cue lives in the "New Smart Feed…"
        // primary-menu entry, not as a perpetually-empty header.
        if !self.custom_smart_feeds.borrow().is_empty() {
            let csf_obj = Rc::new(SidebarItem::CustomSmartFeedsGroup);
            let csf_node = TreeNode::new(csf_obj, Some(root_node));
            csf_node.set_can_have_child_nodes(true);
            csf_node.set_is_group_item(true);
            top_level_nodes.push(csf_node);
        }

        // Feeds and Folders from OPML
        if let Some(opml) = self.opml_file.borrow().as_ref() {
            for folder in &opml.folders {
                let folder_obj = Rc::new(SidebarItem::Folder(folder.clone()));
                let folder_node = TreeNode::new(folder_obj, Some(root_node));
                folder_node.set_can_have_child_nodes(true);
                top_level_nodes.push(folder_node);
            }
            for feed in &opml.standalone_feeds {
                let feed_obj = Rc::new(SidebarItem::Feed(feed.clone()));
                let feed_node = TreeNode::new(feed_obj, Some(root_node));
                top_level_nodes.push(feed_node);
            }
        }

        top_level_nodes
    }

    fn child_nodes_for_custom_smart_feeds(&self, parent_node: &TreeNode) -> Vec<TreeNode> {
        self.custom_smart_feeds
            .borrow()
            .iter()
            .map(|sf| {
                let obj = Rc::new(SidebarItem::CustomSmartFeed(sf.clone()));
                TreeNode::new(obj, Some(parent_node))
            })
            .collect()
    }

    fn child_nodes_for_smart_feeds(&self, parent_node: &TreeNode) -> Vec<TreeNode> {
        let smart_feeds = vec![
            "Today".to_string(),
            "All Unread".to_string(),
            "Starred".to_string(),
        ];

        smart_feeds
            .into_iter()
            .map(|name| {
                let obj = Rc::new(SidebarItem::SmartFeed(name));
                TreeNode::new(obj, Some(parent_node))
            })
            .collect()
    }

    fn child_nodes_for_folder(&self, parent_node: &TreeNode, folder: &Folder) -> Vec<TreeNode> {
        folder
            .feeds
            .iter()
            .map(|feed| {
                let obj = Rc::new(SidebarItem::Feed(feed.clone()));
                TreeNode::new(obj, Some(parent_node))
            })
            .collect()
    }
}

impl TreeControllerDelegate for SidebarTreeControllerDelegate {
    fn child_nodes_for(&self, _tree_controller: &TreeController, node: &TreeNode) -> Vec<TreeNode> {
        if node.is_root() {
            return self.child_nodes_for_root(node);
        }

        if let Some(obj) = node.represented_object()
            && let Some(sidebar_item) = obj.downcast_ref::<SidebarItem>()
        {
            match sidebar_item {
                SidebarItem::SmartFeedGroup => {
                    return self.child_nodes_for_smart_feeds(node);
                }
                SidebarItem::CustomSmartFeedsGroup => {
                    return self.child_nodes_for_custom_smart_feeds(node);
                }
                SidebarItem::Folder(folder) => {
                    return self.child_nodes_for_folder(node, folder);
                }
                _ => {}
            }
        }

        Vec::new()
    }
}

/// Whether View › Hide Read Feeds hides a row: a feed or folder with no
/// unread articles, unless it is a filter exception (the selection and
/// the selected feed's folder). Port of the test in NNW
/// `SidebarTreeControllerDelegate.childNodesForContainerNode`
/// (`!filterExceptions.contains(id) && isReadFiltered && unreadCount == 0`);
/// smart feeds and the section headers always stay ("All Smart Feeds
/// should remain visible despite the Hide Read Feeds setting").
pub fn read_filter_hides(item: &SidebarItem, unread: u32, is_exception: bool) -> bool {
    matches!(item, SidebarItem::Feed(_) | SidebarItem::Folder(_)) && unread == 0 && !is_exception
}

/// View › Hide Read Feeds (NNW `toggleReadFeedsFilter:`, Shift-Command-F).
/// A `GtkCustomFilter` between the tree model and the selection, so a
/// count change re-filters the rows in place: no tree rebuild, and the
/// expansion state and badges stay as they are.
pub struct ReadFeedsFilter {
    /// NNW `SidebarTreeControllerDelegate.isReadFiltered`.
    is_read_filtered: Cell<bool>,
    /// False until the first unread-count round lands: before that every
    /// count reads zero, and the filter would hide every feed (and lose the
    /// restored selection). NNW waits for `areUnreadCountsInitialized`.
    counts_known: Cell<bool>,
    /// NNW `filterExceptions`: keys (`sidebar_item_key`) of the rows kept
    /// whatever their count.
    filter_exceptions: RefCell<HashSet<String>>,
    filter: gtk::CustomFilter,
}

impl ReadFeedsFilter {
    pub fn new() -> Rc<Self> {
        Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let weak = weak.clone();
            let filter = gtk::CustomFilter::new(move |obj| {
                let Some(this) = weak.upgrade() else {
                    return true;
                };
                !this.hides(obj)
            });
            Self {
                is_read_filtered: Cell::new(false),
                counts_known: Cell::new(false),
                filter_exceptions: RefCell::new(HashSet::new()),
                filter,
            }
        })
    }

    pub fn filter(&self) -> &gtk::CustomFilter {
        &self.filter
    }

    pub fn is_read_filtered(&self) -> bool {
        self.is_read_filtered.get()
    }

    pub fn set_read_filtered(&self, on: bool) {
        self.is_read_filtered.set(on);
    }

    pub fn set_counts_known(&self) {
        self.counts_known.set(true);
    }

    /// Replace the exceptions and re-run the filter over every row.
    pub fn refilter(&self, exceptions: HashSet<String>) {
        self.filter_exceptions.replace(exceptions);
        self.filter.changed(gtk::FilterChange::Different);
    }

    /// Keep these rows too, re-running the filter so they show.
    pub fn add_exceptions(&self, keys: impl IntoIterator<Item = String>) {
        self.filter_exceptions.borrow_mut().extend(keys);
        self.filter.changed(gtk::FilterChange::LessStrict);
    }

    fn hides(&self, obj: &glib::Object) -> bool {
        if !self.is_read_filtered.get() || !self.counts_known.get() {
            return false;
        }
        let Some(node) = obj
            .downcast_ref::<gtk::TreeListRow>()
            .and_then(|row| row.item().and_downcast::<TreeNode>())
        else {
            return false;
        };
        let Some(rep) = node.represented_object() else {
            return false;
        };
        let Some(item) = rep.downcast_ref::<SidebarItem>() else {
            return false;
        };
        let is_exception = self
            .filter_exceptions
            .borrow()
            .contains(&crate::ui::sidebar_view::sidebar_item_key(item));
        read_filter_hides(item, node.unread_count(), is_exception)
    }
}

/// The sidebar's per-feed error marks: the warning glyph on a feed row
/// whose most recent refresh this session failed, with the error as its
/// tooltip, cleared by the next successful refresh (NNW 7 surfaces the
/// same failures in its Error Log). Session-only, fed from the Activity
/// Log's `feed_errors`. A feed with no session failure falls back to the
/// persisted last HTTP status (`apply_feed_warning`).
#[derive(Default)]
pub struct FeedErrorMarks {
    /// Feed id → error text.
    errors: RefCell<HashMap<String, String>>,
    /// Every row's mark (rows recycle, so this stays near the visible row
    /// count); each is named after the feed it is bound to.
    icons: RefCell<Vec<glib::WeakRef<gtk::Image>>>,
}

/// CSS class on a mark showing a session failure, so the persisted-status
/// check that lands later from the settings fetch leaves it alone.
const SESSION_ERROR_CLASS: &str = "viaduct-feed-error";

impl FeedErrorMarks {
    fn register(&self, icon: &gtk::Image) {
        self.icons.borrow_mut().push(icon.downgrade());
    }

    /// Bind a row's mark to `feed_id` (empty for a non-feed row) and show
    /// the feed's session failure, if any.
    fn bind(&self, icon: &gtk::Image, feed_id: &str) {
        icon.set_widget_name(feed_id);
        let error = self.errors.borrow().get(feed_id).cloned();
        show_session_error(icon, error.as_deref());
    }

    /// Replace the failures, updating the bound marks whose feed changed.
    pub fn set_errors(&self, errors: HashMap<String, String>) {
        let old = self.errors.replace(errors);
        let new = self.errors.borrow();
        let changed = |id: &str| old.get(id) != new.get(id);
        self.icons.borrow_mut().retain(|weak| {
            let Some(icon) = weak.upgrade() else {
                return false;
            };
            let id = icon.widget_name();
            if !id.is_empty() && changed(&id) {
                show_session_error(&icon, new.get(id.as_str()).map(String::as_str));
            }
            true
        });
    }
}

/// Show `error` on a feed row's mark, or take a session mark down.
fn show_session_error(icon: &gtk::Image, error: Option<&str>) {
    match error {
        Some(error) => {
            icon.set_tooltip_text(Some(&format!("Last refresh failed: {error}")));
            icon.add_css_class(SESSION_ERROR_CLASS);
            icon.set_visible(true);
        }
        None if icon.has_css_class(SESSION_ERROR_CLASS) => {
            icon.remove_css_class(SESSION_ERROR_CLASS);
            icon.set_tooltip_text(None);
            icon.set_visible(false);
        }
        None => {}
    }
}

/// Port of `SidebarOutlineDataSource`.
/// This bridges the `TreeController` domain logic into a GTK `GtkTreeListModel`.
pub struct SidebarDataSource {
    tree_controller: RefCell<Option<Rc<TreeController>>>,
    root_store: gio::ListStore,
}

impl Default for SidebarDataSource {
    fn default() -> Self {
        Self::new()
    }
}

impl SidebarDataSource {
    pub fn new() -> Self {
        let root_store = gio::ListStore::new::<TreeNode>();
        Self {
            tree_controller: RefCell::new(None),
            root_store,
        }
    }

    /// Connects the tree controller to the data source and initializes the root store.
    pub fn set_tree_controller(&self, controller: Rc<TreeController>) {
        self.tree_controller.replace(Some(controller.clone()));
        self.sync_root_nodes(&controller.root_node);
    }

    /// Returns the root `gio::ListModel` to be wrapped by a `GtkTreeListModel`.
    pub fn root_model(&self) -> gio::ListStore {
        self.root_store.clone()
    }

    /// The callback used by `GtkTreeListModel` to fetch children for a node.
    /// It returns a `gio::ListModel` containing the child `TreeNode`s, or `None` if it's a leaf.
    pub fn create_child_model(item: &glib::Object) -> Option<gio::ListModel> {
        if let Some(node) = item.downcast_ref::<TreeNode>() {
            if !node.can_have_child_nodes() {
                return None;
            }

            let store = gio::ListStore::new::<TreeNode>();
            let children = node.child_nodes();
            for child in children {
                store.append(&child);
            }

            Some(store.upcast())
        } else {
            None
        }
    }

    /// Syncs the root `TreeNode`'s children into the GTK root `ListStore`.
    fn sync_root_nodes(&self, root_node: &TreeNode) {
        self.root_store.remove_all();
        for child in root_node.child_nodes() {
            self.root_store.append(&child);
        }
    }

    /// Re-syncs the root from the controller's current state. Call after the
    /// delegate's underlying data (OPML) has changed and the controller has
    /// rebuilt.
    pub fn refresh_root(&self) {
        if let Some(controller) = self.tree_controller.borrow().clone() {
            self.sync_root_nodes(&controller.root_node);
        }
    }
}

/// Sets up the Sidebar ListView with models and the row factory.
/// Returns the `SingleSelection` so the caller can connect selection-changed.
pub fn setup_sidebar_list_view(
    list_view: &gtk::ListView,
    data_source: &SidebarDataSource,
    account: Arc<Account>,
    image_cache: Arc<ImageCache>,
    read_filter: &ReadFeedsFilter,
    error_marks: Rc<FeedErrorMarks>,
) -> gtk::SingleSelection {
    let tree_model = gtk::TreeListModel::new(
        data_source.root_model(),
        false,
        true, // auto-expand
        SidebarDataSource::create_child_model,
    );
    // Hide Read Feeds filters the flattened rows (see `ReadFeedsFilter`).
    let filtered = gtk::FilterListModel::new(Some(tree_model), Some(read_filter.filter().clone()));

    let selection_model =
        gtk::SingleSelection::new(Some(crate::nnw::sidebar::model(filtered.upcast())));
    list_view.set_model(Some(&selection_model));

    let factory = gtk::SignalListItemFactory::new();

    let account_for_setup = account.clone();
    let marks_for_setup = error_marks.clone();
    factory.connect_setup(move |_factory, list_item| {
        let item = list_item
            .downcast_ref::<gtk::ListItem>()
            .expect("Needs to be ListItem");

        let expander = gtk::TreeExpander::new();

        let box_widget = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        box_widget.set_margin_start(6);
        box_widget.set_margin_end(6);
        box_widget.set_margin_top(2);
        box_widget.set_margin_bottom(2);

        // v2.6.0 drag-and-drop. Drag-source: feed rows expose their URL
        // as a string; drop-target: folder rows accept a feed URL and
        // call `Account::move_feed_to_folder`. Both controllers read
        // the bound `SidebarItem` via the `viaduct-sidebar-item`
        // set_data attached during `connect_bind`. Non-Feed rows
        // suppress the drag (return None from prepare); non-Folder
        // rows reject the drop.
        let drag_source = gtk::DragSource::new();
        drag_source.set_actions(gtk::gdk::DragAction::MOVE);
        let box_for_drag = box_widget.downgrade();
        drag_source.connect_prepare(move |_, _x, _y| {
            let bound = box_for_drag.upgrade()?;
            let item = unsafe { bound.data::<SidebarItem>("viaduct-sidebar-item")? };
            // SAFETY: `viaduct-sidebar-item` is set in `connect_bind`
            // and lives until the next bind / unbind on this widget.
            // Reading through the pointer here is fine for the
            // synchronous duration of `prepare`.
            let item = unsafe { item.as_ref() };
            match item {
                SidebarItem::Feed(feed) => {
                    Some(gtk::gdk::ContentProvider::for_value(&feed.url.to_value()))
                }
                _ => None,
            }
        });
        box_widget.add_controller(drag_source);

        let drop_target = gtk::DropTarget::new(String::static_type(), gtk::gdk::DragAction::MOVE);
        let box_for_drop = box_widget.downgrade();
        let account_for_drop = account_for_setup.clone();
        drop_target.connect_drop(move |target, value, _x, _y| {
            let Some(bound) = box_for_drop.upgrade() else {
                return false;
            };
            let item = unsafe { bound.data::<SidebarItem>("viaduct-sidebar-item") };
            let folder_name = match item.map(|p| unsafe { p.as_ref() }) {
                Some(SidebarItem::Folder(folder)) => folder.name.clone(),
                _ => return false,
            };
            let Ok(url) = value.get::<String>() else {
                return false;
            };
            let account = account_for_drop.clone();
            let target_widget = target.widget();
            // Run the DB op on tokio (Send-only future); deliver the
            // result back to the GTK thread via a oneshot. The widget
            // ref is `!Send` so it stays here in the local future.
            let (tx, rx) = tokio::sync::oneshot::channel();
            crate::spawn_on_runtime(async move {
                let _ = tx.send(account.move_feed_to_folder(&url, Some(folder_name)).await);
            });
            glib::spawn_future_local(async move {
                match rx.await {
                    Ok(Ok(_)) => {
                        if let Some(w) = target_widget {
                            let _ = w.activate_action("win.reload-sidebar", None);
                        }
                    }
                    Ok(Err(e)) => {
                        tracing::warn!(?e, "drag-and-drop: move_feed_to_folder failed");
                    }
                    Err(_) => {}
                }
            });
            true
        });
        box_widget.add_controller(drop_target);

        // Icon slot is a Stack with two pages — a symbolic GtkImage for groups
        // and folders, a ViaductAvatar for feeds and smart feeds (Phase 20c;
        // was AdwAvatar). Same row factory reused across the whole sidebar,
        // switched at bind time.
        let icon_stack = gtk::Stack::new();
        icon_stack.set_transition_type(gtk::StackTransitionType::None);
        // Non-homogeneous: a homogeneous stack measures every page, so a
        // loaded favicon on the (often invisible) avatar page would widen
        // every row — headers included — and starve the title label.
        icon_stack.set_hhomogeneous(false);

        let icon_image = gtk::Image::new();
        icon_image.set_pixel_size(16);
        icon_image.set_valign(gtk::Align::Center);
        icon_stack.add_named(&icon_image, Some("icon"));

        let avatar = crate::ui::avatar::Avatar::new(24);
        avatar.set_valign(gtk::Align::Center);
        icon_stack.add_named(&avatar, Some("avatar"));

        let label = gtk::Label::new(None);
        label.set_hexpand(true);
        label.set_halign(gtk::Align::Start);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_valign(gtk::Align::Center);

        // Feed-health indicator: shown only when a feed's last refresh
        // returned an HTTP error status (see apply_feed_warning). Hidden by
        // default and for every non-feed row.
        let warning_icon = gtk::Image::new();
        warning_icon.set_icon_name(Some("dialog-warning-symbolic"));
        warning_icon.set_pixel_size(16);
        warning_icon.set_valign(gtk::Align::Center);
        warning_icon.set_visible(false);
        marks_for_setup.register(&warning_icon);

        let badge = gtk::Label::new(None);
        badge.add_css_class("numeric");
        // Custom class flagged via apply_sidebar_styling — pill-shaped
        // background, dimmed when count is low. Doesn't affect non-badge
        // GtkLabels because of the class scope.
        badge.add_css_class("viaduct-unread-badge");
        badge.set_valign(gtk::Align::Center);

        box_widget.append(&icon_stack);
        box_widget.append(&label);
        box_widget.append(&warning_icon);
        box_widget.append(&badge);

        expander.set_child(Some(&box_widget));
        item.set_child(Some(&expander));
    });

    let account_for_bind = account;
    let image_cache_for_bind = image_cache;
    factory.connect_bind(move |_factory, list_item| {
        let account = account_for_bind.clone();
        let image_cache = image_cache_for_bind.clone();

        let item = list_item
            .downcast_ref::<gtk::ListItem>()
            .expect("Needs to be ListItem");

        let expander = item.child().and_downcast::<gtk::TreeExpander>().unwrap();
        let row = item.item().and_downcast::<gtk::TreeListRow>().unwrap();
        expander.set_list_row(Some(&row));

        let node = row.item().and_downcast::<TreeNode>().unwrap();
        let box_widget = expander.child().and_downcast::<gtk::Box>().unwrap();

        let icon_stack = box_widget
            .first_child()
            .and_downcast::<gtk::Stack>()
            .unwrap();
        let icon_image = icon_stack
            .child_by_name("icon")
            .and_downcast::<gtk::Image>()
            .unwrap();
        let avatar = icon_stack
            .child_by_name("avatar")
            .and_downcast::<crate::ui::avatar::Avatar>()
            .unwrap();
        let label = icon_stack
            .next_sibling()
            .and_downcast::<gtk::Label>()
            .unwrap();
        let warning_icon = label.next_sibling().and_downcast::<gtk::Image>().unwrap();
        let badge = warning_icon
            .next_sibling()
            .and_downcast::<gtk::Label>()
            .unwrap();

        // Reset transient row state so reused rows don't bleed across feeds.
        avatar.set_custom_image(None);
        // Clear the favicon stale-row stamp too: a row recycled from a
        // feed to a group header must not still answer the guard in
        // spawn_favicon_fetch, or the feed's late-arriving favicon paints
        // into this row's (invisible) avatar page and inflates it.
        avatar.set_widget_name("");
        warning_icon.set_visible(false);
        warning_icon.set_tooltip_text(None);
        warning_icon.remove_css_class(SESSION_ERROR_CLASS);
        warning_icon.set_widget_name("");
        // Recycled rows restore truncation; the header binds below opt out.
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_tooltip_text(None);

        // Extract domain data to bind
        let rep_obj = node.represented_object();

        if let Some(obj) = rep_obj {
            // Reset bind-time style classes so a recycled row binding to a
            // different SidebarItem doesn't keep the previous header class.
            label.remove_css_class("viaduct-sidebar-heading");
            label.remove_css_class("heading");
            label.remove_css_class("dim-label");
            if let Some(sidebar_item) = obj.downcast_ref::<SidebarItem>() {
                // Attach the bound SidebarItem to the row's content box
                // so the right-click context menu (v1.7.1) can recover
                // it via a parent-walk from the picked leaf widget.
                // Overwrites cleanly on rebind — no explicit unbind
                // needed, mirrors the timeline.rs pattern.
                unsafe {
                    box_widget
                        .set_data::<SidebarItem>("viaduct-sidebar-item", sidebar_item.clone());
                }
                match sidebar_item {
                    SidebarItem::SmartFeedGroup => {
                        label.set_text("Smart Feeds");
                        // Section headers are fixed strings with real room:
                        // never ellipsize them (NNW un-indents and protects
                        // its top-level rows for the same reason).
                        label.set_ellipsize(gtk::pango::EllipsizeMode::None);
                        // Section-header styling — bold, slightly smaller,
                        // dimmed. The slot carries a link emblem:
                        // GtkListView wants something in the icon slot.
                        label.add_css_class("viaduct-sidebar-heading");
                        icon_image.set_icon_name(Some("viaduct-smart-feeds-symbolic"));
                        icon_stack.set_visible_child_name("icon");
                    }
                    SidebarItem::SmartFeed(name) => {
                        label.set_text(name);
                        label.set_tooltip_text(Some(name));
                        icon_image.set_icon_name(Some(smart_feed_icon(name)));
                        icon_stack.set_visible_child_name("icon");
                    }
                    SidebarItem::CustomSmartFeedsGroup => {
                        label.set_text("My Smart Feeds");
                        label.set_ellipsize(gtk::pango::EllipsizeMode::None);
                        label.add_css_class("viaduct-sidebar-heading");
                        icon_image.set_icon_name(Some("viaduct-smart-feeds-symbolic"));
                        icon_stack.set_visible_child_name("icon");
                    }
                    SidebarItem::CustomSmartFeed(sf) => {
                        label.set_text(&sf.name);
                        label.set_tooltip_text(Some(&sf.name));
                        icon_image.set_icon_name(Some("system-search-symbolic"));
                        icon_stack.set_visible_child_name("icon");
                    }
                    SidebarItem::Folder(folder) => {
                        label.set_text(&folder.name);
                        label.set_tooltip_text(Some(&folder.name));
                        icon_image.set_icon_name(Some("folder-symbolic"));
                        icon_stack.set_visible_child_name("icon");
                    }
                    SidebarItem::Feed(feed) => {
                        let name = feed
                            .edited_name
                            .as_deref()
                            .or(feed.name.as_deref())
                            .unwrap_or("Unnamed Feed");
                        label.set_text(name);
                        label.set_tooltip_text(Some(name));
                        // ViaductAvatar hashes a stable colour from the text
                        // (network::color_for = NNW ColorHash) and shows
                        // initials until a favicon arrives.
                        avatar.set_text(name);
                        // Stamp the unique feed id for the favicon stale-row
                        // guard; the display name collides for same-named feeds.
                        avatar.set_widget_name(&feed.id);
                        icon_stack.set_visible_child_name("avatar");
                        error_marks.bind(&warning_icon, &feed.id);
                        spawn_favicon_fetch(
                            account.clone(),
                            image_cache.clone(),
                            feed.id.clone(),
                            avatar.clone(),
                            warning_icon.clone(),
                        );
                    }
                }
            } else {
                label.set_text("Unknown");
                icon_image.set_icon_name(Some("dialog-question-symbolic"));
                icon_stack.set_visible_child_name("icon");
            }
        } else {
            label.set_text("Root");
            icon_image.set_icon_name(Some("folder-symbolic"));
            icon_stack.set_visible_child_name("icon");
        }

        // Badge mode read fresh at bind (row recycling means a stored
        // mode would leak across rows); the notify handler re-reads it
        // the same way, so a Preferences flip lands on the next
        // recount/rebind without a global rebuild.
        let badge_mode = crate::preferences::settings()
            .map(|s| crate::preferences::unread_count_display(&s))
            .unwrap_or(crate::preferences::UnreadCountDisplay::Count);
        apply_unread_badge(&badge, badge_count(&node), badge_mode);

        // Re-render the badge whenever the node's unread count flips. Same
        // pattern as ArticleNode/notify::read in the timeline factory: id
        // stashed on the list_item, disconnected by `connect_unbind` when
        // the row recycles to a different node.
        let badge_for_notify = badge.downgrade();
        let id = node.connect_notify_local(Some("unread-count"), move |node, _| {
            if let Some(badge) = badge_for_notify.upgrade() {
                let mode = crate::preferences::settings()
                    .map(|s| crate::preferences::unread_count_display(&s))
                    .unwrap_or(crate::preferences::UnreadCountDisplay::Count);
                apply_unread_badge(&badge, badge_count(node), mode);
            }
        });
        unsafe {
            item.set_data("viaduct-unread-handler", id);
        }
    });

    factory.connect_unbind(|_factory, list_item| {
        let item = list_item
            .downcast_ref::<gtk::ListItem>()
            .expect("Needs to be ListItem");
        let Some(row) = item.item().and_downcast::<gtk::TreeListRow>() else {
            return;
        };
        let Some(node) = row.item().and_downcast::<TreeNode>() else {
            return;
        };
        unsafe {
            if let Some(id) = item.steal_data::<glib::SignalHandlerId>("viaduct-unread-handler") {
                node.disconnect(id);
            }
        }
    });

    crate::nnw::sidebar::extend(list_view, &factory);
    list_view.set_factory(Some(&factory));
    selection_model
}

/// Render the unread badge per the user's display mode (count / dot /
/// hidden; zero unread hides in every mode, as it always has). The
/// accessible label always carries the number so dot/hidden modes still
/// announce "N unread" (NNW `f74e6e220` / `813ae7b33`).
/// The count a row's badge shows. The two section headers show none, as in
/// NNW: their total is the sum of their rows, and Today, All Unread and
/// Starred overlap, so the Smart Feeds header counted most articles twice
/// (1,219 unread showed as 2,438).
fn badge_count(node: &TreeNode) -> u32 {
    let is_section_header = node
        .represented_object()
        .and_then(|obj| obj.downcast_ref::<SidebarItem>().cloned())
        .is_some_and(|item| {
            matches!(
                item,
                SidebarItem::SmartFeedGroup | SidebarItem::CustomSmartFeedsGroup
            )
        });
    if is_section_header {
        0
    } else {
        node.unread_count()
    }
}

fn apply_unread_badge(
    badge: &gtk::Label,
    count: u32,
    mode: crate::preferences::UnreadCountDisplay,
) {
    let (text, a11y) = crate::preferences::unread_badge_for(mode, count);
    match text {
        Some(text) => {
            badge.set_text(&text);
            badge.set_visible(true);
        }
        None => {
            badge.set_text("");
            badge.set_visible(false);
        }
    }
    badge.update_property(&[gtk::accessible::Property::Label(
        a11y.as_deref().unwrap_or(""),
    )]);
}

/// Show the feed-health warning when the last refresh returned an HTTP error
/// status (>= 400). A 304/200, a None (never refreshed), or a network error
/// that left the prior 2xx untouched all read as healthy. Network failures
/// aren't flagged here because we don't persist a distinct error state for
/// them yet. A session failure (`FeedErrorMarks`) outranks it.
fn apply_feed_warning(icon: &gtk::Image, last_response_code: Option<i64>) {
    if icon.has_css_class(SESSION_ERROR_CLASS) {
        return;
    }
    match last_response_code {
        Some(code) if code >= 400 => {
            icon.set_tooltip_text(Some(&format!("Last refresh failed: HTTP {code}")));
            icon.set_visible(true);
        }
        _ => {
            icon.set_tooltip_text(None);
            icon.set_visible(false);
        }
    }
}

/// Async-fetch the favicon for a feed and apply it to the row's avatar.
///
/// The flow is settings DB → favicon URL → ImageCache (in-memory → disk → net) →
/// `gdk::Texture::from_bytes` → `avatar::Avatar::set_custom_image`. Stale-row
/// guard: the row factory recycles widgets as the user scrolls, so by the time
/// the bytes arrive the row may have been re-bound to a different feed. We
/// compare the avatar's stamped feed id (`widget_name`) to the id we kicked off
/// with and bail if it changed.
fn spawn_favicon_fetch(
    account: Arc<Account>,
    image_cache: Arc<ImageCache>,
    feed_id: String,
    avatar: crate::ui::avatar::Avatar,
    warning_icon: gtk::Image,
) {
    glib::spawn_future_local(async move {
        let settings = match account.fetch_feed_settings(feed_id.clone()).await {
            Ok(Some(s)) => s,
            Ok(None) => return,
            Err(e) => {
                tracing::debug!(?e, "favicon: settings fetch failed");
                return;
            }
        };
        // Feed-health indicator rides the same settings fetch the favicon
        // needs. Stale-row guard: the avatar carries the feed id (see bind).
        if avatar.widget_name().as_str() == feed_id.as_str() {
            apply_feed_warning(&warning_icon, settings.last_response_code);
        }
        let Some(favicon_url) = settings.favicon_url.or(settings.icon_url) else {
            return;
        };
        let Some(bytes) = image_cache.favicon(&favicon_url).await else {
            return;
        };
        // Stale-row guard.
        if avatar.widget_name().as_str() != feed_id.as_str() {
            return;
        }
        let glib_bytes = glib::Bytes::from(&bytes);
        match gtk::gdk::Texture::from_bytes(&glib_bytes) {
            Ok(texture) => avatar.set_custom_image(Some(&texture)),
            Err(e) => tracing::debug!(?e, "favicon: texture decode failed"),
        }
    });
}

/// The bundled glyphs (see `icons.rs`): not every icon theme ships a
/// calendar symbolic, and mixed-theme artwork rendered the smart-feed
/// block inconsistent.
fn smart_feed_icon(name: &str) -> &'static str {
    match name {
        "Today" => "viaduct-today-symbolic",
        "All Unread" => "viaduct-all-unread-symbolic",
        "Starred" => "viaduct-starred-symbolic",
        _ => "viaduct-smart-feed-symbolic",
    }
}

/// The currently-selected sidebar row, decoded from a `gtk::SingleSelection`.
pub fn selected_sidebar_item(selection: &gtk::SingleSelection) -> Option<SidebarItem> {
    let item = selection.selected_item()?;
    let row = item.downcast_ref::<gtk::TreeListRow>()?;
    let node = row.item().and_downcast::<TreeNode>()?;
    let obj = node.represented_object()?;
    let item = obj.downcast_ref::<SidebarItem>()?;
    Some(item.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_filter_hides_only_read_feeds_and_folders_outside_the_exceptions() {
        let feed = SidebarItem::Feed(Feed {
            id: "1".into(),
            url: "https://example.com/feed".into(),
            name: None,
            edited_name: None,
            home_page_url: None,
        });
        let folder = SidebarItem::Folder(crate::models::Folder {
            name: "News".into(),
            external_id: None,
            feeds: Vec::new(),
        });
        let smart = SidebarItem::SmartFeed("Today".into());
        assert!(read_filter_hides(&feed, 0, false));
        assert!(read_filter_hides(&folder, 0, false));
        assert!(!read_filter_hides(&feed, 3, false));
        assert!(!read_filter_hides(&feed, 0, true));
        assert!(!read_filter_hides(&folder, 0, true));
        assert!(!read_filter_hides(&smart, 0, false));
        assert!(!read_filter_hides(&SidebarItem::SmartFeedGroup, 0, false));
    }
}
