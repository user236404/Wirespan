// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The "NetNewsWire (macOS)" appearance: a second, selectable look that
//! follows NetNewsWire 7 on macOS 26 (Tahoe), next to Viaduct's own
//! Kanagawa design, which it leaves untouched.
//!
//! Measurements come from NetNewsWire's source in `.netnewswire/Mac/`
//! (cell layouts, the status bar, the colorsets); the overall Tahoe look
//! comes from reference screenshots. No Apple asset is used: Inter stands
//! in for SF Pro and an openly licensed icon set for SF Symbols.
//!
//! Everything lives in this module. Shared code calls in through a few
//! hooks, each a single line:
//!
//! * `theme.rs::apply` → [`style::apply`] and [`palette::palette`]
//!   (colors; live).
//! * `theme.rs::install_stylesheet` → [`connect_appearance_changed`].
//! * `preferences.rs::update_fonts` → [`ui_font_fallback`] (Inter; live).
//! * `ui/window.rs::ViaductWindow::new` → [`install`] (layout; at startup).
//! * `ui/preferences_dialog.rs::present` → [`prefs`].
//! * `ui/timeline.rs::setup_timeline_list_view` → [`timeline::factory`]
//!   (the row layout; at startup).
//! * `ui/sidebar.rs::setup_sidebar_list_view` → [`sidebar::model`] and
//!   [`sidebar::extend`] (account header, row layout; at startup).
//! * `ui/refresh.rs::format_last_refresh` and the refresh progress poll →
//!   [`statusbar::last_refresh_text`] and [`statusbar::progress_text`]
//!   (the status bar's wording).
//! * `preferences.rs::resolve_article_theme` → [`enabled`]: "auto" picks
//!   NetNewsWire's Default theme (`data/themes/default/`, registered in
//!   `ui/article_renderer.rs::THEMES` with a `default` schema nick, which
//!   `ui/preferences_dialog.rs` maps like the others).
//!
//! * `ui/article_pane_view.rs::present_video_dialog` →
//!   [`glass::frame_video`] (the video window's glass frame).
//!
//! * `ui/article_renderer.rs::render_themed` → [`article::theme_css`]
//!   and `lookup_bundled_font` → [`article::font`]: each article theme in
//!   its own fonts, text size and line spacing, as on a Mac.
//! * `ui/article_renderer_widget.rs::bootstrap` →
//!   [`article::guard_generic_fonts`] (a safe generic serif).
//!
//! * `viaduct-core/src/network/cache.rs::cache_filename`, made `pub` so
//!   [`thumbnails`] can read Viaduct's image disk cache directly.
//!
//! [`toolbar`] and [`statusbar`] also rearrange Viaduct's own widgets
//! (found by their template ids) rather than replace them, and use
//! `ui/sidebar_view.rs::display_name_for_feed`, made `pub(crate)` for
//! the window title.

pub mod arrows;
pub mod article;
pub mod context_menu;
pub mod dialogs;
pub mod favicons;
pub mod glass;
pub mod glow;
pub mod icon_view;
pub mod icons;
pub mod image_finder;
pub mod motion;
pub mod palette;
pub mod prefs;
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

use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;

/// GSettings keys this appearance adds (schema:
/// `data/io.github.virinvictus.Viaduct.gschema.xml`).
pub mod keys {
    pub const APPEARANCE: &str = "appearance";
    pub const WINDOW_BUTTONS: &str = "window-buttons";
    pub const SIDEBAR_GLOW: &str = "sidebar-glow";
    pub const TIMELINE_THUMBNAILS: &str = "timeline-thumbnails";
    pub const GLASS: &str = "glass";
    pub const GLASS_WALLPAPER: &str = "glass-wallpaper";
}

/// The `appearance` nick that selects this look.
pub const APPEARANCE_NNW: &str = "netnewswire";

/// The family that stands in for SF Pro. Bundled (`fonts.rs`).
pub const UI_FONT: &str = "Inter";

/// Whether the appearance setting selects this look right now. Colors and
/// the stylesheet follow this live.
pub fn enabled() -> bool {
    crate::preferences::settings()
        .map(|s| s.string(keys::APPEARANCE) == APPEARANCE_NNW)
        .unwrap_or(false)
}

/// Whether this look's window layout is in effect: [`enabled`] as it was
/// when the main window was built. The layout changes only on restart, so
/// every layout hook asks this rather than [`enabled`].
pub fn layout_enabled() -> bool {
    use std::cell::OnceCell;
    thread_local! {
        static AT_START: OnceCell<bool> = const { OnceCell::new() };
    }
    AT_START.with(|cell| *cell.get_or_init(enabled))
}

/// The UI font family: the user's own choice when they made one, Inter
/// when this look is on and they didn't, otherwise unchanged (empty means
/// the system font).
pub fn ui_font_fallback(configured: String) -> String {
    if configured.is_empty() && enabled() {
        UI_FONT.to_owned()
    } else {
        configured
    }
}

/// A context menu opens as AppKit opens one: its top left corner at the
/// pointer, rather than centered under it. Does nothing unless this
/// layout is on.
pub fn menu_at_pointer(popover: &impl IsA<gtk::Popover>) {
    if layout_enabled() {
        popover.as_ref().set_halign(gtk::Align::Start);
        popover.as_ref().set_position(gtk::PositionType::Bottom);
    }
}

/// Run `f` whenever the appearance setting changes.
pub fn connect_appearance_changed<F: Fn() + 'static>(f: F) {
    if let Some(settings) = crate::preferences::settings() {
        settings.connect_changed(Some(keys::APPEARANCE), move |_, _| f());
    }
}

/// Apply this look's layout to the main window. Called once, from
/// `ViaductWindow::new`, only when [`layout_enabled`].
pub fn install(window: &crate::ui::window::ViaductWindow) {
    let imp = window.imp();
    window.add_css_class("nnw");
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
/// timeline's (now empty) selection. Viaduct kept showing the previous
/// article, with its toolbar buttons dimmed. The toolbar's own re-sends
/// of the selection (which report no changed rows) don't count.
fn clear_article_with_sidebar(window: &crate::ui::window::ViaductWindow) {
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
/// a search with no results), where Viaduct shows an icon, a title and
/// advice. The empty article pane keeps Viaduct's "No article selected"
/// prompt, which the user prefers to NetNewsWire's bare "No selection".
fn empty_states(window: &crate::ui::window::ViaductWindow) {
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
