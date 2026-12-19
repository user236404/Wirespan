// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! Viaduct's other dialogs in this look: every window but the main one
//! takes the sheet's background and AppKit's controls (`nnw.css`,
//! "Sheets and dialogs"), and the confirmations (vir-gtk's `Alert`) take
//! NSAlert's layout on Tahoe: the app's icon on top, a bold message over
//! small text, all centered, and the buttons side by side across the
//! width. The dialogs' own code is untouched; this restyles each window
//! as it appears.

use gtk::glib;
use gtk::prelude::*;

/// NSAlert's width on Tahoe, in points.
const ALERT_WIDTH: i32 = 260;
const ALERT_ICON: i32 = 64;
/// An alert with a form in it.
const FORM_WIDTH: i32 = 400;

/// Watch for new windows and restyle each as it is realized. Called once
/// from [`super::install`].
pub fn install() {
    let toplevels = gtk::Window::toplevels();
    toplevels.connect_items_changed(|list, position, _removed, added| {
        for i in position..position + added {
            let Some(window) = list.item(i).and_downcast::<gtk::Window>() else {
                continue;
            };
            if window.is::<crate::ui::window::ViaductWindow>() {
                continue;
            }
            window.add_css_class("nnw-dialog");
            // The child isn't set yet while the window is being built.
            window.connect_realize(|window| {
                if let Some(content) = alert_content(window) {
                    restyle_alert(window, &content);
                }
            });
        }
    });
}

/// The content box of a vir-gtk `Alert`: a vertical box whose first child
/// is the bold heading and whose last is the row of buttons.
fn alert_content(window: &gtk::Window) -> Option<gtk::Box> {
    let content = window.child().and_downcast::<gtk::Box>()?;
    if content.orientation() != gtk::Orientation::Vertical || window.has_css_class("nnw-alert") {
        return None;
    }
    let first = content.first_child().and_downcast::<gtk::Label>()?;
    let last = content.last_child().and_downcast::<gtk::Box>()?;
    (first.has_css_class("heading")
        && last.orientation() == gtk::Orientation::Horizontal
        && last.first_child().is_some_and(|b| b.is::<gtk::Button>()))
    .then_some(content)
}

fn restyle_alert(window: &gtk::Window, content: &gtk::Box) {
    window.add_css_class("nnw-alert");
    // An alert holding a form (feed settings, a list of switches) takes
    // the room it needs, as an NSAlert with an accessory view widens.
    let has_form = has_descendant::<gtk::ListBox>(content.upcast_ref());
    window.set_default_size(if has_form { FORM_WIDTH } else { ALERT_WIDTH }, -1);
    // No title bar, as on a sheet.
    window.set_titlebar(Some(&super::sheet::no_titlebar()));
    content.set_spacing(8);

    // The app's icon, where it is installed (a build run from the source
    // tree has none, and a missing-image glyph would be worse than none).
    let installed = gtk::IconTheme::for_display(&WidgetExt::display(window))
        .has_icon(crate::preferences::APP_ID);
    if installed {
        let icon = gtk::Image::from_icon_name(crate::preferences::APP_ID);
        icon.set_pixel_size(ALERT_ICON);
        icon.set_margin_bottom(4);
        content.prepend(&icon);
    }

    let mut child = content.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            if !has_form {
                label.set_max_width_chars(30);
            }
            if !label.has_css_class("heading") {
                label.add_css_class("nnw-alert-body");
            }
        }
    }
    if let Some(buttons) = content.last_child().and_downcast::<gtk::Box>() {
        buttons.set_halign(gtk::Align::Fill);
        buttons.set_homogeneous(true);
        buttons.set_margin_top(8);
        let mut button = buttons.first_child();
        while let Some(widget) = button {
            widget.set_hexpand(true);
            button = widget.next_sibling();
        }
    }
    // Focus the default button, as AppKit does (Return presses it).
    let window = window.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(window) = window.upgrade()
            && let Some(default) = window.default_widget()
            && GtkWindowExt::focus(&window).is_none_or(|f| f.is::<gtk::Button>())
        {
            default.grab_focus();
        }
    });
}

/// Whether `widget` holds a `T` anywhere under it.
fn has_descendant<T: IsA<gtk::Widget>>(widget: &gtk::Widget) -> bool {
    let mut child = widget.first_child();
    while let Some(c) = child {
        if c.is::<T>() || has_descendant::<T>(&c) {
            return true;
        }
        child = c.next_sibling();
    }
    false
}
