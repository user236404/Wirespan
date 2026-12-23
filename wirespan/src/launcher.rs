// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 user236404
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
//! Off by default (the `icon-unread-badge` setting): a dock draws the
//! number so small that a count of more than two digits can't be read.
//! The sidebar's Unread Counts setting doesn't affect it. The tray icon's
//! tooltip carries the count either way (`tray.rs`).

use std::cell::Cell;

use gtk::glib;
use gtk::prelude::*;

use crate::preferences::keys::ICON_UNREAD_BADGE;

/// The Unity LauncherEntry interface and the object path the signal is
/// sent from (any path will do; docks match on the app URI).
const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";
const OBJECT_PATH: &str = "/io/github/user236404/Wirespan/LauncherEntry";

thread_local! {
    /// The last unread total, so turning the badge on can send it at once.
    static UNREAD_TOTAL: Cell<u32> = const { Cell::new(0) };
    /// The last badge sent, so an unchanged count sends nothing.
    static LAST_SENT: Cell<Option<(i64, bool)>> = const { Cell::new(None) };
}

/// The launcher entry's `application://` URI: the desktop file's name.
pub fn app_uri() -> String {
    format!("application://{}.desktop", crate::preferences::APP_ID)
}

/// The badge for `count` unread articles: its number and whether it
/// shows. Always the same while it is off, so a dock hears of it once (to
/// take down a badge from before) and not on every change of the count.
pub fn badge(on: bool, count: u32) -> (i64, bool) {
    if on && count > 0 {
        (i64::from(count), true)
    } else {
        (0, false)
    }
}

/// Resend the badge when its setting changes. Call once, from `main`.
pub fn wire(app: &gtk::Application) {
    let Some(settings) = crate::preferences::settings() else {
        return;
    };
    let app_weak = app.downgrade();
    settings.connect_changed(Some(ICON_UNREAD_BADGE), move |_, _| {
        if let Some(app) = app_weak.upgrade() {
            send(&app);
        }
    });
}

/// The unread total changed (the sidebar's count round): update the
/// launcher badge and the tray tooltip.
pub fn set_unread_total(app: &gtk::Application, total: u32) {
    UNREAD_TOTAL.with(|cell| cell.set(total));
    crate::tray::set_unread_total(total);
    send(app);
}

fn send(app: &gtk::Application) {
    let on = crate::preferences::settings().is_some_and(|s| s.boolean(ICON_UNREAD_BADGE));
    let (count, visible) = badge(on, UNREAD_TOTAL.with(Cell::get));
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
            "application://io.github.user236404.Wirespan.desktop"
        );
    }

    #[test]
    fn the_badge_shows_only_when_it_is_on() {
        assert_eq!(badge(true, 12), (12, true));
        assert_eq!(badge(true, 0), (0, false));
        assert_eq!(badge(false, 12), (0, false));
        assert_eq!(badge(false, 13), badge(false, 12), "nothing new to send");
    }
}
