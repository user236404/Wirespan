// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! The unread count on the launcher icon: NetNewsWire's dock badge
//! (`AppDelegate.updateDockBadge()`, which sets `dockTile.badgeLabel`
//! from `AppDefaults.unreadCountDisplay.text(for: unreadCount)`).
//!
//! Linux docks and task bars (Plank, Dash to Dock, KDE's task manager,
//! elementary's dock, Ubuntu Dock) take a count from the
//! `com.canonical.Unity.LauncherEntry` `Update` signal on the session
//! bus, keyed by the app's desktop file. The signal is broadcast and
//! needs no reply, so sending it never waits on anything. A desktop
//! without such a dock ignores it.
//!
//! The Unread Count setting applies as in the sidebar: `hidden` shows no
//! badge. A dock can draw only a number, so `dot` shows the count too.
//! The tray icon's tooltip carries the count as well (`tray.rs`).

use std::cell::Cell;

use gtk::glib;
use gtk::prelude::*;

use crate::preferences::UnreadCountDisplay;

/// The Unity LauncherEntry interface and the object path the signal is
/// sent from (any path will do; docks match on the app URI).
const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";
const OBJECT_PATH: &str = "/io/github/virinvictus/Viaduct/LauncherEntry";

thread_local! {
    /// The last unread total, so a change of the Unread Count setting
    /// can send the badge again.
    static UNREAD_TOTAL: Cell<u32> = const { Cell::new(0) };
    /// The last badge sent, so an unchanged count sends nothing.
    static LAST_SENT: Cell<Option<(i64, bool)>> = const { Cell::new(None) };
}

/// The launcher entry's `application://` URI: the desktop file's name.
pub fn app_uri() -> String {
    format!("application://{}.desktop", crate::preferences::APP_ID)
}

/// The badge for `count` unread articles: its number and whether it
/// shows.
pub fn badge(mode: UnreadCountDisplay, count: u32) -> (i64, bool) {
    let visible = count > 0 && mode != UnreadCountDisplay::Hidden;
    (i64::from(count), visible)
}

/// Resend the badge when the Unread Count setting changes. Call once,
/// from `main`.
pub fn wire(app: &gtk::Application) {
    let Some(settings) = crate::preferences::settings() else {
        return;
    };
    let app_weak = app.downgrade();
    settings.connect_changed(
        Some(crate::preferences::keys::UNREAD_COUNT_DISPLAY),
        move |_, _| {
            if let Some(app) = app_weak.upgrade() {
                send(&app);
            }
        },
    );
}

/// The unread total changed (the sidebar's count round): update the
/// launcher badge and the tray tooltip.
pub fn set_unread_total(app: &gtk::Application, total: u32) {
    UNREAD_TOTAL.with(|cell| cell.set(total));
    crate::tray::set_unread_total(total);
    send(app);
}

fn send(app: &gtk::Application) {
    let mode = crate::preferences::settings()
        .map(|s| crate::preferences::unread_count_display(&s))
        .unwrap_or(UnreadCountDisplay::Count);
    let (count, visible) = badge(mode, UNREAD_TOTAL.with(Cell::get));
    if LAST_SENT.with(|cell| cell.get()) == Some((count, visible)) {
        return;
    }
    // Registered on the session bus only once the application runs; with
    // no bus there is no dock to tell.
    let Some(connection) = app.dbus_connection() else {
        return;
    };
    let properties = glib::VariantDict::new(None);
    properties.insert_value("count", &count.to_variant());
    properties.insert_value("count-visible", &visible.to_variant());
    let parameters = glib::Variant::tuple_from_iter([app_uri().to_variant(), properties.end()]);
    match connection.emit_signal(None, OBJECT_PATH, INTERFACE, "Update", Some(&parameters)) {
        Ok(()) => LAST_SENT.with(|cell| cell.set(Some((count, visible)))),
        Err(e) => tracing::debug!(?e, "launcher badge: Update signal not sent"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_uri_names_the_desktop_file() {
        assert_eq!(
            app_uri(),
            "application://io.github.virinvictus.Viaduct.desktop"
        );
    }

    #[test]
    fn the_badge_follows_the_unread_count_setting() {
        assert_eq!(badge(UnreadCountDisplay::Count, 12), (12, true));
        assert_eq!(badge(UnreadCountDisplay::Dot, 12), (12, true));
        assert_eq!(badge(UnreadCountDisplay::Hidden, 12), (12, false));
        assert_eq!(badge(UnreadCountDisplay::Count, 0), (0, false));
    }
}
