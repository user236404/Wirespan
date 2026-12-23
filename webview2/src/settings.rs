// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

use std::cell::Cell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::ObjectExt;

use crate::view::WebView;

/// WebKit's keyboard scrolling with momentum. WebView2 always has its own.
const KEYBOARD_MOMENTUM: &str = "EventHandlerDrivenSmoothKeyboardScrolling";

/// A web view's settings. JavaScript is the one that changes anything while
/// a page is up. The others are for what a page's scripts could do, and off
/// for good or without meaning here.
#[derive(Clone)]
pub struct Settings(Rc<Inner>);

struct Inner {
    view: glib::WeakRef<WebView>,
    javascript: Cell<bool>,
    markup: Cell<bool>,
    smooth_scrolling: Cell<bool>,
    momentum: Cell<bool>,
}

macro_rules! without_effect {
    ($($(#[$doc:meta])* $name:ident),* $(,)?) => {
        impl Settings {
            $($(#[$doc])* pub fn $name(&self, _on: bool) {})*
        }
    };
}

without_effect! {
    set_enable_webgl,
    set_enable_webrtc,
    set_enable_html5_local_storage,
    set_enable_html5_database,
    set_enable_offline_web_application_cache,
    set_enable_developer_extras,
    set_enable_back_forward_navigation_gestures,
    set_javascript_can_open_windows_automatically,
    set_javascript_can_access_clipboard,
    set_media_playback_requires_user_gesture,
    set_enable_fullscreen,
    set_auto_load_images,
}

impl Settings {
    pub(crate) fn new(view: &WebView) -> Self {
        Self(Rc::new(Inner {
            view: view.downgrade(),
            javascript: Cell::new(true),
            markup: Cell::new(true),
            smooth_scrolling: Cell::new(true),
            momentum: Cell::new(false),
        }))
    }

    /// Whether the page's own scripts run, and its event handlers with them.
    pub fn set_enable_javascript(&self, on: bool) {
        if self.0.javascript.replace(on) != on
            && let Some(view) = self.0.view.upgrade()
        {
            view.apply_scripting(on);
        }
    }

    pub fn enables_javascript(&self) -> bool {
        self.0.javascript.get()
    }

    /// Whether a page may have `<script>` elements at all.
    pub fn set_enable_javascript_markup(&self, on: bool) {
        self.0.markup.set(on);
    }

    pub(crate) fn enables_javascript_markup(&self) -> bool {
        self.0.markup.get()
    }

    /// WebView2 follows Windows' own setting for animations, as GTK does.
    pub fn set_enable_smooth_scrolling(&self, on: bool) {
        self.0.smooth_scrolling.set(on);
    }

    pub fn enables_smooth_scrolling(&self) -> bool {
        self.0.smooth_scrolling.get()
    }

    /// Windows always draws its generic `serif` with a real one.
    pub fn set_serif_font_family(&self, _family: &str) {}

    /// How WebView2 introduces itself to web servers, Edge's name aside.
    pub fn user_agent(&self) -> Option<glib::GString> {
        let version = crate::engine::version()?;
        let major = version.split('.').next()?;
        Some(
            format!(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like \
                 Gecko) Chrome/{major}.0.0.0 Safari/537.36 Edg/{major}.0.0.0"
            )
            .into(),
        )
    }

    pub fn all_features() -> Option<FeatureList> {
        Some(FeatureList(()))
    }

    pub fn set_feature_enabled(&self, _feature: &Feature, on: bool) {
        self.0.momentum.set(on);
    }

    pub fn is_feature_enabled(&self, _feature: &Feature) -> bool {
        self.0.momentum.get()
    }
}

/// The features Wirespan asks for: the one.
pub struct FeatureList(());

impl FeatureList {
    pub fn length(&self) -> usize {
        1
    }

    pub fn get(&self, index: usize) -> Option<Feature> {
        (index == 0).then_some(Feature(()))
    }
}

pub struct Feature(());

impl Feature {
    pub fn identifier(&self) -> Option<glib::GString> {
        Some(KEYBOARD_MOMENTUM.into())
    }
}
