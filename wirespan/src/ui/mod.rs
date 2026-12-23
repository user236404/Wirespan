// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

// UI layer for plain GTK4 (libadwaita removed in v3.0.0)

use gtk::glib;
use gtk::prelude::*;

pub mod actions;
pub mod activity_dialog;
pub mod add_feed_dialog;
pub mod article_pane_view;
pub mod article_renderer;
pub mod article_renderer_widget;
pub mod article_video;
pub mod avatar;
pub mod dinosaurs_dialog;
pub mod error_log_dialog;
pub mod image_shrink;
pub mod miniflux_account_dialog;
pub mod nnw_actions;
pub mod open_uri;
pub mod preferences_dialog;
pub mod reader_api_account_dialog;
pub mod reader_view;
pub mod refresh;
pub mod refresh_gate;
pub mod rows;
pub mod shortcuts_window;
pub mod sidebar;
pub mod sidebar_view;
pub mod smart_feed_dialog;
pub mod status_page;
pub mod timeline;
pub mod timeline_view;
pub mod tree;
pub mod update_credentials_dialog;
pub mod welcome_dialog;
pub mod window;
pub mod window_title;

/// Close `window` when Escape is pressed. The key is caught on its way
/// down to the focused widget: a text field would keep it for itself.
pub fn close_on_escape(window: &impl IsA<gtk::Window>) {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = window.as_ref().downgrade();
    keys.connect_key_pressed(move |_, key, _, _| match weak.upgrade() {
        Some(window) if key == gtk::gdk::Key::Escape => {
            window.close();
            glib::Propagation::Stop
        }
        _ => glib::Propagation::Proceed,
    });
    window.as_ref().add_controller(keys);
}
