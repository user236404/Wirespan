// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The tray icon of run-in-background mode, so that closing the window
//! doesn't make the app vanish invisibly.
//!
//! A click on it brings the window back, over the same path as a second
//! launch (`main.rs build_ui`). Its menu has "Show Wirespan" and "Quit
//! Wirespan". Quit goes through `gio::Application::quit()`, which
//! bypasses the window's hide-instead-of-close: that's the point of it.
//!
//! The icon is there whenever `run-in-background` is on, whether the
//! window is or not, and comes and goes with the setting. What shows it is
//! the desktop's: a StatusNotifierItem on Linux (`status_notifier.rs`),
//! the notification area on Windows (`notification_area.rs`). Both work
//! on a thread of their own and send [`TrayAction`]s to the GTK thread.

use gtk::glib;
use gtk::prelude::*;

#[cfg(windows)]
#[path = "notification_area.rs"]
mod desktop;
#[cfg(not(windows))]
#[path = "status_notifier.rs"]
mod desktop;

type Actions = tokio::sync::mpsc::UnboundedSender<TrayAction>;

#[derive(Debug, Clone, Copy)]
enum TrayAction {
    Show,
    Quit,
}

/// The tooltip's line: the unread total, as the status bar words it.
fn unread_tooltip(unread: u32) -> String {
    if unread == 0 {
        "No unread articles".to_string()
    } else {
        format!("{unread} unread")
    }
}

thread_local! {
    /// The unread total, for a tray that starts later.
    static UNREAD_TOTAL: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The unread total changed: put it in the tooltip.
pub fn set_unread_total(total: u32) {
    if UNREAD_TOTAL.with(|cell| cell.replace(total)) != total {
        desktop::set_unread(total);
    }
}

/// Wire the tray: install the GSetting change listener, start the
/// service if run-in-background is currently on, and attach the
/// receiver loop that dispatches `TrayAction`s to the GTK main thread.
/// Call once from `main.rs build_ui` after the application is built.
pub fn wire(app: &gtk::Application) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<TrayAction>();

    // Receiver loop on the GTK main thread.
    let app_for_loop = app.clone();
    glib::spawn_future_local(receive_loop(rx, app_for_loop));

    let Some(settings) = crate::preferences::settings() else {
        // Schema not installed (dev env without `glib-compile-schemas`).
        // Tray simply won't fire — the app still works.
        return;
    };

    if crate::preferences::run_in_background(&settings) {
        desktop::start_service(tx.clone());
    }

    let tx_for_changes = tx.clone();
    settings.connect_changed(
        Some(crate::preferences::keys::RUN_IN_BACKGROUND),
        move |s, _| {
            if crate::preferences::run_in_background(s) {
                desktop::start_service(tx_for_changes.clone());
            } else {
                desktop::stop_service();
            }
        },
    );
}

/// Take the icon down.
pub(crate) fn stop_service() {
    desktop::stop_service();
}

async fn receive_loop(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<TrayAction>,
    app: gtk::Application,
) {
    while let Some(action) = rx.recv().await {
        match action {
            TrayAction::Show => {
                // v2.6.3: log RSS at the tray re-summon path so the
                // overnight diagnostic timeline shows tray activations.
                let (rss_mb, peak_mb) = crate::read_memory_mb();
                tracing::info!(rss_mb, peak_mb, "diag: tray Show");
                // Same path the dock-icon click takes (Phase 17 D-Bus
                // re-summon). build_ui will find the existing window
                // and `present()` it, or build a new one if the user
                // ran the binary without one.
                app.activate();
            }
            TrayAction::Quit => {
                // v2.6.3: terminal RSS snapshot (the at-exit summary in
                // main.rs reports VmHWM; this captures the live VmRSS
                // at the user-visible click moment).
                let (rss_mb, peak_mb) = crate::read_memory_mb();
                tracing::info!(rss_mb, peak_mb, "diag: tray Quit");
                // gio::Application::quit() ends the main loop without
                // firing connect_close_request, so the run-in-background
                // hide-instead-of-quit branch is bypassed cleanly.
                desktop::stop_service();
                app.quit();
            }
        }
    }
}

/// The app icon at one size, the same file the system-wide install puts
/// into hicolor.
macro_rules! icon_png {
    ($size:literal) => {
        (
            $size,
            include_bytes!(concat!(
                "../../../data/icons/hicolor/",
                $size,
                "x",
                $size,
                "/apps/io.github.user236404.Wirespan.png"
            )) as &[u8],
        )
    };
}

/// Every size there is. 48 pixels and less are simplified drawings, which
/// stay legible in a tray; a bigger one scaled down doesn't.
const ICON_PNGS: [(i32, &[u8]); 7] = [
    icon_png!(16),
    icon_png!(22),
    icon_png!(24),
    icon_png!(32),
    icon_png!(48),
    icon_png!(256),
    icon_png!(512),
];

/// The smallest file that covers `size` pixels.
pub(crate) fn png_for(size: i32) -> &'static [u8] {
    let covers = ICON_PNGS.iter().find(|(px, _)| *px >= size);
    covers.unwrap_or(&ICON_PNGS[ICON_PNGS.len() - 1]).1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tooltip_carries_the_unread_count() {
        assert_eq!(unread_tooltip(0), "No unread articles");
        assert_eq!(unread_tooltip(42), "42 unread");
    }

    /// Every file has the size its folder says, and a small tray gets a
    /// small drawing rather than a big one scaled down.
    #[test]
    fn each_size_has_its_own_file() {
        for (size, png) in ICON_PNGS {
            let side = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
            assert_eq!((side(16), side(20)), (size as u32, size as u32));
        }
        assert_eq!(png_for(24), ICON_PNGS[2].1);
        assert_eq!(png_for(64), ICON_PNGS[5].1);
        assert_eq!(png_for(4096), ICON_PNGS[6].1);
    }
}
