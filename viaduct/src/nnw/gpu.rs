// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! Glass and the sidebar glow redraw on every frame while the timeline
//! scrolls. With a graphics card that is a few small shader passes;
//! without one (a virtual machine, or a driver that fell back to Mesa's
//! software renderer) the CPU draws them, and scrolling drops below the
//! display's rate. Measured on software GL, scrolling the timeline as
//! fast as it would draw: about 50 frames a second with both on, 105
//! with glass off, 135 with the glow off and 175 with both off.
//!
//! So once, shortly after the first window maps, this looks at how GTK
//! draws. If it draws in software, both settings turn off, unless the
//! user already chose a value for one of them, which stays. The answer
//! is kept (`graphics-check`), so it never runs again and never undoes
//! a choice made later in Settings, where the two can be ticked again.

use std::ffi::{CStr, c_char, c_void};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use super::keys;

/// How long after the window maps to look, so the check doesn't compete
/// with filling the window.
const DELAY: std::time::Duration = std::time::Duration::from_secs(1);

/// `graphics-check` values: not looked yet, a graphics card, software.
const UNCHECKED: &str = "";
const GPU: &str = "gpu";
const SOFTWARE: &str = "software";

/// Look once, after `window` first maps.
pub fn install(window: &impl IsA<gtk::Window>) {
    let Some(settings) = crate::preferences::settings() else {
        return;
    };
    if settings.string(keys::GRAPHICS_CHECK) != UNCHECKED {
        return;
    }
    let window = window.as_ref();
    let handler = std::rc::Rc::new(std::cell::Cell::new(None));
    let handler_for_map = handler.clone();
    let id = window.connect_map(move |window| {
        if let Some(id) = handler_for_map.take() {
            window.disconnect(id);
        }
        let weak = window.downgrade();
        let settings = settings.clone();
        glib::timeout_add_local_once(DELAY, move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match draws_in_software(&window) {
                Some(software) => apply(&settings, software),
                None => tracing::debug!("couldn't tell how GTK draws; asking again next launch"),
            }
        });
    });
    handler.set(Some(id));
}

/// Whether the drawing has to be done on the CPU, settled once. Glass
/// and glow go off for software unless the user set them already.
fn apply(settings: &gio::Settings, software: bool) {
    if settings.string(keys::GRAPHICS_CHECK) != UNCHECKED {
        return;
    }
    if software {
        for key in [keys::GLASS, keys::SIDEBAR_GLOW] {
            if settings.user_value(key).is_none()
                && let Err(e) = settings.set_boolean(key, false)
            {
                tracing::warn!(key, error = %e, "couldn't turn off an effect");
            }
        }
        tracing::info!(
            "drawing without a graphics card: glass and the sidebar glow off unless already set"
        );
    }
    if let Err(e) = settings.set_string(keys::GRAPHICS_CHECK, if software { SOFTWARE } else { GPU })
    {
        tracing::warn!(error = %e, "couldn't save the graphics check");
    }
}

/// Whether glass and glow are off because of the check (and not ticked
/// again since), for the note in Settings.
pub fn turned_off_for_software(settings: &gio::Settings) -> bool {
    settings.string(keys::GRAPHICS_CHECK) == SOFTWARE
        && !(settings.boolean(keys::GLASS) && settings.boolean(keys::SIDEBAR_GLOW))
}

/// Whether GTK draws `window` on the CPU: Cairo, or GL on one of Mesa's
/// software renderers. `None` when it can't be told.
fn draws_in_software(window: &gtk::Window) -> Option<bool> {
    let renderer = window.renderer()?;
    let kind = renderer.type_().name();
    if kind.contains("Cairo") {
        return Some(true);
    }
    let name = gl_renderer(&WidgetExt::display(window))?;
    tracing::debug!(renderer = kind, gl = %name, "graphics check");
    Some(is_software_renderer(&name))
}

/// The GL driver's own name for itself (`GL_RENDERER`).
fn gl_renderer(display: &gdk::Display) -> Option<String> {
    let context = display.create_gl_context().ok()?;
    context.realize().ok()?;
    context.make_current();
    // SAFETY: a context is current on this thread; the pointer libepoxy
    // returns is a static string owned by the driver, copied at once.
    let name = unsafe { gl_string(GL_RENDERER) };
    gdk::GLContext::clear_current();
    name
}

const GL_RENDERER: u32 = 0x1F01;

/// `glGetString` through libepoxy, which GTK already loaded and which
/// sends the call to the current context's driver. Looked up at run
/// time, so Viaduct needs no GL bindings of its own.
///
/// # Safety
/// A GL context must be current on this thread.
unsafe fn gl_string(name: u32) -> Option<String> {
    type GetString = unsafe extern "C" fn(u32) -> *const c_char;
    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }
    // RTLD_DEFAULT: every library already loaded.
    let symbol = unsafe { dlsym(std::ptr::null_mut(), c"epoxy_glGetString".as_ptr()) };
    if symbol.is_null() {
        return None;
    }
    // libepoxy exports a function pointer variable, not a function.
    let get_string = unsafe { *(symbol as *const Option<GetString>) }?;
    let text = unsafe { get_string(name) };
    (!text.is_null()).then(|| {
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    })
}

/// Mesa's software renderers (llvmpipe, softpipe, swrast, lavapipe) and
/// the stand-ins other platforms put where a GPU would be.
fn is_software_renderer(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "llvmpipe",
        "softpipe",
        "swrast",
        "lavapipe",
        "software rasterizer",
        "basic render",
    ]
    .iter()
    .any(|soft| name.contains(soft))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_settings() -> Option<gio::Settings> {
        let source = gio::SettingsSchemaSource::from_directory(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()?
                .join("data"),
            None,
            true,
        )
        .ok()?;
        let schema = source.lookup(crate::preferences::APP_ID, true)?;
        Some(gio::Settings::new_full(
            &schema,
            Some(&gio::memory_settings_backend_new()),
            None,
        ))
    }

    #[test]
    fn software_renderers_are_recognized() {
        assert!(is_software_renderer("llvmpipe (LLVM 20.1.2, 256 bits)"));
        assert!(is_software_renderer("softpipe"));
        assert!(is_software_renderer("Software Rasterizer"));
        assert!(!is_software_renderer(
            "Mesa Intel(R) UHD Graphics 620 (KBL GT2)"
        ));
        assert!(!is_software_renderer(
            "AMD Radeon RX 7600 (radeonsi, navi33, LLVM 20.1.2)"
        ));
        assert!(!is_software_renderer("virgl (Mesa)"));
    }

    #[test]
    fn software_turns_both_off_once() {
        let Some(settings) = test_settings() else {
            return;
        };
        apply(&settings, true);
        assert!(!settings.boolean(keys::GLASS));
        assert!(!settings.boolean(keys::SIDEBAR_GLOW));
        assert!(turned_off_for_software(&settings));
        // Ticked again later: the check never runs again.
        settings.set_boolean(keys::GLASS, true).unwrap();
        settings.set_boolean(keys::SIDEBAR_GLOW, true).unwrap();
        apply(&settings, true);
        assert!(settings.boolean(keys::GLASS));
        assert!(settings.boolean(keys::SIDEBAR_GLOW));
        assert!(!turned_off_for_software(&settings));
    }

    #[test]
    fn a_choice_already_made_stays() {
        let Some(settings) = test_settings() else {
            return;
        };
        settings.set_boolean(keys::GLASS, true).unwrap();
        apply(&settings, true);
        assert!(settings.boolean(keys::GLASS));
        assert!(!settings.boolean(keys::SIDEBAR_GLOW));
    }

    #[test]
    fn a_graphics_card_changes_nothing() {
        let Some(settings) = test_settings() else {
            return;
        };
        apply(&settings, false);
        assert!(settings.boolean(keys::GLASS));
        assert!(settings.boolean(keys::SIDEBAR_GLOW));
        assert_eq!(settings.string(keys::GRAPHICS_CHECK), GPU);
        assert!(!turned_off_for_software(&settings));
    }
}
