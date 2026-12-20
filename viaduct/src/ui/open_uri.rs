// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Hand a link to the desktop: the user's browser, mail client or other
//! handler for its scheme. Every "open outside viaduct" path goes through
//! [`open`]; callers keep their own scheme checks (`is_openable_url`).

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::ui::window::ViaductWindow;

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
///   the browser), `xdg-open`, which looks in those places.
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
        tracing::warn!(uri = %uri_owned, %error, "no default handler for the link; trying xdg-open");
        xdg_open(&uri_owned, move |opened| {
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

/// Run `xdg-open uri` and report whether it succeeded.
fn xdg_open(uri: &str, done: impl FnOnce(bool) + 'static) {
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
        .and_downcast::<ViaductWindow>()
    {
        window.show_toast_public(message);
    }
}
