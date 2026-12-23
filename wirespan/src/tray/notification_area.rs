// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The tray icon on Windows, in the notification area.
//!
//! It lives on a thread of its own: Windows sends the clicks to a window,
//! and stops everything else on its thread while the menu is open.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering::SeqCst};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_SELECT, NOTIFY_ICON_MESSAGE, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONDATAW_0,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, Result, w};

use super::{Actions, TrayAction, UNREAD_TOTAL, png_for, unread_tooltip};

/// From the icon: something was done with it.
const CLICKED: u32 = WM_APP + 1;
/// From the GTK thread: the unread total changed.
const RETITLE: u32 = WM_APP + 2;

const SHOW: usize = 1;
const QUIT: usize = 2;

/// `NIN_SELECT` with the keyboard.
const KEY_SELECT: u32 = NIN_SELECT | 1;

/// The state of [`Service::window`] when it is no window.
const STARTING: isize = 0;
const STOPPED: isize = -1;

/// What the GTK thread keeps of a running icon.
struct Service {
    window: Arc<AtomicIsize>,
    unread: Arc<AtomicU32>,
}

impl Service {
    fn post(&self, message: u32) {
        let window = self.window.load(SeqCst);
        if window != STARTING && window != STOPPED {
            post(window, message);
        }
    }
}

fn post(window: isize, message: u32) {
    let window = HWND(window as *mut _);
    // SAFETY: a plain call; Windows checks that the window exists.
    let _ = unsafe { PostMessageW(Some(window), message, WPARAM(0), LPARAM(0)) };
}

thread_local! {
    /// On the GTK thread.
    static SERVICE: RefCell<Option<Service>> = const { RefCell::new(None) };
    /// On the icon's.
    static ICON: RefCell<Option<Icon>> = const { RefCell::new(None) };
}

pub(super) fn start_service(tx: Actions) {
    if SERVICE.with_borrow(Option::is_some) {
        return;
    }
    let service = Service {
        window: Arc::new(AtomicIsize::new(STARTING)),
        unread: Arc::new(AtomicU32::new(UNREAD_TOTAL.with(std::cell::Cell::get))),
    };
    let (window, unread) = (service.window.clone(), service.unread.clone());
    let started = std::thread::Builder::new()
        .name("tray icon".into())
        .spawn(move || {
            if let Err(error) = run(tx, &window, unread) {
                tracing::warn!(%error, "no tray icon");
            }
        });
    match started {
        Ok(_) => SERVICE.set(Some(service)),
        Err(error) => tracing::warn!(%error, "no tray icon"),
    }
}

pub(super) fn stop_service() {
    if let Some(service) = SERVICE.take() {
        // One that is still starting sees this and ends itself.
        let window = service.window.swap(STOPPED, SeqCst);
        if window != STARTING && window != STOPPED {
            post(window, WM_CLOSE);
        }
    }
}

pub(super) fn set_unread(total: u32) {
    SERVICE.with_borrow(|service| {
        if let Some(service) = service {
            service.unread.store(total, SeqCst);
            service.post(RETITLE);
        }
    });
}

/// The icon and the window that gets its messages.
struct Icon {
    window: HWND,
    picture: HICON,
    tx: Actions,
    unread: Arc<AtomicU32>,
    /// What Explorer sends when it starts anew and has forgotten all icons.
    taskbar_created: u32,
}

impl Icon {
    fn tell(&self, message: NOTIFY_ICON_MESSAGE) -> bool {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: CLICKED,
            hIcon: self.picture,
            Anonymous: NOTIFYICONDATAW_0 {
                uVersion: NOTIFYICON_VERSION_4,
            },
            ..Default::default()
        };
        let tip = format!("Wirespan\n{}", unread_tooltip(self.unread.load(SeqCst)));
        let end = data.szTip.len() - 1;
        for (to, from) in data.szTip[..end].iter_mut().zip(tip.encode_utf16()) {
            *to = from;
        }
        // SAFETY: the data is complete.
        unsafe { Shell_NotifyIconW(message, &data) }.as_bool()
    }

    fn add(&self) {
        if !self.tell(NIM_ADD) || !self.tell(NIM_SETVERSION) {
            tracing::warn!("Windows took no tray icon");
        }
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        self.tell(NIM_DELETE);
        // SAFETY: the icon is this one's own.
        let _ = unsafe { DestroyIcon(self.picture) };
    }
}

/// The menu, at a point of the screen. Returns what was chosen.
fn choose(window: HWND, at: POINT) -> Result<Option<TrayAction>> {
    // SAFETY: plain calls on a menu of our own.
    unsafe {
        let menu = CreatePopupMenu()?;
        let filled = AppendMenuW(menu, MF_STRING, SHOW, w!("Show Wirespan"))
            .and_then(|()| AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()))
            .and_then(|()| AppendMenuW(menu, MF_STRING, QUIT, w!("Quit Wirespan")))
            .and_then(|()| SetMenuDefaultItem(menu, SHOW as u32, 0));
        // Without this the menu stays open when one clicks elsewhere.
        let _ = SetForegroundWindow(window);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            at.x,
            at.y,
            None,
            window,
            None,
        );
        DestroyMenu(menu)?;
        filled?;
        Ok(match chosen.0 as usize {
            SHOW => Some(TrayAction::Show),
            QUIT => Some(TrayAction::Quit),
            _ => None,
        })
    }
}

/// The app icon at the size the notification area has.
fn picture() -> Result<HICON> {
    // SAFETY: a plain call.
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    let png = png_for(size);
    // SAFETY: Windows reads the picture while the call lasts. The number is
    // the version icons have had since Windows 3.
    unsafe { CreateIconFromResourceEx(png, true, 0x0003_0000, size, size, LR_DEFAULTCOLOR) }
}

fn run(tx: Actions, handle: &AtomicIsize, unread: Arc<AtomicU32>) -> Result<()> {
    let class = w!("WirespanTrayIcon");
    // SAFETY: plain calls; the class and the window belong to this thread's
    // program, and `answer` handles any message.
    unsafe {
        let program = GetModuleHandleW(None)?.into();
        // Registered already when the icon was there before.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(answer),
            hInstance: program,
            lpszClassName: class,
            ..Default::default()
        });
        // An ordinary window that is never shown: one only for messages
        // wouldn't hear that Explorer started anew.
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            &HSTRING::from("Wirespan"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(program),
            None,
        )?;
        let icon = Icon {
            window,
            picture: picture()?,
            tx,
            unread,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
        };
        icon.add();
        ICON.set(Some(icon));
        let own = window.0 as isize;
        if handle
            .compare_exchange(STARTING, own, SeqCst, SeqCst)
            .is_err()
        {
            post(own, WM_CLOSE);
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

/// The window's messages.
///
/// # Safety
/// Windows calls it.
unsafe extern "system" fn answer(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        CLICKED => {
            // The place is in one half each, and can be left of or above
            // the main screen.
            let at = POINT {
                x: i32::from(wparam.0 as i16),
                y: i32::from((wparam.0 >> 16) as i16),
            };
            let what = lparam.0 as u32 & 0xffff;
            let action = match what {
                NIN_SELECT | KEY_SELECT => Some(TrayAction::Show),
                WM_CONTEXTMENU => choose(window, at).unwrap_or_else(|error| {
                    tracing::warn!(%error, "the tray icon's menu failed");
                    None
                }),
                _ => None,
            };
            // Only now: while the menu is open, other messages arrive.
            let tx = ICON.with_borrow(|icon| icon.as_ref().map(|icon| icon.tx.clone()));
            if let (Some(action), Some(tx)) = (action, tx) {
                let _ = tx.send(action);
            }
        }
        RETITLE => ICON.with_borrow(|icon| {
            if let Some(icon) = icon {
                icon.tell(NIM_MODIFY);
            }
        }),
        WM_CLOSE => {
            ICON.take();
            // SAFETY: the window is this thread's.
            let _ = unsafe { DestroyWindow(window) };
        }
        // SAFETY: a plain call.
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => {
            ICON.with_borrow(|icon| {
                if let Some(icon) = icon
                    && message == icon.taskbar_created
                {
                    icon.add();
                }
            });
            // SAFETY: with what Windows gave us.
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
    }
    LRESULT(0)
}
