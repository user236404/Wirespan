// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The pointer and the keys, from GTK to the page.
//!
//! Keys go to the page only when it has a use for them, since WebView2
//! doesn't tell whether it had, and the rest are the window's shortcuts.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib, graphene};
use serde_json::{Value as Json, json};
use webview2_com::Microsoft::Web::WebView2::Win32::*;

use crate::view::WebView;

/// A notch of the wheel, as Windows counts.
const NOTCH: f64 = 120.0;

/// The CSS pixels a notch scrolls by.
const NOTCH_PIXELS: f64 = 100.0;

/// The CSS name of a Windows cursor (`IDC_ARROW` and so on).
pub(crate) fn cursor_name(id: u32) -> &'static str {
    match id {
        32513 => "text",
        32514 => "wait",
        32515 => "crosshair",
        32642 => "nwse-resize",
        32643 => "nesw-resize",
        32644 => "ew-resize",
        32645 => "ns-resize",
        32646 => "move",
        32648 => "not-allowed",
        32649 => "pointer",
        32650 => "progress",
        32651 => "help",
        _ => "default",
    }
}

/// The buttons and modifiers held, as Windows' mouse messages have them.
fn held(state: gdk::ModifierType) -> COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS {
    let all = [
        (gdk::ModifierType::BUTTON1_MASK, 0x01),
        (gdk::ModifierType::BUTTON3_MASK, 0x02),
        (gdk::ModifierType::SHIFT_MASK, 0x04),
        (gdk::ModifierType::CONTROL_MASK, 0x08),
        (gdk::ModifierType::BUTTON2_MASK, 0x10),
    ];
    COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS(
        all.iter()
            .filter(|(mask, _)| state.contains(*mask))
            .map(|(_, bit)| bit)
            .sum(),
    )
}

/// The last press, to tell a double click by.
#[derive(Clone, Copy, Default)]
struct Press {
    button: u32,
    time: u32,
    x: f64,
    y: f64,
}

/// Pass the pointer and the keys over `view` on to its page.
pub(crate) fn connect(view: &WebView) {
    let motion = gtk::EventControllerMotion::new();
    let moved = {
        let view = view.downgrade();
        move |motion: &gtk::EventControllerMotion, x: f64, y: f64| {
            if let Some(view) = view.upgrade() {
                view.send_mouse(
                    COREWEBVIEW2_MOUSE_EVENT_KIND_MOVE,
                    held(motion.current_event_state()),
                    0,
                    (x, y),
                );
                view.pointer_at(Some((x, y)));
            }
        }
    };
    motion.connect_enter(moved.clone());
    motion.connect_motion(moved);
    motion.connect_leave(glib::clone!(
        #[weak]
        view,
        move |_| {
            view.send_mouse(
                COREWEBVIEW2_MOUSE_EVENT_KIND_LEAVE,
                COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS(0),
                0,
                (0.0, 0.0),
            );
            view.pointer_at(None);
        }
    ));
    view.add_controller(motion);

    // A click gesture gives up when the pointer moves far, as it does when
    // text is being selected.
    let buttons = gtk::EventControllerLegacy::new();
    let last = Cell::new(Press::default());
    buttons.connect_event(glib::clone!(
        #[weak]
        view,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, event| button(&view, event, &last)
    ));
    view.add_controller(buttons);

    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    scroll.connect_scroll(glib::clone!(
        #[weak]
        view,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |scroll, dx, dy| {
            let notches = match scroll.unit() {
                gdk::ScrollUnit::Wheel => 1.0,
                _ => 1.0 / NOTCH_PIXELS,
            };
            let state = scroll.current_event_state();
            let at = view.pointer().unwrap_or_default();
            // Windows' own way to scroll sideways with a plain wheel.
            let (dx, dy) = if state.contains(gdk::ModifierType::SHIFT_MASK) && dx == 0.0 {
                (dy, 0.0)
            } else {
                (dx, dy)
            };
            for (kind, delta) in [
                (COREWEBVIEW2_MOUSE_EVENT_KIND_WHEEL, -dy),
                (COREWEBVIEW2_MOUSE_EVENT_KIND_HORIZONTAL_WHEEL, dx),
            ] {
                let delta = (delta * notches * NOTCH).round() as i32;
                if delta != 0 {
                    view.send_mouse(kind, held(state), delta, at);
                }
            }
            glib::Propagation::Stop
        }
    ));
    view.add_controller(scroll);

    let keys = gtk::EventControllerKey::new();
    let down = Rc::new(Cell::new(None::<u32>));
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        view,
        #[strong]
        down,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, code, state| {
            if key == gdk::Key::Escape && view.is_full_screen() {
                view.leave_full_screen();
                return glib::Propagation::Stop;
            }
            let Some(mut event) = key_event(key, code, state, view.takes_all_keys()) else {
                return glib::Propagation::Proceed;
            };
            event["type"] = json!("keyDown");
            event["autoRepeat"] = json!(down.replace(Some(code)) == Some(code));
            view.send_key(&event);
            glib::Propagation::Stop
        }
    ));
    keys.connect_key_released(glib::clone!(
        #[weak]
        view,
        move |_, key, code, state| {
            down.set(None);
            if let Some(mut event) = key_event(key, code, state, view.takes_all_keys()) {
                event["type"] = json!("keyUp");
                if let Some(event) = event.as_object_mut() {
                    event.remove("text");
                }
                view.send_key(&event);
            }
        }
    ));
    view.add_controller(keys);

    let focus = gtk::EventControllerFocus::new();
    focus.connect_enter(glib::clone!(
        #[weak]
        view,
        move |_| view.set_page_focused(true)
    ));
    focus.connect_leave(glib::clone!(
        #[weak]
        view,
        move |_| view.set_page_focused(false)
    ));
    view.add_controller(focus);
}

fn button(view: &WebView, event: &gdk::Event, last: &Cell<Press>) -> glib::Propagation {
    let pressed = match event.event_type() {
        gdk::EventType::ButtonPress => true,
        gdk::EventType::ButtonRelease => false,
        _ => return glib::Propagation::Proceed,
    };
    let (Some(event), Some((x, y))) = (
        event.downcast_ref::<gdk::ButtonEvent>(),
        position(view, event),
    ) else {
        return glib::Propagation::Proceed;
    };
    let button = event.button();
    let (down, twice, up, data) = match button {
        gdk::BUTTON_PRIMARY => (
            COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOWN,
            COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOUBLE_CLICK,
            COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_UP,
            0,
        ),
        gdk::BUTTON_MIDDLE => (
            COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_DOWN,
            COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_DOUBLE_CLICK,
            COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_UP,
            0,
        ),
        gdk::BUTTON_SECONDARY => (
            COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_DOWN,
            COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_DOUBLE_CLICK,
            COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_UP,
            0,
        ),
        // Back and forward: there is nowhere to go here.
        _ => return glib::Propagation::Proceed,
    };
    let kind = if pressed {
        view.grab_focus();
        let press = Press {
            button,
            time: event.time(),
            x,
            y,
        };
        if is_double(view, last.replace(press), press) {
            // The third press begins anew.
            last.set(Press::default());
            twice
        } else {
            down
        }
    } else {
        up
    };
    view.send_mouse(kind, held(event.modifier_state()), data, (x, y));
    if !pressed {
        view.clicked();
    }
    glib::Propagation::Stop
}

fn is_double(view: &WebView, before: Press, now: Press) -> bool {
    let settings = WidgetExt::settings(view);
    let near = f64::from(settings.gtk_double_click_distance());
    before.button == now.button
        && now.time.wrapping_sub(before.time) <= settings.gtk_double_click_time().max(0) as u32
        && (now.x - before.x).abs() <= near
        && (now.y - before.y).abs() <= near
}

/// Where `event` is in `view`.
fn position(view: &WebView, event: &gdk::Event) -> Option<(f64, f64)> {
    let (x, y) = event.position()?;
    let native = view.native()?;
    let (left, top) = native.surface_transform();
    let point = graphene::Point::new((x - left) as f32, (y - top) as f32);
    let point = native.compute_point(view, &point)?;
    Some((f64::from(point.x()), f64::from(point.y())))
}

/// The keys of the page, for `Input.dispatchKeyEvent`: those that scroll it,
/// move through its links and copy. With `all` set, something in it takes
/// letters too, as a video's player does.
fn key_event(key: gdk::Key, code: u32, state: gdk::ModifierType, all: bool) -> Option<Json> {
    use gdk::Key;
    let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
    let control = state.contains(gdk::ModifierType::CONTROL_MASK);
    let alt = state.contains(gdk::ModifierType::ALT_MASK);
    // DOM's names, and the text the key types.
    let named = match key {
        Key::space | Key::KP_Space => Some((" ", "Space", " ")),
        Key::Return | Key::KP_Enter => Some(("Enter", "Enter", "\r")),
        Key::Tab | Key::ISO_Left_Tab => Some(("Tab", "Tab", "")),
        Key::Up | Key::KP_Up => Some(("ArrowUp", "ArrowUp", "")),
        Key::Down | Key::KP_Down => Some(("ArrowDown", "ArrowDown", "")),
        Key::Left | Key::KP_Left => Some(("ArrowLeft", "ArrowLeft", "")),
        Key::Right | Key::KP_Right => Some(("ArrowRight", "ArrowRight", "")),
        Key::Page_Up | Key::KP_Page_Up => Some(("PageUp", "PageUp", "")),
        Key::Page_Down | Key::KP_Page_Down => Some(("PageDown", "PageDown", "")),
        Key::Home | Key::KP_Home => Some(("Home", "Home", "")),
        Key::End | Key::KP_End => Some(("End", "End", "")),
        _ => None,
    };
    let letter = key.to_unicode().filter(|letter| !letter.is_control());
    let (name, place, text) = match (named, letter) {
        // Alt with a key is the window's.
        _ if alt => return None,
        (Some((name, place, text)), _) => (name.to_owned(), place.to_owned(), text.to_owned()),
        (None, Some(letter)) if control => {
            if !matches!(letter.to_ascii_lowercase(), 'a' | 'c') || shift {
                return None;
            }
            let place = format!("Key{}", letter.to_ascii_uppercase());
            (letter.to_string(), place, String::new())
        }
        (None, Some(letter)) if all => (letter.to_string(), String::new(), letter.to_string()),
        _ => return None,
    };
    let mut event = json!({
        "key": name,
        "code": place,
        "windowsVirtualKeyCode": code,
        "nativeVirtualKeyCode": code,
        "modifiers": if control { 2 } else { 0 } + if shift { 8 } else { 0 },
    });
    if !text.is_empty() && !control {
        event["text"] = json!(text);
    }
    Some(event)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_gets_only_the_keys_it_has_a_use_for() {
        let none = gdk::ModifierType::empty();
        let control = gdk::ModifierType::CONTROL_MASK;
        let space = key_event(gdk::Key::space, 0x20, none, false).unwrap();
        assert_eq!(space["text"], " ");
        assert_eq!(space["windowsVirtualKeyCode"], 0x20);
        let copy = key_event(gdk::Key::c, 0x43, control, false).unwrap();
        assert_eq!(copy["code"], "KeyC");
        assert_eq!(copy["modifiers"], 2);
        assert!(copy.get("text").is_none());

        // The window's shortcuts.
        assert!(key_event(gdk::Key::r, 0x52, none, false).is_none());
        assert!(key_event(gdk::Key::f, 0x46, control, true).is_none());
        assert!(key_event(gdk::Key::Left, 0x25, gdk::ModifierType::ALT_MASK, true).is_none());
        // Unless a player has the focus.
        assert!(key_event(gdk::Key::k, 0x4B, none, true).is_some());
    }
}
