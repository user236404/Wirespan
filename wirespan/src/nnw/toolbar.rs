// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! NetNewsWire's unified toolbar on macOS 26 (`MainWindowController`'s
//! toolbar items), one strip per pane:
//!
//! * the window's top left corner: window controls and the sidebar
//!   toggle, which stay put while the sidebar shows, hides or slides;
//! * sidebar: Refresh and the New Feed menu as round glass buttons at
//!   the sidebar's edge;
//! * timeline: the window title ("Feed name", "N unread" under it) and a
//!   capsule with Mark All as Read and the read-articles filter;
//! * article: a capsule with Mark Read, Star, Next Unread, Reader View,
//!   Share and Open in Browser, then the search field at the far right.
//!
//! The window buttons are GTK's own window controls at both ends of the
//! window, so each does what the desktop does for it. The
//! `window-buttons` setting picks their layout and look, live: desktop
//! style (the default) keeps the desktop's own layout; round style puts
//! close, minimize and maximize on the left as GTK 4's round buttons.
//!
//! Wirespan's own pane header bars are hidden, not rebuilt: the buttons
//! whose state Wirespan drives (sync spinner, reader toggle, share menu,
//! play video, the search entry) move into these strips, so its code keeps
//! working on them. Everything else is an action Wirespan already has.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;
use gtk::{gio, glib};

use super::icons;
use crate::ui::sidebar::SidebarItem;
use crate::ui::timeline::ArticleNode;
use crate::ui::tree::TreeNode;
use crate::ui::window::WirespanWindow;

/// The first widget at or under `root` that GtkBuilder built under the
/// template id `id`.
pub(crate) fn by_id(root: &gtk::Widget, id: &str) -> Option<gtk::Widget> {
    if root.buildable_id().as_deref() == Some(id) {
        return Some(root.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = by_id(&widget, id) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

/// The first `T` at or under `root`.
fn first<T: IsA<gtk::Widget>>(root: &gtk::Widget) -> Option<T> {
    if let Some(found) = root.downcast_ref::<T>() {
        return Some(found.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = first::<T>(&widget) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

/// Take `widget` out of whatever holds it, ready to go somewhere else.
pub(crate) fn detach(widget: &impl IsA<gtk::Widget>) {
    let widget = widget.as_ref();
    let Some(parent) = widget.parent() else {
        return;
    };
    if let Some(header) = parent.ancestor(gtk::HeaderBar::static_type()) {
        // Packed children sit in the header bar's internal boxes.
        header
            .downcast_ref::<gtk::HeaderBar>()
            .unwrap()
            .remove(widget);
    } else if let Some(bx) = parent.downcast_ref::<gtk::Box>() {
        bx.remove(widget);
    } else {
        widget.unparent();
    }
}

/// A toolbar strip: draggable like a title bar (move, double-click to
/// maximize, the window menu on right-click).
fn strip(class: &str) -> (gtk::WindowHandle, gtk::Box) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.add_css_class("nnw-toolbar");
    row.add_css_class(class);
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&row));
    (handle, row)
}

/// Hide the pane's header bar and put `toolbar` where it was.
fn replace_header(pane: &gtk::Widget, toolbar: &gtk::WindowHandle) -> Option<gtk::HeaderBar> {
    let Some(header) = first::<gtk::HeaderBar>(pane) else {
        tracing::warn!("nnw: pane without a header bar");
        return None;
    };
    let parent = header.parent()?;
    toolbar.insert_before(&parent, Some(&header));
    header.set_visible(false);
    Some(header)
}

fn image(icon: &str) -> gtk::Image {
    gtk::Image::from_icon_name(icon)
}

/// A round glass button (36pt), on its own in the toolbar.
fn glass_button(icon: &str, tooltip: &str, action: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(&image(icon))
        .tooltip_text(tooltip)
        .action_name(action)
        .valign(gtk::Align::Center)
        .build();
    button.add_css_class("nnw-glass");
    button.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    button
}

/// A button inside a capsule group.
fn capsule_button(icon: &str, tooltip: &str, action: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(&image(icon))
        .tooltip_text(tooltip)
        .action_name(action)
        .build();
    button.add_css_class("nnw-capsule-button");
    button.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    button
}

fn capsule() -> gtk::Box {
    let group = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    group.add_css_class("nnw-capsule");
    group.set_valign(gtk::Align::Center);
    group
}

/// Keep the button's help tag away while its menu is open. On Windows the
/// opening menu counts as a move of the pointer, and the tag came up over
/// the menu's first item.
pub(super) fn no_help_tag_over_menu(button: &gtk::MenuButton) {
    button.connect_active_notify(|button| {
        button.set_has_tooltip(!button.is_active() && button.tooltip_text().is_some());
    });
}

/// Restyle a button Wirespan owns for a capsule: new glyph, no frame.
fn adopt_into_capsule(button: &gtk::Widget, icon: &str) {
    detach(button);
    button.remove_css_class("flat");
    button.add_css_class("nnw-capsule-button");
    if let Some(menu) = button.downcast_ref::<gtk::MenuButton>() {
        menu.set_icon_name(icon);
        menu.set_always_show_arrow(false);
        no_help_tag_over_menu(menu);
    } else if let Some(toggle) = button.downcast_ref::<gtk::ToggleButton>() {
        toggle.set_icon_name(icon);
    } else if let Some(plain) = button.downcast_ref::<gtk::Button>() {
        plain.set_icon_name(icon);
    }
}

/// The New Feed menu (`newSidebarItemMenu`): a plus with a chevron.
fn add_menu_button() -> gtk::MenuButton {
    let menu = gio::Menu::new();
    for (label, action) in [
        ("New Feed…", "win.add-feed"),
        ("New Folder…", "win.new-folder"),
        ("New Smart Feed…", "win.new-smart-feed"),
    ] {
        let item = gio::MenuItem::new(Some(label), Some(action));
        // No shortcut beside the item, as NSMenuToolbarItem's menu shows
        // none (an empty accel overrides the one GTK would look up).
        item.set_attribute_value("accel", Some(&"".to_variant()));
        menu.append_item(&item);
    }
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    content.append(&image(icons::ADD));
    let chevron = image(icons::CHEVRON_DOWN);
    chevron.add_css_class("nnw-chevron");
    content.append(&chevron);
    content.set_halign(gtk::Align::Center);
    let button = gtk::MenuButton::builder()
        .child(&content)
        .menu_model(&menu)
        .tooltip_text("Add Item")
        .valign(gtk::Align::Center)
        .build();
    button.add_css_class("nnw-glass");
    button.add_css_class("nnw-glass-wide");
    // NSMenuToolbarItem's menu drops from the button's left edge, with no
    // arrow.
    if let Some(popover) = button.popover() {
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
    }
    button.update_property(&[gtk::accessible::Property::Label("Add Item")]);
    no_help_tag_over_menu(&button);
    button
}

/// Window controls for one end of the window. They follow the desktop's
/// button layout, and take no space when that end has none.
pub(crate) fn window_controls(side: gtk::PackType) -> gtk::WindowControls {
    let controls = gtk::WindowControls::new(side);
    controls.set_valign(gtk::Align::Center);
    controls
        .bind_property("empty", &controls, "visible")
        .invert_boolean()
        .sync_create()
        .build();
    controls
}

/// The layout that puts close, minimize and maximize on the left, as on
/// macOS; with it the end controls have nothing to show.
const MAC_LAYOUT: &str = "close,minimize,maximize:";

/// A desktop's button layout without the app icon. KDE puts one in the
/// window's top left corner, where it is a tiny copy of what the task bar
/// already shows.
fn without_icon(layout: &str) -> String {
    let side = |buttons: &str| {
        let kept: Vec<&str> = buttons
            .split(',')
            .filter(|button| button.trim() != "icon")
            .collect();
        kept.join(",")
    };
    let sides: Vec<String> = layout.split(':').map(side).collect();
    sides.join(":")
}

/// Apply the `window-buttons` setting now and whenever it changes:
/// "mac" puts round close, minimize and maximize buttons on the left,
/// where NetNewsWire's lights sit; "desktop" leaves both ends to the
/// desktop's own layout and look, but for the app icon.
/// Either way they are GTK's window controls, so each button does
/// exactly what the desktop does for it.
pub(super) fn follow_window_buttons_setting(
    start: &gtk::WindowControls,
    end: &gtk::WindowControls,
) {
    let settings = crate::preferences::settings();
    let desktop = start.settings();
    let apply = {
        let start = start.downgrade();
        let end = end.downgrade();
        let settings = settings.clone();
        let desktop = desktop.downgrade();
        move || {
            let (Some(start), Some(end)) = (start.upgrade(), end.upgrade()) else {
                return;
            };
            let mac = settings
                .as_ref()
                .is_some_and(|s| s.string(super::keys::WINDOW_BUTTONS) == "mac");
            let layout = if mac {
                Some(MAC_LAYOUT.to_string())
            } else {
                desktop
                    .upgrade()
                    .and_then(|desktop| desktop.gtk_decoration_layout())
                    .map(|layout| without_icon(&layout))
            };
            start.set_decoration_layout(layout.as_deref());
            end.set_decoration_layout(layout.as_deref());
            if mac {
                start.add_css_class("nnw-round");
            } else {
                start.remove_css_class("nnw-round");
            }
        }
    };
    let apply = Rc::new(apply);
    apply();
    {
        let apply = apply.clone();
        desktop.connect_gtk_decoration_layout_notify(move |_| apply());
    }
    if let Some(settings) = settings {
        settings.connect_changed(Some(super::keys::WINDOW_BUTTONS), move |_, _| apply());
    }
}

/// What the toolbar needs to keep up to date after it is built.
struct Toolbar {
    title: gtk::Label,
    subtitle: gtk::Label,
    read: gtk::Button,
    star: gtk::Button,
    /// Reader View, Share and Open in Browser: like Mark Read and Star,
    /// dimmed with no article selected.
    article_buttons: Vec<gtk::Widget>,
    mark_all_read: gtk::Button,
    article_handlers: RefCell<Vec<glib::SignalHandlerId>>,
    article: RefCell<Option<ArticleNode>>,
    node_handler: RefCell<Option<(TreeNode, glib::SignalHandlerId)>>,
}

pub fn install(window: &WirespanWindow) {
    let imp = window.imp();
    let sidebar = imp.sidebar_view.get();
    let timeline = imp.timeline_view.get();
    let article = imp.article_pane.get();

    // ---- Leading group: window controls and the sidebar toggle. As on
    // macOS they stay put in the window's top left corner whether the
    // sidebar is shown, hidden or sliding: they float over the panes in
    // a strip of their own, and the sidebar and timeline strips each
    // keep a gap under them (see `follow_sidebar`).
    let leading = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    leading.add_css_class("nnw-leading");
    let start_controls = window_controls(gtk::PackType::Start);
    leading.append(&start_controls);
    let toggle = glass_button(icons::TOGGLE_SIDEBAR, "Hide Sidebar", "win.toggle-sidebar");
    toggle.add_css_class("nnw-sidebar-toggle");
    leading.append(&toggle);
    let (leading_handle, leading_row) = strip("nnw-leading-toolbar");
    leading_row.append(&leading);
    leading_handle.set_halign(gtk::Align::Start);
    leading_handle.set_valign(gtk::Align::Start);
    imp.toast_overlay.get().add_overlay(&leading_handle);

    // ---- Sidebar strip.
    let (sidebar_handle, sidebar_row) = strip("nnw-sidebar-toolbar");
    // The gap under the leading group, always as wide as it.
    let sidebar_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    sidebar_row.append(&sidebar_slot);
    let leading_width = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
    leading_width.add_widget(&leading);
    leading_width.add_widget(&sidebar_slot);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    sidebar_row.append(&spacer);
    let sync = sidebar.sync_btn();
    detach(&sync);
    sync.add_css_class("nnw-glass");
    sync.set_valign(gtk::Align::Center);
    sync.set_tooltip_text(Some("Refresh"));
    if let Some(stack) = sync.child().and_downcast::<gtk::Stack>()
        && let Some(icon) = stack.child_by_name("icon").and_downcast::<gtk::Image>()
    {
        icon.set_icon_name(Some(icons::REFRESH));
        icon.set_pixel_size(-1);
    }
    sidebar_row.append(&sync);
    let add = add_menu_button();
    sidebar_row.append(&add);
    let sidebar_header = replace_header(sidebar.upcast_ref(), &sidebar_handle);

    // ---- Timeline strip.
    let (timeline_handle, timeline_row) = strip("nnw-timeline-toolbar");
    // The gap under whatever part of the leading group the sidebar no
    // longer covers: none with the sidebar shown, all of it hidden.
    let timeline_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    timeline_row.append(&timeline_slot);
    let titles = gtk::Box::new(gtk::Orientation::Vertical, 0);
    titles.add_css_class("nnw-titles");
    titles.set_hexpand(true);
    titles.set_valign(gtk::Align::Center);
    let title = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .single_line_mode(true)
        .build();
    title.add_css_class("nnw-toolbar-title");
    let subtitle = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .single_line_mode(true)
        .build();
    subtitle.add_css_class("nnw-toolbar-subtitle");
    titles.append(&title);
    titles.append(&subtitle);
    timeline_row.append(&titles);
    let timeline_group = capsule();
    let mark_all_read = capsule_button(
        icons::MARK_ALL_READ,
        "Mark All as Read",
        "win.mark-all-read",
    );
    timeline_group.append(&mark_all_read);
    let filter = filter_button(window);
    timeline_group.append(&filter);
    timeline_row.append(&timeline_group);
    replace_header(timeline.upcast_ref(), &timeline_handle);
    super::glass::underlay(&timeline_handle, super::glass::Surface::Timeline);
    super::scroll_edge::install(&timeline_handle);

    // ---- Article strip.
    let (article_handle, article_row) = strip("nnw-article-toolbar");
    let article_group = capsule();
    let read = capsule_button(icons::UNREAD, "Mark as Read", "win.toggle-read");
    let star = capsule_button(icons::STAR, "Star", "win.toggle-star");
    article_group.append(&read);
    article_group.append(&star);
    article_group.append(&capsule_button(
        icons::NEXT_UNREAD,
        "Next Unread",
        "win.next-unread",
    ));
    let article_root: &gtk::Widget = article.upcast_ref();
    let mut article_buttons = Vec::new();
    if let Some(reader) = by_id(article_root, "reader_btn") {
        adopt_into_capsule(&reader, icons::READER_VIEW);
        article_group.append(&reader);
        article_buttons.push(reader);
    }
    if let Some(share) = by_id(article_root, "share_btn") {
        adopt_into_capsule(&share, icons::SHARE);
        share.set_tooltip_text(Some("Share"));
        article_group.append(&share);
        article_buttons.push(share);
    }
    let open = capsule_button(
        icons::OPEN_IN_BROWSER,
        "Open in Browser",
        "win.open-in-browser",
    );
    article_group.append(&open);
    article_buttons.push(open.upcast());
    article_row.append(&article_group);
    if let Some(play) = by_id(article_root, "play_video_btn") {
        detach(&play);
        play.add_css_class("nnw-glass");
        play.set_valign(gtk::Align::Center);
        play.set_margin_start(8);
        article_row.append(&play);
    }
    let timeline_root: &gtk::Widget = timeline.upcast_ref();
    if let Some(entry) = by_id(timeline_root, "search_entry").and_downcast::<gtk::SearchEntry>() {
        detach(&entry);
        entry.add_css_class("nnw-search");
        entry.set_placeholder_text(Some("Search"));
        entry.set_hexpand(true);
        entry.set_halign(gtk::Align::End);
        entry.set_valign(gtk::Align::Center);
        entry.set_margin_start(8);
        // About 325pt wide when there is room (the field's natural width
        // follows its character counts), down to 150.
        entry.set_width_request(150);
        entry.set_max_width_chars(52);
        // NetNewsWire's magnifying glass in place of the theme's.
        if let Some(glass) = entry.first_child().and_downcast::<gtk::Image>() {
            glass.set_icon_name(Some(icons::SEARCH));
        }
        search_on_click(&entry);
        article_row.append(&entry);
        connect_search_title(&entry, &title, &subtitle, window);
        // Escape clears the field, as in NSSearchField, which ends the
        // search.
        entry.connect_stop_search(|entry| entry.set_text(""));
    }
    if let Some(bar) = by_id(timeline_root, "search_bar") {
        // The entry lives in the toolbar now; the bar stays (it still
        // captures typing in the timeline) but never shows.
        bar.set_visible(false);
    }
    let end_controls = window_controls(gtk::PackType::End);
    article_row.append(&end_controls);
    follow_window_buttons_setting(&start_controls, &end_controls);
    replace_header(article_root, &article_handle);
    super::glass::underlay(&article_handle, super::glass::Surface::Article);
    super::scroll_edge::install(&article_handle);

    // ---- State.
    let state = Rc::new(Toolbar {
        title,
        subtitle,
        read,
        star,
        article_buttons,
        mark_all_read,
        article_handlers: RefCell::default(),
        article: RefCell::default(),
        node_handler: RefCell::default(),
    });

    follow_sidebar(
        &imp.outer_split_view.get(),
        sidebar.upcast_ref(),
        &leading,
        &start_controls,
        &toggle,
        &timeline_slot,
        (&sidebar_row, vec![sync.upcast(), add.upcast()]),
    );
    drop(sidebar_header);

    // Title and unread count follow the sidebar selection.
    let sidebar_selection = sidebar.selection();
    {
        let state = state.clone();
        let window = window.downgrade();
        sidebar_selection.connect_selection_changed(move |selection, _, _| {
            if let Some(window) = window.upgrade() {
                state.show_sidebar_selection(selection, &window);
            }
        });
    }
    state.show_sidebar_selection(&sidebar_selection, window);
    // The total (shown when no feed is selected) is the status bar's.
    {
        let state = state.clone();
        let selection = sidebar_selection.clone();
        let window_weak = window.downgrade();
        imp.status_unread_label
            .get()
            .connect_label_notify(move |_| {
                if let Some(window) = window_weak.upgrade() {
                    state.show_sidebar_selection(&selection, &window);
                }
            });
    }

    // Mark Read and Star follow the selected article.
    let timeline_selection = timeline.selection();
    {
        let state = state.clone();
        timeline_selection.connect_selected_item_notify(move |selection| {
            state.follow_article(selection.selected_item().and_downcast::<ArticleNode>());
        });
    }
    state.follow_article(
        timeline_selection
            .selected_item()
            .and_downcast::<ArticleNode>(),
    );
}

/// Keep the panes' strips clear of the leading group (window controls and
/// sidebar toggle), which stays in the window's corner, while the sidebar
/// slides (nnw/motion.rs moves the divider frame by frame):
///
/// * the timeline strip's `slot` is as wide as the part of the group the
///   sidebar doesn't cover, so the title moves aside smoothly as it does
///   on macOS;
/// * the sidebar strip's own buttons (`sidebar_strip`: the strip and its
///   Refresh and New Feed buttons) fade out as the narrowing sidebar
///   pushes them under the group, and back in as it widens, rather than
///   passing beneath it.
///
/// The toggle's tooltip follows the sidebar too.
fn follow_sidebar(
    paned: &gtk::Paned,
    sidebar: &gtk::Widget,
    leading: &gtk::Box,
    controls: &gtk::WindowControls,
    toggle: &gtk::Button,
    slot: &gtk::Box,
    sidebar_strip: (&gtk::Box, Vec<gtk::Widget>),
) {
    let (sidebar_row, sidebar_buttons) = sidebar_strip;
    let update = {
        let paned = paned.downgrade();
        let sidebar = sidebar.downgrade();
        let leading = leading.downgrade();
        let toggle = toggle.downgrade();
        let slot = slot.downgrade();
        let sidebar_row = sidebar_row.downgrade();
        move || {
            let (
                Some(paned),
                Some(sidebar),
                Some(leading),
                Some(toggle),
                Some(slot),
                Some(sidebar_row),
            ) = (
                paned.upgrade(),
                sidebar.upgrade(),
                leading.upgrade(),
                toggle.upgrade(),
                slot.upgrade(),
                sidebar_row.upgrade(),
            )
            else {
                return;
            };
            let shown = sidebar.get_visible();
            let covered = if shown { paned.position().max(0) } else { 0 };
            let width = leading.measure(gtk::Orientation::Horizontal, -1).1;
            let gap = (width - covered).max(0);
            if slot.width_request() != gap {
                slot.set_width_request(gap);
            }
            // The sidebar never rests narrower than its strip's minimum,
            // so its buttons are whole there; narrower, the strip slides
            // left under the group and they fade out over about a third
            // of their width.
            let strip_min = sidebar_row.measure(gtk::Orientation::Horizontal, -1).0;
            let buttons: i32 = sidebar_buttons
                .iter()
                .map(|b| b.measure(gtk::Orientation::Horizontal, -1).1)
                .sum();
            let fade = (f64::from(buttons) * 0.35).max(1.0);
            let opacity = (1.0 - f64::from(strip_min - covered) / fade).clamp(0.0, 1.0);
            for button in &sidebar_buttons {
                if (button.opacity() - opacity).abs() > f64::EPSILON {
                    button.set_opacity(opacity);
                }
            }
            let tooltip = if shown {
                "Hide Sidebar"
            } else {
                "Show Sidebar"
            };
            if toggle.tooltip_text().as_deref() != Some(tooltip) {
                toggle.set_tooltip_text(Some(tooltip));
            }
        }
    };
    let update = Rc::new(update);
    update();
    {
        let update = update.clone();
        paned.connect_position_notify(move |_| update());
    }
    {
        let update = update.clone();
        sidebar.connect_visible_notify(move |_| update());
    }
    // The group's width changes with the window-buttons setting; measure
    // it again once the new layout and style are in.
    for property in ["decoration-layout", "visible", "css-classes"] {
        let update = update.clone();
        controls.connect_notify_local(Some(property), move |_, _| {
            let update = update.clone();
            glib::idle_add_local_once(move || update());
        });
    }
    {
        let update = update.clone();
        leading.connect_map(move |_| update());
    }
}

/// The read-articles filter (`toggleReadArticlesFilter`): a circled
/// funnel that fills while read articles are hidden. It flips Wirespan's
/// `win.show-read`, so it is on when that is off.
fn filter_button(window: &WirespanWindow) -> gtk::Button {
    let circle = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    circle.add_css_class("nnw-circled");
    // Homogeneous, so the glyph gets the ring's whole width and sits in
    // its middle rather than at its start.
    circle.set_homogeneous(true);
    circle.set_halign(gtk::Align::Center);
    circle.set_valign(gtk::Align::Center);
    circle.append(&image(icons::FILTER));
    let button = gtk::Button::builder()
        .child(&circle)
        .action_name("win.show-read")
        .build();
    button.add_css_class("nnw-capsule-button");

    let show = move |button: &gtk::Button, circle: &gtk::Box, showing_read: bool| {
        let label = if showing_read {
            "Hide Read Articles"
        } else {
            "Show Read Articles"
        };
        button.set_tooltip_text(Some(label));
        button.update_property(&[gtk::accessible::Property::Label(label)]);
        if showing_read {
            circle.remove_css_class("nnw-on");
        } else {
            circle.add_css_class("nnw-on");
        }
    };
    let showing =
        |state: Option<glib::Variant>| state.and_then(|v| v.get::<bool>()).unwrap_or(true);
    show(&button, &circle, showing(window.action_state("show-read")));
    let button_weak = button.downgrade();
    window.connect_action_state_changed(Some("show-read"), move |_, _, state| {
        if let Some(button) = button_weak.upgrade() {
            show(&button, &circle, showing(Some(state.clone())));
        }
    });
    button
}

/// A click on the magnifying glass or the field's rim starts typing too, as
/// in NSSearchField. GTK only takes one on the text, and what was typed
/// after the others went to the article list, where letters are shortcuts.
fn search_on_click(entry: &gtk::SearchEntry) {
    let click = gtk::GestureClick::new();
    click.connect_pressed(|click, _, _, _| {
        if let Some(entry) = click.widget() {
            entry.grab_focus();
        }
    });
    entry.add_controller(click);
}

/// While a search runs the title reads "Search: <text>" with no count
/// (`updateWindowTitle`'s search case).
fn connect_search_title(
    entry: &gtk::SearchEntry,
    title: &gtk::Label,
    subtitle: &gtk::Label,
    window: &WirespanWindow,
) {
    let title = title.clone();
    let subtitle = subtitle.clone();
    let window = window.downgrade();
    entry.connect_search_changed(move |entry| {
        let text = entry.text();
        if !text.is_empty() {
            title.set_text(&format!("Search: {text}"));
            subtitle.set_visible(false);
        } else if let Some(window) = window.upgrade() {
            // Put the selection's title back.
            let selection = window.imp().sidebar_view.get().selection();
            selection.emit_by_name::<()>("selection-changed", &[&0u32, &0u32]);
        }
    });
}

impl Toolbar {
    /// `updateWindowTitle`: the selected feed, folder or smart feed and
    /// its unread count; with only a section header selected, the app
    /// name and the total.
    fn show_sidebar_selection(&self, selection: &gtk::SingleSelection, window: &WirespanWindow) {
        if let Some((node, id)) = self.node_handler.borrow_mut().take() {
            node.disconnect(id);
        }
        let node = selection
            .selected_item()
            .and_downcast::<gtk::TreeListRow>()
            .and_then(|row| row.item())
            .and_downcast::<TreeNode>();
        let item = node
            .as_ref()
            .and_then(|node| node.represented_object())
            .and_then(|obj| obj.downcast_ref::<SidebarItem>().cloned());
        let name = match &item {
            Some(SidebarItem::Feed(feed)) => Some(feed.display_name()),
            Some(SidebarItem::Folder(folder)) => Some(folder.name.clone()),
            Some(SidebarItem::SmartFeed(name)) => Some(name.clone()),
            Some(SidebarItem::CustomSmartFeed(feed)) => Some(feed.name.clone()),
            Some(SidebarItem::SmartFeedGroup | SidebarItem::CustomSmartFeedsGroup) | None => None,
        };
        self.subtitle.set_visible(true);
        match (name, node) {
            (Some(name), Some(node)) => {
                self.title.set_text(&name);
                self.subtitle.set_text(&unread_text(node.unread_count()));
                // `validateMarkAllAsRead`: only with unread articles.
                self.mark_all_read.set_sensitive(node.unread_count() > 0);
                let subtitle = self.subtitle.clone();
                let mark_all_read = self.mark_all_read.clone();
                let id = node.connect_notify_local(Some("unread-count"), move |node, _| {
                    subtitle.set_text(&unread_text(node.unread_count()));
                    mark_all_read.set_sensitive(node.unread_count() > 0);
                });
                *self.node_handler.borrow_mut() = Some((node, id));
            }
            _ => {
                self.mark_all_read.set_sensitive(false);
                self.title.set_text(&app_name());
                self.subtitle
                    .set_text(&window.imp().status_unread_label.get().text());
            }
        }
    }

    /// Point Mark Read and Star at `node` (`validateToggleRead`,
    /// `validateToggleStarred`).
    fn follow_article(self: &Rc<Self>, node: Option<ArticleNode>) {
        if let Some(old) = self.article.borrow_mut().take() {
            for id in self.article_handlers.borrow_mut().drain(..) {
                old.disconnect(id);
            }
        }
        self.read.set_sensitive(node.is_some());
        self.star.set_sensitive(node.is_some());
        for button in &self.article_buttons {
            button.set_sensitive(node.is_some());
        }
        let Some(node) = node else {
            self.show_article_state(false, false);
            return;
        };
        self.show_article_state(node.is_read(), node.is_starred());
        let mut handlers = self.article_handlers.borrow_mut();
        for property in ["read", "starred"] {
            let state = Rc::downgrade(self);
            handlers.push(node.connect_notify_local(Some(property), move |node, _| {
                if let Some(state) = state.upgrade() {
                    state.show_article_state(node.is_read(), node.is_starred());
                }
            }));
        }
        *self.article.borrow_mut() = Some(node);
    }

    fn show_article_state(&self, read: bool, starred: bool) {
        let (icon, label) = if read {
            (icons::READ, "Mark as Unread")
        } else {
            (icons::UNREAD, "Mark as Read")
        };
        self.read.set_icon_name(icon);
        self.read.set_tooltip_text(Some(label));
        self.read
            .update_property(&[gtk::accessible::Property::Label(label)]);
        let (icon, label) = if starred {
            (icons::STAR_FILL, "Unstar")
        } else {
            (icons::STAR, "Star")
        };
        self.star.set_icon_name(icon);
        self.star.set_tooltip_text(Some(label));
        self.star
            .update_property(&[gtk::accessible::Property::Label(label)]);
    }
}

fn unread_text(count: u32) -> String {
    format!("{count} unread")
}

/// The window title with nothing selected (NetNewsWire shows its own name).
fn app_name() -> String {
    "Wirespan".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    fn an_open_menu_has_no_help_tag_over_it() {
        let menu = gio::Menu::new();
        menu.append(Some("Item"), None);
        let button = gtk::MenuButton::builder()
            .menu_model(&menu)
            .tooltip_text("Tag")
            .build();
        no_help_tag_over_menu(&button);
        let window = gtk::Window::builder().child(&button).build();
        window.present();
        for open in [true, false] {
            button.set_active(open);
            let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while button.has_tooltip() == open && std::time::Instant::now() < until {
                glib::MainContext::default().iteration(false);
            }
            assert_eq!(button.has_tooltip(), !open);
        }
        assert_eq!(button.tooltip_text().as_deref(), Some("Tag"));
        window.destroy();
    }

    #[gtk::test]
    fn a_click_on_the_magnifying_glass_starts_the_search() {
        let entry = gtk::SearchEntry::new();
        search_on_click(&entry);
        let window = gtk::Window::builder().child(&entry).build();
        window.present();
        gtk::prelude::GtkWindowExt::set_focus(&window, gtk::Widget::NONE);
        let click = entry
            .observe_controllers()
            .iter::<glib::Object>()
            .find_map(|controller| controller.ok()?.downcast::<gtk::GestureClick>().ok())
            .expect("the field takes clicks");
        click.emit_by_name::<()>("pressed", &[&1i32, &5.0f64, &5.0f64]);
        let focus = gtk::prelude::GtkWindowExt::focus(&window).expect("a place to type");
        assert!(focus.is_ancestor(&entry));
        window.destroy();
    }

    /// The template ids this module looks up still exist: if Wirespan
    /// renames one, the button would silently stay in the hidden header.
    #[gtk::test]
    fn template_ids_resolve() {
        let timeline = glib::Object::new::<crate::ui::timeline_view::TimelineView>();
        let article = glib::Object::new::<crate::ui::article_pane_view::ArticlePaneView>();
        let sidebar = glib::Object::new::<crate::ui::sidebar_view::SidebarView>();
        for id in ["search_entry", "search_bar"] {
            assert!(by_id(timeline.upcast_ref(), id).is_some(), "timeline {id}");
        }
        for id in ["reader_btn", "share_btn", "play_video_btn", "url_overlay"] {
            assert!(by_id(article.upcast_ref(), id).is_some(), "article {id}");
        }
        for id in ["menu_btn", "sync_btn"] {
            assert!(by_id(sidebar.upcast_ref(), id).is_some(), "sidebar {id}");
        }
        assert!(first::<gtk::HeaderBar>(sidebar.upcast_ref()).is_some());
    }

    /// Round style gives the start controls GTK's close, minimize and
    /// maximize buttons, in that order, and leaves the end empty.
    #[gtk::test]
    fn mac_layout_puts_every_button_at_the_start() {
        let window = gtk::Window::new();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let start = window_controls(gtk::PackType::Start);
        let end = window_controls(gtk::PackType::End);
        row.append(&start);
        row.append(&end);
        window.set_child(Some(&row));
        start.set_decoration_layout(Some(MAC_LAYOUT));
        end.set_decoration_layout(Some(MAC_LAYOUT));

        let mut kinds = Vec::new();
        let mut child = start.first_child();
        while let Some(button) = child {
            kinds.extend(
                ["close", "minimize", "maximize"]
                    .into_iter()
                    .filter(|kind| button.has_css_class(kind)),
            );
            child = button.next_sibling();
        }
        assert_eq!(kinds, ["close", "minimize", "maximize"]);
        assert!(end.is_empty());
        assert!(!end.is_visible());
        window.destroy();
    }

    #[test]
    fn the_desktops_layout_loses_only_the_icon() {
        // KDE's, GNOME's with all buttons, one with the icon among others.
        assert_eq!(
            without_icon("icon:minimize,maximize,close"),
            ":minimize,maximize,close"
        );
        assert_eq!(
            without_icon("appmenu:minimize,maximize,close"),
            "appmenu:minimize,maximize,close"
        );
        assert_eq!(without_icon("close,icon:maximize"), "close:maximize");
        assert_eq!(without_icon("icon"), "");
        assert_eq!(without_icon(":"), ":");
    }

    /// With KDE's layout the start of the toolbar is empty, so it takes no
    /// space there, and it stays so when the desktop's layout changes.
    #[gtk::test]
    fn no_app_icon_in_the_corner() {
        let window = gtk::Window::new();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let start = window_controls(gtk::PackType::Start);
        let end = window_controls(gtk::PackType::End);
        row.append(&start);
        row.append(&end);
        window.set_child(Some(&row));
        let desktop = start.settings();
        desktop.set_gtk_decoration_layout(Some("icon:close"));
        follow_window_buttons_setting(&start, &end);
        assert!(start.is_empty() && !start.is_visible());
        assert!(!end.is_empty());

        desktop.set_gtk_decoration_layout(Some("close,icon:"));
        assert_eq!(start.decoration_layout().as_deref(), Some("close:"));
        assert!(!start.is_empty() && end.is_empty());
        desktop.reset_property("gtk-decoration-layout");
        window.destroy();
    }

    #[test]
    fn unread_subtitle() {
        assert_eq!(unread_text(37), "37 unread");
    }
}
