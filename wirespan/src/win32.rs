// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! What several of the Windows parts need.

use std::cell::Cell;
use std::sync::OnceLock;

use gtk::gdk;
use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    SetStdHandle,
};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::UI::Shell::{SetCurrentProcessExplicitAppUserModelID, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_ICONINFORMATION, MB_YESNO, MessageBoxW, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOZORDER, SetWindowPos,
};
use windows::core::{HSTRING, Result, w};

/// The first things on Windows, before any window. False when articles
/// can't be shown and the program should end.
pub fn start() -> bool {
    // SAFETY: plain calls.
    unsafe {
        // Started from a terminal, `--debug` and errors show there, or go
        // where the terminal was told to send them, which attaching to it
        // forgets. Without a terminal this fails.
        let sent_to =
            [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|which| (which, GetStdHandle(which)));
        if AttachConsole(ATTACH_PARENT_PROCESS).is_ok() {
            for (which, handle) in sent_to {
                if let Ok(handle) = handle
                    && !handle.is_invalid()
                {
                    let _ = SetStdHandle(which, handle);
                }
            }
        }
        let _ = SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(crate::preferences::APP_ID));
    }
    if let Ok(cache) = crate::paths::cache_dir() {
        webkit6::set_data_folder(cache.join("webview2"));
    }
    webkit6::is_available() || offer_webview2()
}

/// Windows 11 and most of Windows 10 have WebView2. Where it is missing,
/// lead to Microsoft's installer, which is small and takes a moment.
fn offer_webview2() -> bool {
    // SAFETY: plain calls.
    unsafe {
        let answer = MessageBoxW(
            None,
            w!(
                "Wirespan shows articles with Microsoft Edge WebView2, which isn't installed on \
                this computer. Download it from Microsoft?"
            ),
            w!("Wirespan"),
            MB_YESNO | MB_ICONINFORMATION,
        );
        if answer == IDYES {
            ShellExecuteW(
                None,
                w!("open"),
                w!("https://go.microsoft.com/fwlink/p/?LinkId=2124703"),
                None,
                None,
                SW_SHOWNORMAL,
            );
        }
    }
    false
}

/// The window as Windows knows it, once it has been realized.
pub fn handle(window: &impl IsA<gtk::Native>) -> Option<HWND> {
    unsafe extern "C" {
        /// GTK's for exactly this, in `gdk/win32/gdkwin32.h`.
        fn gdk_win32_surface_get_handle(
            surface: *mut gdk::ffi::GdkSurface,
        ) -> *mut std::ffi::c_void;
    }
    let surface = window.surface()?;
    if surface.type_().name() != "GdkWin32Toplevel" {
        return None;
    }
    // SAFETY: it is a surface of the kind the function takes.
    let handle = unsafe { gdk_win32_surface_get_handle(surface.to_glib_none().0) };
    (!handle.is_null()).then_some(HWND(handle))
}

/// Keep a window that isn't resizable as high as its content. GTK does that
/// everywhere but on Windows, where such a window stays as it opened.
pub fn follow_content(window: &impl IsA<gtk::Window>) {
    window.as_ref().connect_realize(|window| {
        let Some(clock) = window.frame_clock() else {
            return;
        };
        let weak = window.downgrade();
        let tries = Cell::new((0, 0));
        let handler = clock.connect_after_paint(move |_| {
            if let Some(window) = weak.upgrade() {
                fit_height(&window, &tries);
            }
        });
        let handler = Cell::new(Some((clock, handler)));
        window.connect_unrealize(move |_| {
            if let Some((clock, handler)) = handler.take() {
                clock.disconnect(handler);
            }
        });
    });
}

/// How many frames to go on asking for a height that doesn't come, because
/// the screen is too small for it.
const TRIES: u32 = 30;

/// After each frame: one more step on the way to the content's height.
/// `tries` holds the height wanted and how often it was asked for.
fn fit_height(window: &gtk::Window, tries: &Cell<(i32, u32)>) {
    let wanted = window.measure(gtk::Orientation::Vertical, window.width()).1;
    let count = match tries.get() {
        (height, count) if height == wanted => count,
        _ => 0,
    };
    let missing = wanted - window.height();
    if missing == 0 || count == TRIES {
        tries.set((wanted, if missing == 0 { 0 } else { TRIES }));
        if window.is_resizable() {
            window.set_resizable(false);
        }
        return;
    }
    tries.set((wanted, count + 1));
    // GTK takes another size only for a resizable window, from the next
    // frame on, which this also asks for.
    window.set_resizable(true);
    window.queue_resize();
    let (Some(handle), Some(surface)) = (handle(window), window.surface()) else {
        return;
    };
    let scale = surface.scale();
    let device = |length: i32| (f64::from(length) * scale).round() as i32;
    // SAFETY: a plain call for a window that is there.
    unsafe {
        let _ = SetWindowPos(
            handle,
            None,
            0,
            0,
            device(surface.width()),
            device(surface.height() + missing),
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Call `heard` whenever the taskbar has made a button for a window: when
/// it opens, and when it returns from the background. GTK has to be up.
pub fn on_taskbar_button(heard: impl Fn() + 'static) {
    use gtk::glib;
    use std::ffi::{c_int, c_void};
    use windows::Win32::UI::WindowsAndMessaging::{
        ChangeWindowMessageFilter, MSG, MSGFLT_ADD, RegisterWindowMessageW,
    };

    type Filter = unsafe extern "C" fn(
        *mut gdk::ffi::GdkDisplay,
        *const MSG,
        *mut c_int,
        glib::ffi::gpointer,
    ) -> c_int;
    unsafe extern "C" {
        /// GTK's way to see a window's messages, in
        /// `gdk/win32/gdkwin32display.h`.
        fn gdk_win32_display_add_filter(
            display: *mut gdk::ffi::GdkDisplay,
            filter: Filter,
            data: glib::ffi::gpointer,
        );
    }

    struct Listener {
        message: u32,
        heard: Box<dyn Fn()>,
    }

    unsafe extern "C" fn filter(
        _display: *mut gdk::ffi::GdkDisplay,
        message: *const MSG,
        _answer: *mut c_int,
        data: *mut c_void,
    ) -> c_int {
        // SAFETY: GTK passes a message and the listener below, which stays.
        let (message, listener) = unsafe { (&*message, &*data.cast::<Listener>()) };
        if message.message == listener.message {
            (listener.heard)();
        }
        // GDK_WIN32_MESSAGE_FILTER_CONTINUE
        0
    }

    let Some(display) = gdk::Display::default() else {
        return;
    };
    if display.type_().name() != "GdkWin32Display" {
        return;
    }
    // SAFETY: plain calls. A program run as administrator gets the taskbar's
    // message only if it says that it wants it.
    let message = unsafe {
        let message = RegisterWindowMessageW(w!("TaskbarButtonCreated"));
        let _ = ChangeWindowMessageFilter(message, MSGFLT_ADD);
        message
    };
    let listener = Box::new(Listener {
        message,
        heard: Box::new(heard),
    });
    // SAFETY: the display is of the kind the function takes, and the
    // listener is never freed.
    unsafe {
        gdk_win32_display_add_filter(
            display.to_glib_none().0,
            filter,
            Box::into_raw(listener).cast(),
        );
    }
}

/// A text from the user's part of the registry.
pub fn registry_text(key: &str, name: &str) -> Option<String> {
    registry_text_in(HKEY_CURRENT_USER, key, name)
}

fn registry_text_in(root: HKEY, key: &str, name: &str) -> Option<String> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let mut text = [0u16; 1024];
    let mut bytes = size_of_val(&text) as u32;
    // SAFETY: Windows writes at most `bytes` into the text.
    unsafe {
        RegGetValueW(
            root,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    }
    .ok()
    .ok()?;
    // With the zero at its end.
    let length = (bytes as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&text[..length]))
}

/// Tell Windows who is speaking: notifications, and the button in the
/// taskbar, belong to this name. It gets the app's name and icon in the
/// registry, where an installer isn't needed for it.
pub fn register_app() -> Result<()> {
    use windows::Win32::System::Registry::{REG_SZ, RegSetKeyValueW};
    static REGISTERED: OnceLock<Result<()>> = OnceLock::new();
    REGISTERED
        .get_or_init(|| {
            let id = crate::preferences::APP_ID;
            let key = HSTRING::from(format!("Software\\Classes\\AppUserModelId\\{id}"));
            let set = |name: &str, value: &str| {
                let value = HSTRING::from(value);
                let bytes = (value.len() + 1) * 2;
                // SAFETY: an `HSTRING` ends with a zero, which is counted.
                unsafe {
                    RegSetKeyValueW(
                        HKEY_CURRENT_USER,
                        &key,
                        &HSTRING::from(name),
                        REG_SZ.0,
                        Some(value.as_ptr().cast()),
                        bytes as u32,
                    )
                }
                .ok()
            };
            set("DisplayName", "Wirespan")?;
            if let Some(icon) = icon_file() {
                set("IconUri", &icon.to_string_lossy())?;
            }
            Ok(())
        })
        .clone()
}

/// The app icon as a file, for Windows to show.
fn icon_file() -> Option<std::path::PathBuf> {
    let path = crate::paths::cache_dir().ok()?.join("app-icon.png");
    let png = crate::tray::png_for(256);
    let same = std::fs::read(&path).is_ok_and(|old| old == png);
    if !same && let Err(error) = std::fs::write(&path, png) {
        tracing::warn!(%error, "no icon for notifications");
        return None;
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::glib;
    use std::time::{Duration, Instant};

    #[gtk::test]
    fn a_fixed_window_follows_its_content() {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.set_size_request(300, 200);
        let window = gtk::Window::builder()
            .resizable(false)
            .child(&content)
            .build();
        follow_content(&window);
        window.present();
        for height in [200, 420, 120, 300] {
            content.set_size_request(300, height);
            let until = Instant::now() + Duration::from_secs(3);
            while (content.height() != height || window.is_resizable()) && Instant::now() < until {
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(content.height(), height);
            assert!(!window.is_resizable());
        }
        window.destroy();
    }
}
