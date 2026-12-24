// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Whether Windows prefers dark: "Choose your default app mode" in its
//! settings.

use std::cell::RefCell;

use gtk::glib;
use windows::Foundation::TypedEventHandler;
use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows::core::Result;

thread_local! {
    /// Dropping it would end the following.
    static SETTINGS: RefCell<Option<UISettings>> = const { RefCell::new(None) };
}

/// Tell `heard` the color scheme, now and at each change: 1 prefers dark
/// and 2 prefers light, as on Linux.
pub(super) fn follow(heard: fn(u32)) {
    match settings(heard) {
        Ok(settings) => {
            tell(&settings, heard);
            SETTINGS.set(Some(settings));
        }
        Err(error) => tracing::warn!(%error, "the app can't follow light and dark"),
    }
}

fn settings(heard: fn(u32)) -> Result<UISettings> {
    let settings = UISettings::new()?;
    // Windows calls from a thread of its own.
    settings.ColorValuesChanged(&TypedEventHandler::new(move |_, _| {
        glib::idle_add_once(move || {
            SETTINGS.with_borrow(|settings| {
                if let Some(settings) = settings {
                    tell(settings, heard);
                }
            });
        });
        Ok(())
    }))?;
    Ok(settings)
}

fn tell(settings: &UISettings, heard: fn(u32)) {
    match settings.GetColorValue(UIColorType::Foreground) {
        // Text is light where the rest is dark.
        Ok(text) => {
            let light = u32::from(text.R) + u32::from(text.G) + u32::from(text.B) > 3 * 128;
            heard(if light { 1 } else { 2 });
        }
        Err(error) => tracing::warn!(%error, "Windows didn't say whether it is dark"),
    }
}
