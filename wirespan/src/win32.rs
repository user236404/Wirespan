// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! What several of the Windows parts need.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;
use gtk::{gdk, glib};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    SetStdHandle,
};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{SetCurrentProcessExplicitAppUserModelID, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, IDYES, MB_ICONINFORMATION, MB_YESNO, MessageBoxW, SW_SHOWNORMAL, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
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
    let exe = std::env::current_exe().unwrap_or_default();
    if let Some(folders) = portable_folders(&exe) {
        keep_everything_in(&folders);
    } else {
        // The installer looks for this name to see whether Wirespan runs. It
        // goes when the program ends.
        // SAFETY: a plain call.
        let _ = unsafe { CreateMutexW(None, false, &HSTRING::from(crate::preferences::APP_ID)) };
    }
    if let Ok(cache) = crate::paths::cache_dir() {
        webkit6::set_data_folder(cache.join("webview2"));
    }
    webkit6::is_available() || offer_webview2()
}

/// A portable Wirespan (`packaging/windows/portable.nsi`) has a file called
/// `portable` beside it. What it saves is then in folders beside its own.
fn portable_folders(exe: &Path) -> Option<[(&'static str, PathBuf); 3]> {
    let program = exe.parent()?;
    let home = program.parent()?;
    program.join("portable").is_file().then(|| {
        [
            ("XDG_DATA_HOME", home.join("data")),
            ("XDG_CACHE_HOME", home.join("cache")),
            ("XDG_CONFIG_HOME", home.join("config")),
        ]
    })
}

/// The preferences too, which are in the registry otherwise.
fn keep_everything_in(folders: &[(&str, PathBuf)]) {
    // SAFETY: nothing else runs yet.
    unsafe {
        for (name, folder) in folders {
            std::env::set_var(name, folder);
        }
        std::env::set_var("GSETTINGS_BACKEND", "keyfile");
    }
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

/// Open a window that isn't kept over another in the middle of `home` all
/// the same. Windows puts such windows down from the screen's corner, one
/// after the other.
pub fn open_over(window: &impl IsA<gtk::Window>, home: &impl IsA<gtk::Window>) {
    let home = home.as_ref().downgrade();
    window.as_ref().connect_map(move |window| {
        if let Some(home) = home.upgrade().filter(|home| !home.is_suspended())
            && let (Some(window), Some(home)) = (handle(window), handle(&home))
        {
            let _ = center(window, home);
        }
    });
}

fn center(window: HWND, home: HWND) -> Result<()> {
    let (mut own, mut over) = (RECT::default(), RECT::default());
    let mut screen = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain calls for windows that are there.
    unsafe {
        GetWindowRect(window, &mut own)?;
        GetWindowRect(home, &mut over)?;
        GetMonitorInfoW(
            MonitorFromWindow(home, MONITOR_DEFAULTTONEAREST),
            &mut screen,
        )
        .ok()?;
        let free = screen.rcWork;
        let place = |own: i32, from: i32, to: i32, least: i32, most: i32| {
            ((from + to - own) / 2).min(most - own).max(least)
        };
        SetWindowPos(
            window,
            None,
            place(
                own.right - own.left,
                over.left,
                over.right,
                free.left,
                free.right,
            ),
            place(
                own.bottom - own.top,
                over.top,
                over.bottom,
                free.top,
                free.bottom,
            ),
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    }
}

/// Let GTK choose how it draws text, as it does everywhere but on Windows.
/// There it starts with every letter and line rounded up to whole pixels,
/// which spaces the letters unevenly and makes the lists taller.
pub fn draw_text_smoothly() {
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_font_rendering(gtk::FontRendering::Automatic);
    }
}

/// A menu opens with the keyboard at its first entry, which then looks
/// chosen. Everywhere else the pointer takes that away again at once; on
/// Windows it often doesn't. In a menu opened by a key the entry stays
/// chosen.
pub fn open_menus_unmarked(window: &impl IsA<gtk::Window>) {
    let by_pointer = Rc::new(Cell::new(false));
    let input = gtk::EventControllerLegacy::new();
    input.set_propagation_phase(gtk::PropagationPhase::Capture);
    input.connect_event({
        let by_pointer = by_pointer.clone();
        move |_, event| {
            match event.event_type() {
                gdk::EventType::ButtonPress | gdk::EventType::TouchBegin => by_pointer.set(true),
                gdk::EventType::KeyPress => by_pointer.set(false),
                _ => {}
            }
            glib::Propagation::Proceed
        }
    });
    window.as_ref().add_controller(input);
    unmark_menus(window.as_ref(), by_pointer);
}

fn unmark_menus(window: &gtk::Window, by_pointer: Rc<Cell<bool>>) {
    let last = glib::WeakRef::<gtk::Widget>::new();
    window.connect_focus_widget_notify(move |window| {
        let entry = GtkWindowExt::focus(window);
        let menu = entry
            .as_ref()
            .and_then(|entry| entry.ancestor(gtk::PopoverMenu::static_type()));
        let opened = menu.is_some() && menu != last.upgrade();
        last.set(menu.as_ref());
        if let Some(entry) = entry.filter(|_| opened) {
            if by_pointer.get() {
                entry.unset_state_flags(gtk::StateFlags::SELECTED);
            } else {
                // GTK doesn't mark it again where it was unmarked before.
                entry.set_state_flags(gtk::StateFlags::SELECTED, false);
            }
        }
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
fn icon_file() -> Option<PathBuf> {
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
    use std::time::{Duration, Instant};

    #[test]
    fn a_portable_wirespan_keeps_its_files_beside_it() {
        let home = std::env::temp_dir().join(format!("wirespan-portable-{}", std::process::id()));
        let exe = home.join("program").join("wirespan.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        assert!(portable_folders(&exe).is_none());

        std::fs::write(exe.with_file_name("portable"), "1.0.2").unwrap();
        let folders = portable_folders(&exe).unwrap();
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(folders[0], ("XDG_DATA_HOME", home.join("data")));
        assert!(folders.iter().all(|(_, to)| to.starts_with(&home)));
        assert!(portable_folders(Path::new("wirespan.exe")).is_none());
    }

    #[gtk::test]
    fn letters_are_not_moved_to_whole_pixels() {
        draw_text_smoothly();
        let label = gtk::Label::new(Some("All Unread"));
        assert!(!label.pango_context().is_round_glyph_positions());
    }

    #[gtk::test]
    fn a_window_of_its_own_opens_in_the_middle_of_the_other() {
        let open = |width, height| {
            let window = gtk::Window::builder()
                .default_width(width)
                .default_height(height);
            window.build()
        };
        let middle = |window: &gtk::Window| {
            let mut area = RECT::default();
            // SAFETY: the window is there.
            unsafe { GetWindowRect(handle(window).expect("a window"), &mut area) }
                .expect("a place");
            (area.left + area.right, area.top + area.bottom)
        };
        let (home, window) = (open(700, 500), open(300, 200));
        home.present();
        open_over(&window, &home);
        window.present();
        let (home_at, window_at) = (middle(&home), middle(&window));
        assert!(
            (home_at.0 - window_at.0).abs() <= 2,
            "{home_at:?} {window_at:?}"
        );
        assert!(
            (home_at.1 - window_at.1).abs() <= 2,
            "{home_at:?} {window_at:?}"
        );
        window.destroy();
        home.destroy();
    }

    #[gtk::test]
    fn only_a_menu_opened_by_a_key_has_an_entry_chosen() {
        let menu = gtk::gio::Menu::new();
        menu.append(Some("Item"), None);
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        let button = gtk::MenuButton::builder().popover(&popover).build();
        let window = gtk::Window::builder().child(&button).build();
        let by_pointer = Rc::new(Cell::new(false));
        unmark_menus(&window, by_pointer.clone());
        window.present();
        for pointer in [false, true, false] {
            by_pointer.set(pointer);
            popover.popup();
            let entry = GtkWindowExt::focus(&window).expect("the menu has the keyboard");
            assert!(entry.is_ancestor(&popover));
            let chosen = entry.state_flags().contains(gtk::StateFlags::SELECTED);
            assert_eq!(chosen, !pointer);
            popover.popdown();
            button.grab_focus();
        }
        window.destroy();
    }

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
