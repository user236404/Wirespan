// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! What several of the Windows parts need.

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
    IDYES, MB_ICONINFORMATION, MB_YESNO, MessageBoxW, SW_SHOWNORMAL,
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
