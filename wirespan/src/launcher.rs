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
//! without such a dock ignores it. On Windows the count is drawn over the
//! window's icon in the taskbar.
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
#[cfg(not(windows))]
const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";
#[cfg(not(windows))]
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

/// Resend the badge when its setting changes. Call once, from `main`, when
/// GTK is up.
pub fn wire(app: &gtk::Application) {
    let Some(settings) = crate::preferences::settings() else {
        return;
    };
    #[cfg(windows)]
    {
        let app = app.downgrade();
        // Each button in the taskbar is a new one, without a badge.
        crate::win32::on_taskbar_button(move || {
            LAST_SENT.with(|cell| cell.set(None));
            // Not now: Windows is waiting for an answer to its message, and
            // refuses calls to the taskbar meanwhile.
            let app = app.clone();
            glib::idle_add_local_once(move || {
                if let Some(app) = app.upgrade() {
                    send(&app);
                }
            });
        });
    }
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
    if show(app, count, visible) {
        LAST_SENT.with(|cell| cell.set(Some((count, visible))));
    }
}

/// Put the badge up or take it down. False when there is nothing to put it
/// on yet.
#[cfg(not(windows))]
fn show(app: &gtk::Application, count: i64, visible: bool) -> bool {
    // Registered on the session bus only once the application runs; with
    // no bus there is no dock to tell.
    let Some(connection) = app.dbus_connection() else {
        return false;
    };
    let properties = glib::VariantDict::new(None);
    properties.insert_value("count", &count.to_variant());
    properties.insert_value("count-visible", &visible.to_variant());
    let parameters = glib::Variant::tuple_from_iter([app_uri().to_variant(), properties.end()]);
    connection
        .emit_signal(None, OBJECT_PATH, INTERFACE, "Update", Some(&parameters))
        .inspect_err(|e| tracing::debug!(?e, "launcher badge: Update signal not sent"))
        .is_ok()
}

#[cfg(windows)]
fn show(app: &gtk::Application, count: i64, visible: bool) -> bool {
    let window = app
        .windows()
        .into_iter()
        .find(|window| window.is::<crate::ui::window::WirespanWindow>());
    let Some(window) = window.and_then(|window| crate::win32::handle(&window)) else {
        return false;
    };
    taskbar::show(window, visible.then_some(count))
        .inspect_err(|error| tracing::debug!(%error, "no unread count in the taskbar"))
        .is_ok()
}

#[cfg(windows)]
mod taskbar {
    use gtk::cairo;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconFromResourceEx, DestroyIcon, LR_DEFAULTCOLOR,
    };
    use windows::core::{HSTRING, PCWSTR, Result};

    /// Twice what the taskbar shows at 100 %.
    const SIZE: i32 = 32;

    /// Draw `count` over the window's icon, or take it away.
    pub fn show(window: HWND, count: Option<i64>) -> Result<()> {
        // SAFETY: plain calls; the taskbar copies the icon.
        unsafe {
            let taskbar: ITaskbarList3 =
                CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)?;
            taskbar.HrInit()?;
            let Some(count) = count else {
                return taskbar.SetOverlayIcon(window, Default::default(), PCWSTR::null());
            };
            let png = picture(count).ok_or(windows::Win32::Foundation::E_FAIL)?;
            let icon =
                CreateIconFromResourceEx(&png, true, 0x0003_0000, SIZE, SIZE, LR_DEFAULTCOLOR)?;
            let shown =
                taskbar.SetOverlayIcon(window, icon, &HSTRING::from(format!("{count} unread")));
            let _ = DestroyIcon(icon);
            shown
        }
    }

    /// The count in white on a red pill, as a PNG.
    fn picture(count: i64) -> Option<Vec<u8>> {
        let text = if count > 99 {
            "99+".to_owned()
        } else {
            count.to_string()
        };
        let side = f64::from(SIZE);
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, SIZE, SIZE).ok()?;
        let draw = cairo::Context::new(&surface).ok()?;
        draw.arc(
            side / 2.0,
            side / 2.0,
            side / 2.0,
            0.0,
            std::f64::consts::TAU,
        );
        draw.set_source_rgb(0.92, 0.23, 0.19);
        draw.fill().ok()?;
        draw.select_font_face(
            "Segoe UI",
            cairo::FontSlant::Normal,
            cairo::FontWeight::Bold,
        );
        draw.set_font_size(match text.len() {
            1 => 24.0,
            2 => 20.0,
            _ => 14.0,
        });
        let size = draw.text_extents(&text).ok()?;
        draw.move_to(
            (side - size.width()) / 2.0 - size.x_bearing(),
            (side - size.height()) / 2.0 - size.y_bearing(),
        );
        draw.set_source_rgb(1.0, 1.0, 1.0);
        draw.show_text(&text).ok()?;
        drop(draw);
        let mut surface = surface;
        let stride = surface.stride() as usize;
        let pixels = gtk::glib::Bytes::from(&surface.data().ok()?[..]);
        let texture = gtk::gdk::MemoryTexture::new(
            SIZE,
            SIZE,
            gtk::gdk::MemoryFormat::B8g8r8a8Premultiplied,
            &pixels,
            stride,
        );
        Some(gtk::prelude::TextureExt::save_to_png_bytes(&texture).to_vec())
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn windows_takes_the_picture_as_an_icon() {
            let png = super::picture(120).expect("a picture");
            assert!(png.starts_with(b"\x89PNG"));
        }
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
