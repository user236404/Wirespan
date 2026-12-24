// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The part of WebKitGTK's API that Wirespan uses, for Windows, where there
//! is no WebKitGTK. `wirespan` has this crate under the name `webkit6`, so
//! that its code is the same on both systems; names and behavior here are
//! WebKitGTK's.
//!
//! Behind it is WebView2, which every Windows 11 has. It usually sits in a
//! window of its own on top of the program's, but the article scrolls under a
//! see-through toolbar, has labels over it and fades in. So it runs off
//! screen ([`engine`]), its picture is captured ([`capture`]) and drawn by a
//! GTK widget ([`view`]), which also passes on the pointer and the keys. The
//! keyboard focus never leaves GTK.
//!
//! Scripts go through the DevTools protocol, because only that has script
//! worlds apart from the page's, turns the page's own scripts on and off
//! without loading it again, and takes keys without the focus.

#![cfg(windows)]

mod capture;
mod engine;
mod find;
mod input;
mod menu;
mod settings;
mod types;
mod view;

pub use engine::{is_available, set_data_folder};
pub use find::{FindController, FindOptions};
pub use settings::{Feature, FeatureList, Settings};
pub use types::*;
pub use view::{WebView, WebViewBuilder};

pub mod prelude {
    pub use crate::types::PolicyDecisionExt;
    pub use crate::view::WebViewExt;
}

pub mod functions {
    /// The WebKitGTK whose behavior this has: it follows GTK's
    /// `gtk-interface-color-scheme`.
    pub fn major_version() -> u32 {
        2
    }

    pub fn minor_version() -> u32 {
        54
    }
}
