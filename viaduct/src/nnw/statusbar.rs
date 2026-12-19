// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! NetNewsWire's status bar (`MainWindowStatusBarView`): the gear menu,
//! progress and "Updated `<time>`" in a left section as wide as the
//! sidebar, the link under the pointer (or the selected article's) from
//! 13pt past the sidebar's edge, and the article theme menu at the right.
//!
//! Viaduct's own bar is rearranged rather than replaced: its refresh label
//! and progress bar move into the left section, so `ui/refresh.rs` keeps
//! updating them (in NetNewsWire's words, through
//! [`last_refresh_text`] and [`progress_text`]).

use std::cell::RefCell;
use std::rc::Rc;

use chrono::{DateTime, Local};
use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;
use gtk::{gio, glib};
use webkit6::prelude::*;

use super::icons;
use super::toolbar::by_id;
use crate::ui::timeline::ArticleNode;
use crate::ui::window::ViaductWindow;

/// `leadingMargin`: the status bar's left padding (nnw.css).
const LEADING_MARGIN: i32 = 15;
/// `countClickAreaTrailingInset`: the count stops this far before the
/// sidebar's edge.
const COUNT_TRAILING_INSET: i32 = 20;
/// `spacingAfterDivider`, rounded: the link's text starts 13pt after it.
const LINK_LEADING: i32 = 13;
/// `leftSectionTrailingInsetWithoutSidebar`.
const LEFT_INSET_WITHOUT_SIDEBAR: i32 = 6;

/// The count label at rest (`countText()`, last-refresh mode): the time
/// alone today, otherwise the numeric date and the time; "Not updated
/// yet" before the first refresh.
pub fn last_refresh_text(last: Option<DateTime<Local>>) -> String {
    let Some(last) = last else {
        return "Not updated yet".to_owned();
    };
    let time = super::timeline::short_time(&last);
    if last.date_naive() == Local::now().date_naive() {
        format!("Updated {time}")
    } else {
        format!("Updated {}, {time}", numeric_date(&last))
    }
}

/// The count label during a refresh.
pub fn progress_text(completed: usize, total: usize) -> String {
    format!("{completed} of {total}")
}

/// The locale's numeric date ("12/17/26", "17.12.26").
fn numeric_date(when: &DateTime<Local>) -> String {
    glib::DateTime::from_unix_local(when.timestamp())
        .ok()
        .and_then(|d| d.format("%x").ok())
        .map(|s| s.to_string())
        .unwrap_or_else(|| when.format("%Y-%m-%d").to_string())
}

/// The link as the bar shows it: without an http or https scheme.
fn display_link(link: &str) -> &str {
    link.strip_prefix("https://")
        .or_else(|| link.strip_prefix("http://"))
        .unwrap_or(link)
}

/// The article theme schema nick for a `THEMES` id.
fn theme_nick(id: &str) -> String {
    id.replace('_', "-")
}

/// NetNewsWire's own theme, which "auto" picks in this appearance.
const DEFAULT_THEME: &str = "default";

/// The picker's entry for a stored nick: "auto" is NetNewsWire's Default
/// while this appearance is on, as NetNewsWire has no "automatic" theme.
fn picked(nick: &str, appearance_on: bool) -> &str {
    match nick {
        "auto" | "" if appearance_on => DEFAULT_THEME,
        "" => "auto",
        nick => nick,
    }
}

/// The nick to store for a picker entry: picking Default goes back to
/// "auto", the appearance's own default.
fn stored(entry: &str) -> &str {
    if entry == DEFAULT_THEME {
        "auto"
    } else {
        entry
    }
}

/// `nnw.article-theme`: the article theme setting, seen through
/// [`picked`] and [`stored`].
fn theme_action(settings: &gio::Settings) -> gio::SimpleAction {
    let key = crate::preferences::keys::ARTICLE_THEME;
    let state = || picked(&settings.string(key), super::enabled()).to_variant();
    let action =
        gio::SimpleAction::new_stateful("article-theme", Some(glib::VariantTy::STRING), &state());
    action.connect_change_state(glib::clone!(
        #[strong]
        settings,
        move |_, value| {
            let Some(entry) = value.and_then(|value| value.get::<String>()) else {
                return;
            };
            let nick = stored(&entry);
            if settings.string(key) != nick
                && let Err(error) = settings.set_string(key, nick)
            {
                tracing::warn!("article theme {nick}: {error}");
            }
        }
    ));
    let sync = {
        let action = action.downgrade();
        let settings = settings.clone();
        move || {
            if let Some(action) = action.upgrade() {
                let nick = settings.string(key);
                action.set_state(&picked(&nick, super::enabled()).to_variant());
            }
        }
    };
    {
        let sync = sync.clone();
        settings.connect_changed(Some(key), move |_, _| sync());
    }
    super::connect_appearance_changed(sync);
    action
}

/// The theme menu's title for a schema nick.
fn theme_title(nick: &str, appearance_on: bool) -> String {
    let nick = picked(nick, appearance_on);
    if nick == "auto" {
        return "Automatic".to_owned();
    }
    let id = nick.replace('-', "_");
    crate::ui::article_renderer::THEMES
        .iter()
        .find(|theme| theme.id == id)
        .map(|theme| theme.display_name.to_owned())
        .unwrap_or_else(|| nick.to_owned())
}

pub fn install(window: &ViaductWindow) {
    let imp = window.imp();
    let label = imp.refresh_progress_label.get();
    let Some(bar) = label.parent().and_downcast::<gtk::Box>() else {
        return;
    };
    bar.set_spacing(0);

    // This appearance's own actions: `nnw.article-theme` and
    // `nnw.copy-link`.
    let actions = gio::SimpleActionGroup::new();
    window.insert_action_group("nnw", Some(&actions));
    if let Some(settings) = crate::preferences::settings() {
        actions.add_action(&theme_action(&settings));
    }
    // The article pane reads in Default while this appearance is on:
    // re-render when it is switched.
    let pane = imp.article_pane.get().downgrade();
    super::connect_appearance_changed(move || {
        if let Some(pane) = pane.upgrade() {
            pane.refresh_render();
        }
    });

    // ---- Left section: gear, progress, count.
    let left = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    left.add_css_class("nnw-status-left");
    // The count label expands within the section, not the section itself.
    left.set_hexpand(false);
    left.append(&gear_button(window, &actions));
    let progress = imp.refresh_progress_bar.get();
    bar.remove(&progress);
    progress.set_width_request(40);
    progress.set_margin_end(6);
    left.append(&progress);
    bar.remove(&label);
    label.set_margin_end(COUNT_TRAILING_INSET);
    label.remove_css_class("dim-label");
    label.remove_css_class("caption");
    label.add_css_class("nnw-count");
    left.append(&label);
    bar.prepend(&left);
    imp.status_unread_label.get().set_visible(false);

    // ---- The link.
    let link = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .single_line_mode(true)
        .margin_start(LINK_LEADING)
        .build();
    link.add_css_class("nnw-link");
    link.insert_after(&bar, Some(&left));
    let shown = Rc::new(LinkState::default());
    install_link(window, &link, &shown, &actions);

    // ---- The theme menu.
    bar.append(&theme_button(&actions));

    // The left section is as wide as the sidebar, or just its content
    // when the sidebar is hidden.
    let outer = imp.outer_split_view.get();
    let sidebar = imp.sidebar_view.get();
    let fit = {
        let left = left.downgrade();
        let outer = outer.downgrade();
        let sidebar = sidebar.downgrade();
        move || {
            let (Some(left), Some(outer), Some(sidebar)) =
                (left.upgrade(), outer.upgrade(), sidebar.upgrade())
            else {
                return;
            };
            if sidebar.get_visible() {
                left.set_size_request((outer.position() - LEADING_MARGIN).max(0), -1);
                left.set_margin_end(0);
            } else {
                left.set_size_request(-1, -1);
                left.set_margin_end(LEFT_INSET_WITHOUT_SIDEBAR);
            }
        }
    };
    fit();
    {
        let fit = fit.clone();
        outer.connect_position_notify(move |_| fit());
    }
    sidebar.connect_visible_notify(move |_| {
        let fit = fit.clone();
        glib::idle_add_local_once(fit);
    });
}

/// The gear menu (`statusBarViewGearMenu`, MainWindowController.swift and
/// SidebarViewController+ContextualMenus.swift): Refresh and the sidebar
/// toggle; New Feed and New Folder; then, when something is selected, its
/// name as a dim header with its own commands indented under it, grouped
/// as NetNewsWire groups them. It is built anew each time it opens.
///
/// For a feed: Mark All as Read; Open Home Page; Copy Feed URL and Copy
/// Home Page URL; the Notify About New Articles and Always Use Reader View
/// toggles; Rename, Move to Folder (Viaduct's; NetNewsWire moves feeds by
/// dragging) and Delete. A folder or a smart feed has Mark All as Read
/// (Viaduct can't rename or delete folders); a custom smart feed also has
/// Delete.
///
/// The commands of Viaduct's main menu (sorting, OPML, accounts,
/// Preferences, Quit), whose button is gone in this layout and which live
/// in NetNewsWire's menu bar, follow under More.
fn gear_button(window: &ViaductWindow, actions: &gio::SimpleActionGroup) -> gtk::MenuButton {
    let menu = gio::Menu::new();

    let top = gio::Menu::new();
    top.append(Some("Refresh"), Some("win.refresh"));
    top.append(Some("Hide Sidebar"), Some("win.toggle-sidebar"));
    menu.append_section(None, &top);

    let add = gio::Menu::new();
    add.append(Some("New Feed…"), Some("win.add-feed"));
    add.append(Some("New Folder…"), Some("win.new-folder"));
    menu.append_section(None, &add);

    // The selection's groups go between New Folder and More, rebuilt each
    // time the menu opens (each a section of its own, so GTK separates
    // them as NetNewsWire does).
    let more = more_menu(window);
    menu.append_section(None, &more);

    // No shortcuts beside the items, as in NetNewsWire's gear menu.
    for section in [&top, &add] {
        hide_accels(section);
    }

    let content = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    content.append(&gtk::Image::from_icon_name(icons::GEAR));
    let chevron = gtk::Image::from_icon_name(icons::CHEVRON_DOWN);
    chevron.add_css_class("nnw-chevron");
    content.append(&chevron);
    let button = gtk::MenuButton::builder()
        .child(&content)
        .menu_model(&menu)
        .tooltip_text("Actions")
        .valign(gtk::Align::Center)
        .margin_end(12)
        .build();
    button.add_css_class("nnw-gear");
    button.update_property(&[gtk::accessible::Property::Label("Actions")]);
    menu_like(&button, gtk::Align::Start);

    let gear = Rc::new(GearFeed {
        feed: RefCell::default(),
        actions: actions.clone(),
    });
    install_gear_actions(window, &gear);
    {
        let window = window.downgrade();
        button.connect_active_notify(move |button| {
            if !button.is_active() {
                return;
            }
            let Some(window) = window.upgrade() else {
                return;
            };
            let showing = window.imp().sidebar_view.get().get_visible();
            top.remove(1);
            let toggle = gio::MenuItem::new(
                Some(if showing {
                    "Hide Sidebar"
                } else {
                    "Show Sidebar"
                }),
                Some("win.toggle-sidebar"),
            );
            toggle.set_attribute_value("accel", Some(&"".to_variant()));
            top.insert_item(1, &toggle);
            // Drop the last time's groups (everything between New Folder
            // and More), then add this time's.
            while menu.n_items() > 3 {
                menu.remove(2);
            }
            for (i, group) in selection_groups(&window, &gear).iter().enumerate() {
                menu.insert_section(2 + i as i32, None, group);
            }
        });
    }
    button
}

/// Items under a selection's header sit one level in (NSMenuItem's
/// indentationLevel 1, about 12pt): two en spaces of the 13pt menu font.
const INDENT: &str = "\u{2002}\u{2002}";

/// Give every item in `menu` an empty accel, so no shortcut shows.
fn hide_accels(menu: &gio::Menu) {
    let items: Vec<gio::MenuItem> = (0..menu.n_items())
        .map(|i| gio::MenuItem::from_model(menu, i))
        .collect();
    menu.remove_all();
    for item in items {
        item.set_attribute_value("accel", Some(&"".to_variant()));
        menu.append_item(&item);
    }
}

fn item(label: &str, action: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(&format!("{INDENT}{label}")), Some(action));
    item.set_attribute_value("accel", Some(&"".to_variant()));
    item
}

fn section(items: &[gio::MenuItem]) -> gio::Menu {
    let section = gio::Menu::new();
    for item in items {
        section.append_item(item);
    }
    section
}

/// The feed the gear menu's feed commands act on, and the `nnw` action
/// group its own commands live in.
struct GearFeed {
    feed: RefCell<Option<crate::models::Feed>>,
    actions: gio::SimpleActionGroup,
}

/// The gear menu's groups for what the sidebar has selected now, and
/// point Viaduct's feed, folder and smart feed commands at it (they act
/// on the "clicked" item, as from a right-click).
fn selection_groups(window: &ViaductWindow, gear: &GearFeed) -> Vec<gio::Menu> {
    use crate::ui::sidebar::SidebarItem;
    let mut block = Vec::new();
    gear.feed.replace(None);
    let sidebar = window.imp().sidebar_view.get();
    let Some(selected) = crate::ui::sidebar::selected_sidebar_item(&sidebar.selection()) else {
        return block;
    };
    // The dim header: an item with no command, which GTK shows disabled.
    let header = |name: &str| {
        let header = gio::MenuItem::new(Some(name), Some("nnw.gear-header"));
        header.set_attribute_value("accel", Some(&"".to_variant()));
        header
    };
    match selected {
        SidebarItem::Feed(feed) => {
            let name = crate::ui::sidebar_view::display_name_for_feed(&feed);
            *sidebar.imp().right_clicked_feed.borrow_mut() = Some(feed.clone());
            block.push(section(&[
                header(&name),
                item("Mark All as Read", "win.mark-feed-read"),
            ]));
            if feed.home_page_url.is_some() {
                block.push(section(&[item("Open Home Page", "nnw.open-home-page")]));
            }
            let mut copies = vec![item("Copy Feed URL", "win.copy-feed-url")];
            if feed.home_page_url.is_some() {
                copies.push(item("Copy Home Page URL", "nnw.copy-home-page-url"));
            }
            block.push(section(&copies));
            block.push(section(&[
                item("Notify About New Articles", "nnw.feed-notify"),
                item("Always Use Reader View", "nnw.feed-reader-view"),
            ]));
            block.push(section(&[
                item("Rename", "win.rename-feed"),
                item("Move to Folder…", "win.move-feed"),
                item("Delete", "win.delete-feed"),
            ]));
            load_feed_settings(window, &gear.actions, &feed);
            gear.feed.replace(Some(feed));
        }
        SidebarItem::Folder(folder) => {
            let name = folder.name.clone();
            *sidebar.imp().right_clicked_folder.borrow_mut() = Some(folder);
            block.push(section(&[
                header(&name),
                item("Mark All as Read", "win.mark-folder-read"),
            ]));
        }
        SidebarItem::SmartFeed(name) => {
            block.push(section(&[
                header(&name),
                item("Mark All as Read", "win.mark-all-read"),
            ]));
        }
        SidebarItem::CustomSmartFeed(smart) => {
            let name = smart.name.clone();
            *window.imp().right_clicked_smart_feed.borrow_mut() = Some(smart);
            block.push(section(&[
                header(&name),
                item("Mark All as Read", "win.mark-all-read"),
            ]));
            block.push(section(&[item("Delete", "win.delete-smart-feed")]));
        }
        SidebarItem::SmartFeedGroup | SidebarItem::CustomSmartFeedsGroup => {}
    }
    block
}

/// The gear menu's own commands, in the `nnw` group: the disabled header,
/// the home page commands and the two feed settings.
fn install_gear_actions(window: &ViaductWindow, gear: &Rc<GearFeed>) {
    let actions = &gear.actions;
    let header = gio::SimpleAction::new("gear-header", None);
    header.set_enabled(false);
    actions.add_action(&header);

    let open = gio::SimpleAction::new("open-home-page", None);
    {
        let gear = gear.clone();
        let window = window.downgrade();
        open.connect_activate(move |_, _| {
            let url = gear
                .feed
                .borrow()
                .as_ref()
                .and_then(|feed| feed.home_page_url.clone());
            if let (Some(url), Some(window)) = (url, window.upgrade()) {
                gtk::UriLauncher::new(&url).launch(Some(&window), gio::Cancellable::NONE, |_| {});
            }
        });
    }
    actions.add_action(&open);

    let copy = gio::SimpleAction::new("copy-home-page-url", None);
    {
        let gear = gear.clone();
        let window = window.downgrade();
        copy.connect_activate(move |_, _| {
            let url = gear
                .feed
                .borrow()
                .as_ref()
                .and_then(|feed| feed.home_page_url.clone());
            if let (Some(url), Some(window)) = (url, window.upgrade()) {
                window.clipboard().set_text(&url);
            }
        });
    }
    actions.add_action(&copy);

    for (name, which) in [
        ("feed-notify", FeedSetting::Notify),
        ("feed-reader-view", FeedSetting::ReaderView),
    ] {
        let action = gio::SimpleAction::new_stateful(name, None, &false.to_variant());
        let gear = gear.clone();
        let window = window.downgrade();
        action.connect_change_state(move |action, value| {
            let Some(on) = value.and_then(|v| v.get::<bool>()) else {
                return;
            };
            action.set_state(&on.to_variant());
            let feed = gear.feed.borrow().clone();
            if let (Some(feed), Some(window)) = (feed, window.upgrade()) {
                save_feed_setting(&window, feed, which, on);
            }
        });
        actions.add_action(&action);
    }
}

#[derive(Clone, Copy)]
enum FeedSetting {
    Notify,
    ReaderView,
}

/// Show the feed's two settings on the toggles (unset until they load).
fn load_feed_settings(
    window: &ViaductWindow,
    actions: &gio::SimpleActionGroup,
    feed: &crate::models::Feed,
) {
    let set = |name: &str, on: bool| {
        if let Some(action) = actions
            .lookup_action(name)
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_state(&on.to_variant());
        }
    };
    set("feed-notify", false);
    set("feed-reader-view", false);
    let account = window.account();
    let id = feed.id.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    crate::spawn_on_runtime(async move {
        let _ = tx.send(account.fetch_feed_settings(id).await);
    });
    let actions = actions.downgrade();
    glib::spawn_future_local(async move {
        let (Ok(Ok(Some(settings))), Some(actions)) = (rx.await, actions.upgrade()) else {
            return;
        };
        for (name, on) in [
            ("feed-notify", settings.new_article_notifications_enabled),
            ("feed-reader-view", settings.reader_view_always_enabled),
        ] {
            if let Some(action) = actions
                .lookup_action(name)
                .and_downcast::<gio::SimpleAction>()
            {
                action.set_state(&on.to_variant());
            }
        }
    });
}

/// Store one of the feed's settings, as the Feed Settings dialog does.
fn save_feed_setting(
    window: &ViaductWindow,
    feed: crate::models::Feed,
    which: FeedSetting,
    on: bool,
) {
    let account = window.account();
    crate::spawn_on_runtime(async move {
        let existing = account
            .fetch_feed_settings(feed.id.clone())
            .await
            .ok()
            .flatten();
        let mut settings = existing.unwrap_or_else(|| crate::models::FeedSettings {
            feed_id: feed.id.clone(),
            feed_url: feed.url.clone(),
            home_page_url: feed.home_page_url.clone(),
            icon_url: None,
            favicon_url: None,
            edited_name: feed.edited_name.clone(),
            content_hash: None,
            last_modified: None,
            etag: None,
            date_created: None,
            max_age: None,
            authors_json: None,
            folder_relationship_json: None,
            last_check_date: None,
            reader_view_always_enabled: false,
            new_article_notifications_enabled: false,
            last_response_code: None,
            favicon_discovery_at: None,
        });
        match which {
            FeedSetting::Notify => settings.new_article_notifications_enabled = on,
            FeedSetting::ReaderView => settings.reader_view_always_enabled = on,
        }
        if let Err(error) = account.upsert_feed_settings(settings).await {
            tracing::warn!(?error, "feed setting upsert failed");
        }
    });
}

/// More: Viaduct's main menu (sorting, the read filter, OPML, accounts,
/// Preferences, Quit), which NetNewsWire keeps in the menu bar.
fn more_menu(window: &ViaductWindow) -> gio::Menu {
    let more = gio::Menu::new();
    let sort = gio::Menu::new();
    for (label, target) in [
        ("Newest First", "newest-first"),
        ("Oldest First", "oldest-first"),
        ("Title, A to Z", "title-ascending"),
        ("Title, Z to A", "title-descending"),
    ] {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some("win.timeline-sort"), Some(&target.to_variant()));
        sort.append_item(&item);
    }
    let view = gio::Menu::new();
    view.append_submenu(Some("Sort Articles"), &sort);
    view.append(Some("Show Read Articles"), Some("win.show-read"));
    more.append_section(None, &view);
    // Viaduct's main menu, less its first section (New Feed and the like).
    let sidebar = window.imp().sidebar_view.get();
    if let Some(primary) = by_id(sidebar.upcast_ref(), "menu_btn")
        .and_downcast::<gtk::MenuButton>()
        .and_then(|button| button.menu_model())
    {
        for index in 1..primary.n_items() {
            if let Some(section) = primary.item_link(index, gio::MENU_LINK_SECTION) {
                more.append_section(None, &section);
            }
        }
    }
    let menu = gio::Menu::new();
    menu.append_submenu(Some("More"), &more);
    menu
}

/// Open the button's popover as AppKit opens a pop-up menu: no arrow,
/// and lined up with the button's edge (`align`) rather than centered on
/// it, so the gear's menu doesn't hang past the window's left side.
fn menu_like(button: &gtk::MenuButton, align: gtk::Align) {
    if let Some(popover) = button.popover() {
        popover.set_has_arrow(false);
        popover.set_halign(align);
    }
}

/// The theme pop-up button: the current theme's name with up-and-down
/// chevrons, a menu of the themes, then Viaduct's text size and line
/// spacing (the article pane's own button is gone here) where NetNewsWire
/// has Open Themes Folder and Open Themes Gallery (Viaduct's themes are
/// built in, so it has neither).
fn theme_button(actions: &gio::SimpleActionGroup) -> gtk::MenuButton {
    let menu = gio::Menu::new();
    let theme_item = |title: &str, nick: &str| {
        let item = gio::MenuItem::new(Some(title), None);
        item.set_action_and_target_value(Some("nnw.article-theme"), Some(&nick.to_variant()));
        item
    };
    // As NetNewsWire lists them (ArticleThemesManager+Menu.swift): Default,
    // a separator, then the rest by name, the current one checked.
    let default = gio::Menu::new();
    default.append_item(&theme_item("Default", DEFAULT_THEME));
    menu.append_section(None, &default);
    // Viaduct's own Adwaita theme isn't NetNewsWire's, so it stays in
    // Preferences only.
    let mut others: Vec<_> = crate::ui::article_renderer::THEMES
        .iter()
        .filter(|theme| !matches!(theme.id, DEFAULT_THEME | "adwaita"))
        .collect();
    others.sort_by_key(|theme| theme.display_name.to_lowercase());
    let themes = gio::Menu::new();
    for theme in others {
        themes.append_item(&theme_item(theme.display_name, &theme_nick(theme.id)));
    }
    menu.append_section(None, &themes);

    // Viaduct's text size and line spacing, as two compact menu rows
    // with steppers, then Reset as an ordinary item.
    const APPEARANCE: &str = "nnw-article-appearance";
    let item = gio::MenuItem::new(None, None);
    item.set_attribute_value("custom", Some(&APPEARANCE.to_variant()));
    let section = gio::Menu::new();
    section.append_item(&item);
    let reset = gio::MenuItem::new(Some("Reset Text Size and Spacing"), Some("nnw.reset-text"));
    section.append_item(&reset);
    menu.append_section(None, &section);
    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    popover.add_child(&text_controls(actions), APPEARANCE);

    let title = gtk::Label::new(None);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 3);
    content.append(&title);
    let chevrons = gtk::Image::from_icon_name(icons::CHEVRON_UP_DOWN);
    chevrons.add_css_class("nnw-chevron");
    content.append(&chevrons);
    let button = gtk::MenuButton::builder()
        .child(&content)
        .popover(&popover)
        .tooltip_text("Article Theme")
        .valign(gtk::Align::Center)
        .margin_start(8)
        .build();
    button.add_css_class("nnw-theme");
    button.update_property(&[gtk::accessible::Property::Label("Article Theme")]);
    menu_like(&button, gtk::Align::End);

    if let Some(settings) = crate::preferences::settings() {
        let key = crate::preferences::keys::ARTICLE_THEME;
        let update = {
            let title = title.downgrade();
            let settings = settings.clone();
            move || {
                if let Some(title) = title.upgrade() {
                    title.set_text(&theme_title(&settings.string(key), super::enabled()));
                }
            }
        };
        update();
        {
            let update = update.clone();
            settings.connect_changed(Some(key), move |_, _| update());
        }
        super::connect_appearance_changed(update);
    }
    button
}

/// One of the theme menu's steppers: a setting, its range and step, and
/// how its value reads.
struct TextStepper {
    name: &'static str,
    key: &'static str,
    min: i32,
    max: i32,
    step: i32,
    show: fn(i32) -> String,
}

/// Text size (75 to 200 %, by 5) and line spacing (70 to 160 %, by 10):
/// a menu row each, the name on the left and a small stepper on the
/// right, written straight to the settings the article pane follows.
/// Both are a share of the article theme's own size and spacing
/// (`article.rs`). Line spacing is stored as Viaduct's
/// `article-line-height`, where 150 (1.5×) is the theme's own spacing,
/// so it steps by 15.
/// Reset (`nnw.reset-text`) is dim while both are at their defaults.
fn text_controls(actions: &gio::SimpleActionGroup) -> gtk::Box {
    use crate::preferences::keys::{ARTICLE_FONT_SCALE, ARTICLE_LINE_HEIGHT};
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.add_css_class("nnw-text-controls");
    let Some(settings) = crate::preferences::settings() else {
        return column;
    };
    let rows = [
        TextStepper {
            name: "Text Size",
            key: ARTICLE_FONT_SCALE,
            min: 75,
            max: 200,
            step: 5,
            show: |v| format!("{v}%"),
        },
        TextStepper {
            name: "Line Spacing",
            key: ARTICLE_LINE_HEIGHT,
            min: 105,
            max: 240,
            step: 15,
            show: |v| format!("{}%", (f64::from(v) / 1.5).round()),
        },
    ];
    for TextStepper {
        name,
        key,
        min,
        max,
        step,
        show,
    } in rows
    {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("nnw-text-row");
        let label = gtk::Label::new(Some(name));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        row.append(&label);

        let stepper = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        stepper.add_css_class("nnw-stepper");
        stepper.set_valign(gtk::Align::Center);
        let less = gtk::Button::from_icon_name(icons::WINDOW_MINIMIZE);
        let value = gtk::Label::new(None);
        value.add_css_class("nnw-stepper-value");
        let more = gtk::Button::from_icon_name(icons::ADD);
        less.update_property(&[gtk::accessible::Property::Label(&format!("Smaller {name}"))]);
        more.update_property(&[gtk::accessible::Property::Label(&format!("Larger {name}"))]);
        stepper.append(&less);
        stepper.append(&value);
        stepper.append(&more);
        row.append(&stepper);
        column.append(&row);

        let sync = {
            let settings = settings.clone();
            let (value, less, more) = (value.downgrade(), less.downgrade(), more.downgrade());
            move || {
                let current = settings.int(key);
                if let (Some(value), Some(less), Some(more)) =
                    (value.upgrade(), less.upgrade(), more.upgrade())
                {
                    value.set_text(&show(current));
                    less.set_sensitive(current > min);
                    more.set_sensitive(current < max);
                }
            }
        };
        sync();
        settings.connect_changed(Some(key), move |_, _| sync());
        for (button, delta) in [(&less, -step), (&more, step)] {
            let settings = settings.clone();
            button.connect_clicked(move |_| {
                // Snap to the step, so a value set elsewhere lands on it.
                let current = settings.int(key);
                let next = ((current + delta) / step * step).clamp(min, max);
                if let Err(error) = settings.set_int(key, next) {
                    tracing::warn!("{key} {next}: {error}");
                }
            });
        }
    }

    let reset = gio::SimpleAction::new("reset-text", None);
    let at_defaults = {
        let settings = settings.clone();
        move || settings.int(ARTICLE_FONT_SCALE) == 100 && settings.int(ARTICLE_LINE_HEIGHT) == 150
    };
    reset.set_enabled(!at_defaults());
    {
        let settings = settings.clone();
        reset.connect_activate(move |_, _| {
            for key in [ARTICLE_FONT_SCALE, ARTICLE_LINE_HEIGHT] {
                settings.reset(key);
            }
        });
    }
    {
        let reset = reset.downgrade();
        settings.connect_changed(None, move |_, key| {
            if (key == ARTICLE_FONT_SCALE || key == ARTICLE_LINE_HEIGHT)
                && let Some(reset) = reset.upgrade()
            {
                reset.set_enabled(!at_defaults());
            }
        });
    }
    actions.add_action(&reset);
    column
}

/// What the link label shows: the hovered link while there is one,
/// otherwise the selected article's.
#[derive(Default)]
struct LinkState {
    hovered: RefCell<Option<String>>,
    selected: RefCell<Option<String>>,
}

impl LinkState {
    fn current(&self) -> Option<String> {
        self.hovered
            .borrow()
            .clone()
            .or_else(|| self.selected.borrow().clone())
    }

    fn show(&self, label: &gtk::Label) {
        let link = self.current();
        label.set_text(link.as_deref().map(display_link).unwrap_or(""));
        label.set_tooltip_text(link.as_deref());
    }
}

fn install_link(
    window: &ViaductWindow,
    label: &gtk::Label,
    state: &Rc<LinkState>,
    actions: &gio::SimpleActionGroup,
) {
    let imp = window.imp();

    if let Some(web_view) = imp.article_pane.get().web_view() {
        let state = state.clone();
        let label = label.clone();
        web_view.connect_mouse_target_changed(move |_, hit, _| {
            let link = hit
                .context_is_link()
                .then(|| hit.link_uri())
                .flatten()
                .map(|uri| uri.to_string());
            *state.hovered.borrow_mut() = link;
            state.show(&label);
        });
    }

    let selection = imp.timeline_view.get().selection();
    {
        let state = state.clone();
        let label = label.clone();
        selection.connect_selected_item_notify(move |selection| {
            let article = selection
                .selected_item()
                .and_downcast::<ArticleNode>()
                .and_then(|node| node.article());
            *state.selected.borrow_mut() = article.and_then(|a| a.external_url.or(a.url));
            state.show(&label);
        });
    }

    // Right-click: Copy, which copies the whole link, scheme included.
    let copy = gio::SimpleAction::new("copy-link", None);
    {
        let state = state.clone();
        let label = label.downgrade();
        copy.connect_activate(move |_, _| {
            if let (Some(link), Some(label)) = (state.current(), label.upgrade()) {
                label.clipboard().set_text(&link);
            }
        });
    }
    actions.add_action(&copy);
    let menu = gio::Menu::new();
    menu.append(Some("Copy"), Some("nnw.copy-link"));
    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    popover.set_parent(label);
    popover.set_has_arrow(false);
    let click = gtk::GestureClick::builder().button(3).build();
    {
        let state = state.clone();
        click.connect_pressed(move |_, _, x, y| {
            if state.current().is_some() {
                popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
                popover.popup();
            }
        });
    }
    label.add_controller(click);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_refresh_reads_like_netnewswire() {
        assert_eq!(last_refresh_text(None), "Not updated yet");
        let now = Local::now();
        assert_eq!(
            last_refresh_text(Some(now)),
            format!("Updated {}", super::super::timeline::short_time(&now))
        );
        let older = now - chrono::Duration::days(3);
        let text = last_refresh_text(Some(older));
        assert!(text.starts_with("Updated "), "{text}");
        assert!(
            text.ends_with(&super::super::timeline::short_time(&older)),
            "{text}"
        );
        assert!(
            text.contains(", "),
            "an older stamp carries its date: {text}"
        );
        assert_eq!(progress_text(3, 40), "3 of 40");
    }

    #[test]
    fn links_drop_only_web_schemes() {
        assert_eq!(display_link("https://example.com/a"), "example.com/a");
        assert_eq!(display_link("http://example.com"), "example.com");
        assert_eq!(display_link("mailto:a@example.com"), "mailto:a@example.com");
    }

    #[test]
    fn theme_names_round_trip_through_nicks() {
        assert_eq!(theme_title("auto", false), "Automatic");
        assert_eq!(theme_title("auto", true), "Default");
        for theme in crate::ui::article_renderer::THEMES {
            let nick = theme_nick(theme.id);
            assert_eq!(theme_title(&nick, true), theme.display_name);
            if theme.id != DEFAULT_THEME {
                assert_eq!(stored(picked(&nick, true)), nick);
            }
        }
    }

    /// In this appearance "auto" is Default, and picking Default goes
    /// back to "auto".
    #[test]
    fn default_stands_for_auto() {
        assert_eq!(picked("auto", true), "default");
        assert_eq!(picked("", true), "default");
        assert_eq!(picked("auto", false), "auto");
        assert_eq!(picked("sepia", true), "sepia");
        assert_eq!(stored("default"), "auto");
        assert_eq!(stored("tiqoe-dark"), "tiqoe-dark");
    }
}
