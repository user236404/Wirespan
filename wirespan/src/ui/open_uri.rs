// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Hand a link to the desktop: the user's browser, mail client or other
//! handler for its scheme. Every "open outside wirespan" path goes through
//! [`open`]; callers keep their own scheme checks (`is_openable_url`).

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::ui::window::WirespanWindow;

/// Open `uri` with the desktop's handler for it, on behalf of `widget`
/// (its window becomes the launch's parent).
///
/// * `gtk::UriLauncher` with that parent window. On the host it launches
///   the default handler with the display's launch context, which hands
///   the browser a startup-notification / xdg-activation token. Without
///   one, a Wayland compositor's focus-stealing prevention leaves an
///   already-running browser where it is, so the tab opens out of sight
///   and the click seems to do nothing. Inside Flatpak it asks the
///   OpenURI portal, passing the window's handle.
/// * If GIO knows no handler for the scheme (window managers without a
///   desktop's MIME setup, where only `$BROWSER` or `xdg-settings` name
///   the browser), `xdg-open`, which looks in those places. On Windows,
///   the shell, which can also offer a choice of programs.
/// * If that fails too, a toast shows `failure` instead of nothing
///   happening.
pub fn open(widget: &impl IsA<gtk::Widget>, uri: &str, failure: &'static str) {
    let widget = widget.as_ref();
    let parent = widget.root().and_downcast::<gtk::Window>();
    let uri_owned = uri.to_owned();
    let widget_weak = widget.downgrade();
    gtk::UriLauncher::new(uri).launch(parent.as_ref(), gio::Cancellable::NONE, move |result| {
        let Err(error) = result else {
            return;
        };
        if dismissed(&error) {
            return;
        }
        tracing::warn!(uri = %uri_owned, %error, "no default handler for the link; trying the desktop's own way");
        open_otherwise(&uri_owned, move |opened| {
            if !opened {
                toast(&widget_weak, failure);
            }
        });
    });
}

/// The user closed a portal's app chooser: they decided, nothing failed.
fn dismissed(error: &glib::Error) -> bool {
    error.matches(gio::IOErrorEnum::Cancelled)
        || error.matches(gtk::DialogError::Dismissed)
        || error.matches(gtk::DialogError::Cancelled)
}

/// Have Windows open `uri` and report whether it took it.
#[cfg(windows)]
fn open_otherwise(uri: &str, done: impl FnOnce(bool) + 'static) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};
    // SAFETY: a plain call.
    let answer = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(uri),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    // As a number, for compatibility with 16-bit Windows: above 32 is well.
    done(answer.0 as usize > 32);
}

/// Run `xdg-open uri` and report whether it succeeded.
#[cfg(not(windows))]
fn open_otherwise(uri: &str, done: impl FnOnce(bool) + 'static) {
    let argv = [std::ffi::OsStr::new("xdg-open"), std::ffi::OsStr::new(uri)];
    let process = match gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
        Ok(process) => process,
        Err(error) => {
            tracing::warn!(%uri, %error, "xdg-open could not be started");
            done(false);
            return;
        }
    };
    let uri = uri.to_owned();
    process.wait_check_async(gio::Cancellable::NONE, move |result| match result {
        Ok(()) => done(true),
        Err(error) => {
            tracing::warn!(%uri, %error, "xdg-open could not open the link");
            done(false);
        }
    });
}

fn toast(widget: &glib::WeakRef<gtk::Widget>, message: &str) {
    if let Some(window) = widget
        .upgrade()
        .and_then(|widget| widget.root())
        .and_downcast::<WirespanWindow>()
    {
        window.show_toast(message);
    }
}
