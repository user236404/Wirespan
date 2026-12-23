// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Find in the page.

use std::cell::RefCell;
use std::ops::BitOr;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::ObjectExt;

use crate::view::WebView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindOptions(u32);

impl FindOptions {
    pub const CASE_INSENSITIVE: Self = Self(1);
    pub const BACKWARDS: Self = Self(8);
    pub const WRAP_AROUND: Self = Self(16);

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn from_bits_truncate(bits: u32) -> Self {
        Self(bits & (Self::CASE_INSENSITIVE.0 | Self::BACKWARDS.0 | Self::WRAP_AROUND.0))
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for FindOptions {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

type Counted = Rc<dyn Fn(&FindController, u32)>;
type Failed = Rc<dyn Fn(&FindController)>;

#[derive(Clone)]
pub struct FindController(Rc<Inner>);

struct Inner {
    view: glib::WeakRef<WebView>,
    text: RefCell<Option<String>>,
    counted: RefCell<Vec<Counted>>,
    failed: RefCell<Vec<Failed>>,
}

impl FindController {
    pub(crate) fn new(view: &WebView) -> Self {
        Self(Rc::new(Inner {
            view: view.downgrade(),
            text: RefCell::default(),
            counted: RefCell::default(),
            failed: RefCell::default(),
        }))
    }

    pub fn search_text(&self) -> Option<glib::GString> {
        self.0.text.borrow().as_deref().map(Into::into)
    }

    /// Highlight every `text` in the page and go to the first. WebView2
    /// always wraps around, and tells how many there are by itself.
    pub fn search(&self, text: &str, options: u32, _max: u32) {
        self.0.text.replace(Some(text.to_owned()));
        if let Some(view) = self.0.view.upgrade() {
            let options = FindOptions::from_bits_truncate(options);
            view.find(text, !options.contains(FindOptions::CASE_INSENSITIVE));
        }
    }

    /// [`Self::search`], which always follows this, does the counting.
    pub fn count_matches(&self, _text: &str, _options: u32, _max: u32) {}

    pub fn search_next(&self) {
        if let Some(view) = self.0.view.upgrade() {
            view.find_step(true);
        }
    }

    pub fn search_previous(&self) {
        if let Some(view) = self.0.view.upgrade() {
            view.find_step(false);
        }
    }

    pub fn search_finish(&self) {
        self.0.text.take();
        if let Some(view) = self.0.view.upgrade() {
            view.find_end();
        }
    }

    pub fn connect_counted_matches(&self, f: impl Fn(&Self, u32) + 'static) {
        self.0.counted.borrow_mut().push(Rc::new(f));
    }

    pub fn connect_failed_to_find_text(&self, f: impl Fn(&Self) + 'static) {
        self.0.failed.borrow_mut().push(Rc::new(f));
    }

    pub(crate) fn found(&self, matches: u32) {
        if self.0.text.borrow().is_none() {
            return;
        }
        let counted = self.0.counted.borrow().clone();
        for f in counted {
            f(self, matches);
        }
        if matches == 0 {
            let failed = self.0.failed.borrow().clone();
            for f in failed {
                f(self);
            }
        }
    }
}
