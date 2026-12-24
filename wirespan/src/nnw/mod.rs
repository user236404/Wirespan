// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Wirespan's look: NetNewsWire 7 on macOS 26 (Tahoe).
//!
//! Measurements come from NetNewsWire's source in `.netnewswire/Mac/`
//! (cell layouts, the status bar, the colorsets); the overall Tahoe look
//! comes from reference screenshots. No Apple asset is used: Inter stands
//! in for SF Pro and an openly licensed icon set for SF Symbols.
//!
//! Everything lives in this module. Shared code calls in through a few
//! hooks, each a single line:
//!
//! * `main.rs::build_ui` → [`style::install`] (colors and controls; live).
//! * `preferences.rs::update_fonts` → [`ui_font_fallback`] (Inter; live).
//! * `ui/window.rs::WirespanWindow::new` → [`install`] (layout; at startup).
//! * `ui/preferences_dialog.rs::present` → [`settings::present`].
//! * `ui/timeline.rs::setup_timeline_list_view` → [`timeline::factory`]
//!   (the row layout; at startup).
//! * `ui/sidebar.rs::setup_sidebar_list_view` → [`sidebar::model`] and
//!   [`sidebar::extend`] (account header, row layout; at startup).
//! * `ui/refresh.rs::format_last_refresh` and the refresh progress poll →
//!   [`statusbar::last_refresh_text`] and [`statusbar::progress_text`]
//!   (the status bar's wording).
//! * `preferences.rs::resolve_article_theme`: "auto" picks
//!   NetNewsWire's Default theme (`data/themes/default/`, registered in
//!   `ui/article_renderer.rs::THEMES` with a `default` schema nick, which
//!   `ui/preferences_dialog.rs` maps like the others).
//!
//! * `ui/article_video.rs::VideoWindow::open` → [`glass::frame_video`]
//!   (the glass frame of a video popped out of its article).
//!
//! * `ui/article_renderer.rs::render_themed` → [`article::theme_css`]
//!   and `lookup_bundled_font` → [`article::font`]: each article theme in
//!   its own fonts, text size and line spacing, as on a Mac.
//! * `ui/article_renderer_widget.rs::bootstrap` →
//!   [`article::guard_generic_fonts`] (a safe generic serif).
//!
//! * `wirespan-core/src/network/cache.rs::cache_filename`, made `pub` so
//!   [`thumbnails`] can read Wirespan's image disk cache directly.
//!
//! * `main.rs::build_ui` → [`launch`]: the window opens once its first
//!   lists, icons and article are in.
//!
//! [`toolbar`] and [`statusbar`] also rearrange Wirespan's own widgets
//! (found by their template ids) rather than replace them.

pub mod accounts;
pub mod alert;
pub mod arrows;
pub mod article;
pub mod context_menu;
pub mod dialogs;
pub mod favicons;
pub mod glass;
pub mod glow;
pub mod gpu;
pub mod icon_view;
pub mod icons;
pub mod image_finder;
pub mod launch;
pub mod motion;
pub mod palette;
pub mod prefs;
pub mod restore;
pub mod row_text;
pub mod scroll_edge;
pub mod settings;
pub mod sheet;
pub mod sidebar;
pub mod statusbar;
pub mod style;
pub mod thumbnails;
pub mod timeline;
pub mod toolbar;
pub mod warmup;

use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;

/// GSettings keys the NetNewsWire look adds (schema:
/// `data/io.github.user236404.Wirespan.gschema.xml`).
pub mod keys {
    pub const WINDOW_BUTTONS: &str = "window-buttons";
    pub const ROUNDED_CORNERS: &str = "rounded-corners";
    pub const SIDEBAR_GLOW: &str = "sidebar-glow";
    pub const TIMELINE_THUMBNAILS: &str = "timeline-thumbnails";
    pub const GLASS: &str = "glass";
    pub const GLASS_WALLPAPER: &str = "glass-wallpaper";
    pub const SEE_THROUGH_TOOLBARS: &str = "see-through-toolbars";
    pub const GRAPHICS_CHECK: &str = "graphics-check";
}

/// The family that stands in for SF Pro. Bundled (`fonts.rs`).
pub const UI_FONT: &str = "Inter";

/// The UI font family: the user's own choice when they made one, Inter
/// when they didn't.
pub fn ui_font_fallback(configured: String) -> String {
    if configured.is_empty() {
        UI_FONT.to_owned()
    } else {
        configured
    }
}

/// A context menu opens as AppKit opens one: its top left corner at the
/// pointer, rather than centered under it.
pub fn menu_at_pointer(popover: &impl IsA<gtk::Popover>) {
    popover.as_ref().set_halign(gtk::Align::Start);
    popover.as_ref().set_position(gtk::PositionType::Bottom);
}

/// Attach a menu to `widget` for as long as the widget lives. GTK leaves
/// letting go of it to the app, and warns about a menu left on a widget
/// that is gone.
pub fn attach_menu(popover: &impl IsA<gtk::Popover>, widget: &impl IsA<gtk::Widget>) {
    let popover = popover.as_ref();
    popover.set_parent(widget);
    let popover = popover.downgrade();
    widget.connect_destroy(move |_| {
        if let Some(popover) = popover.upgrade() {
            popover.unparent();
        }
    });
}

/// Apply this look's layout to the main window. Called once, from
/// `WirespanWindow::new`.
pub fn install(window: &crate::ui::window::WirespanWindow) {
    let imp = window.imp();
    window.add_css_class("nnw");
    #[cfg(windows)]
    crate::win32::open_menus_unmarked(window);
    imp.sidebar_view.get().add_css_class("nnw-sidebar");
    imp.timeline_view.get().add_css_class("nnw-timeline");
    imp.article_pane.get().add_css_class("nnw-article");

    // The status bar's spacing moves from widget margins to CSS padding,
    // so its background reaches the window edges.
    if let Some(status_bar) = imp.refresh_progress_label.get().parent() {
        status_bar.add_css_class("nnw-statusbar");
        status_bar.set_margin_start(0);
        status_bar.set_margin_end(0);
        status_bar.set_margin_top(0);
        status_bar.set_margin_bottom(0);
    }

    toolbar::install(window);
    statusbar::install(window);
    glow::install(
        &imp.sidebar_view.get(),
        &imp.timeline_view.get().list_view(),
    );
    // After the glow, so the glass goes under it.
    glass::install(window);
    timeline::follow_reading_focus(
        window,
        &imp.timeline_view.get().list_view(),
        imp.article_pane.get().upcast_ref(),
    );
    empty_states(window);
    clear_article_with_sidebar(window);
    dialogs::install();
    arrows::install(window);
    for list in [
        imp.timeline_view.get().list_view(),
        imp.sidebar_view.get().list_view(),
    ] {
        if let Some(scroller) = list.parent().and_downcast::<gtk::ScrolledWindow>() {
            motion::smooth_keyboard_scrolling(window, &scroller);
        }
    }
}

/// Choosing another feed, folder or smart feed empties the article pane
/// until an article is chosen, as NetNewsWire's detail view follows the
/// timeline's (now empty) selection. Wirespan kept showing the previous
/// article, with its toolbar buttons dimmed. The toolbar's own re-sends
/// of the selection (which report no changed rows) don't count.
fn clear_article_with_sidebar(window: &crate::ui::window::WirespanWindow) {
    let article = window.imp().article_pane.get().downgrade();
    let sidebar = window.imp().sidebar_view.get().downgrade();
    window
        .imp()
        .sidebar_view
        .get()
        .selection()
        .connect_selection_changed(move |_, _, n_items| {
            // A tree rebuild (rename, move, a new Smart Feed) puts the
            // selection back on the same row; the reader is still there.
            let restoring = sidebar
                .upgrade()
                .is_some_and(|s| s.is_restoring_selection());
            if n_items > 0
                && !restoring
                && let Some(article) = article.upgrade()
            {
                article.clear();
            }
        });
}

/// NetNewsWire's empty timeline: it shows nothing (no feed selected, or
/// a search with no results), where Wirespan shows an icon, a title and
/// advice. The empty article pane keeps Wirespan's "No article selected"
/// prompt, which the user prefers to NetNewsWire's bare "No selection".
fn empty_states(window: &crate::ui::window::WirespanWindow) {
    let timeline = window
        .imp()
        .timeline_view
        .get()
        .imp()
        .timeline_empty_status
        .get();
    timeline.set_opacity(0.0);
    timeline.set_can_target(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    fn a_menu_goes_with_its_widget() {
        let label = gtk::Label::new(None);
        let popover = gtk::PopoverMenu::from_model(gtk::gio::MenuModel::NONE);
        attach_menu(&popover, &label);
        assert!(popover.parent().is_some());
        drop(label);
        assert!(popover.parent().is_none(), "the menu was left behind");
    }
}
