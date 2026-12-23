// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Renderer warm-up.
//!
//! GTK's GPU renderer builds a shader program the first time it draws a
//! new kind of thing: a menu's shadow, its rounded clip, a blur, a mask.
//! Measured on GTK 4.22, a menu's first open waited 55 to 425 ms on that
//! work and opened in 2 to 25 ms every time after; with the CPU renderer,
//! which builds nothing, the first open took 1 to 32 ms.
//!
//! So once the window has drawn its first frame and the app is idle, this
//! opens one menu at 1% opacity, which doesn't take the focus or the
//! pointer, and closes it after one frame. The programs and caches that
//! frame builds are shared with every later menu.

use gtk::prelude::*;
use gtk::{gdk, glib};

/// How long after the window shows to wait. The first time ever, on a
/// computer without a graphics card, the warm-up holds the program up for
/// 400 to 500 ms; at 400 ms it did so while the window was filling.
const DELAY: std::time::Duration = std::time::Duration::from_millis(2000);

/// Warm the window's renderer once, shortly after it first maps.
pub fn schedule(window: &impl IsA<gtk::Window>) {
    let window = window.as_ref().clone();
    let handler = std::rc::Rc::new(std::cell::Cell::new(None));
    let handler_for_map = handler.clone();
    let id = window.connect_map(move |window| {
        if let Some(id) = handler_for_map.take() {
            window.disconnect(id);
        }
        let weak = window.downgrade();
        glib::timeout_add_local_once(DELAY, move || {
            if let Some(window) = weak.upgrade() {
                warm(&window);
            }
        });
    });
    handler.set(Some(id));
}

/// Open one menu, nearly transparent and without taking the focus or
/// the pointer, and close it after its first frame. Drawing a picture of
/// the same kinds of things offscreen didn't help (it took 1.4 s and the
/// first real menu still waited), because the first menu's cost is its
/// own surface and the programs for exactly what it draws.
fn warm(window: &gtk::Window) {
    let Some(anchor) = window.child() else {
        return;
    };
    let started = std::time::Instant::now();
    // Two plain items are enough: a bigger menu, shaped like the
    // timeline's, took longer to warm and made no measurable difference.
    let menu = gtk::gio::Menu::new();
    menu.append(Some("Mark All as Read"), None);
    menu.append(Some("Refresh"), None);
    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    popover.set_autohide(false);
    popover.set_has_arrow(false);
    popover.set_can_focus(false);
    popover.set_can_target(false);
    popover.set_opacity(0.01);
    popover.set_parent(&anchor);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(0, 0, 1, 1)));
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    popover.add_tick_callback(move |popover, _clock| {
        // The first tick comes before the first frame is drawn; close on
        // the second, once a frame has been.
        if done.replace(true) {
            popover.popdown();
            let popover = popover.clone();
            glib::idle_add_local_once(move || popover.unparent());
            tracing::debug!(
                target: "wirespan::perf",
                ms = started.elapsed().as_millis() as u64,
                "renderer warm-up"
            );
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
    popover.popup();
}
