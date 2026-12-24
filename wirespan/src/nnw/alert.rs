// Copyright (c) 2026 vrnvctss (vir-gtk)
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! Confirmations, laid out as NSAlert is on macOS 26: the app's icon, a
//! bold message over small text, all centered, an optional form
//! (NSAlert's accessory view), and the buttons side by side across the
//! width. `gtk::AlertDialog` has no room for a form and no such layout.
//!
//! Its answers work as those of vir-gtk's `Alert` did.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

/// NSAlert's width, in points, and the width with a list of settings in it.
const WIDTH: i32 = 260;
const FORM_WIDTH: i32 = 400;
const ICON: i32 = 64;
const MARGIN: i32 = 20;
const SPACING: i32 = 8;
/// Where the texts wrap, so that they don't widen the alert.
const TEXT_CHARS: i32 = 30;

/// What a button is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Leaves everything as it is: Escape answers with this one, and Return
    /// does too unless there is a [`Role::Default`] button.
    Cancel,
    /// The accent-colored button Return presses.
    Default,
    /// Deletes something. Return never presses it.
    Destructive,
}

type Handler = Box<dyn Fn(&str)>;

#[derive(Default)]
struct Answer {
    handler: RefCell<Option<Handler>>,
    /// The answer of an alert closed without its buttons.
    cancel: RefCell<String>,
    given: Cell<bool>,
}

impl Answer {
    /// The first answer counts; closing the window after a button is not
    /// another.
    fn give(&self, id: &str) {
        if !self.given.replace(true)
            && let Some(handler) = self.handler.borrow().as_ref()
        {
            handler(id);
        }
    }
}

/// An alert under construction. Once presented, its window keeps it going.
pub struct Alert {
    window: gtk::Window,
    texts: Vec<gtk::Label>,
    accessory: gtk::Box,
    buttons: gtk::Box,
    answer: Rc<Answer>,
}

impl Alert {
    pub fn new(message: &str, detail: Option<&str>) -> Self {
        let content = gtk::Box::new(gtk::Orientation::Vertical, SPACING);
        content.set_margin_top(MARGIN);
        content.set_margin_bottom(MARGIN);
        content.set_margin_start(MARGIN);
        content.set_margin_end(MARGIN);

        let window = gtk::Window::builder()
            .title(message)
            .modal(true)
            .resizable(false)
            .default_width(WIDTH)
            .child(&content)
            .build();
        window.set_titlebar(Some(&super::sheet::no_titlebar()));
        window.add_css_class("nnw-alert");
        #[cfg(windows)]
        crate::win32::follow_content(&window);

        // Not in a build run from the source tree, where the icon isn't
        // installed and GTK would show a broken picture.
        let app = crate::preferences::APP_ID;
        if gtk::IconTheme::for_display(&WidgetExt::display(&window)).has_icon(app) {
            let icon = gtk::Image::from_icon_name(app);
            icon.set_pixel_size(ICON);
            icon.set_margin_bottom(4);
            content.append(&icon);
        }
        let text = |text: &str, class: &str| {
            let label = gtk::Label::builder()
                .label(text)
                .wrap(true)
                .justify(gtk::Justification::Center)
                .max_width_chars(TEXT_CHARS)
                .css_classes([class])
                .build();
            content.append(&label);
            label
        };
        let mut texts = vec![text(message, "heading")];
        texts.extend(detail.map(|detail| text(detail, "nnw-alert-body")));

        let accessory = gtk::Box::new(gtk::Orientation::Vertical, 0);
        accessory.set_visible(false);
        content.append(&accessory);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, SPACING);
        buttons.set_homogeneous(true);
        buttons.set_margin_top(2 * SPACING);
        content.append(&buttons);

        let answer = Rc::new(Answer::default());
        window.connect_close_request({
            let answer = answer.clone();
            move |_| {
                let cancel = answer.cancel.borrow().clone();
                answer.give(&cancel);
                glib::Propagation::Proceed
            }
        });
        crate::ui::close_on_escape(&window);

        Self {
            window,
            texts,
            accessory,
            buttons,
            answer,
        }
    }

    /// Put `widget` between the text and the buttons. A list of settings
    /// widens the alert.
    pub fn set_accessory(&self, widget: &impl IsA<gtk::Widget>) {
        self.accessory.append(widget);
        self.accessory.set_visible(true);
        if super::dialogs::has_descendant::<gtk::ListBox>(widget.upcast_ref()) {
            self.window.set_default_width(FORM_WIDTH);
            for text in &self.texts {
                text.set_max_width_chars(-1);
            }
        }
    }

    /// Add a button, from the left. `id` is what it answers.
    pub fn add_button(&self, id: &str, label: &str, role: Role) {
        let button = gtk::Button::with_label(label);
        button.set_hexpand(true);
        match role {
            Role::Cancel => {
                self.answer.cancel.replace(id.to_string());
                if self.window.default_widget().is_none() {
                    self.window.set_default_widget(Some(&button));
                }
            }
            Role::Default => {
                button.add_css_class("suggested-action");
                self.window.set_default_widget(Some(&button));
            }
            Role::Destructive => button.add_css_class("destructive-action"),
        }
        let answer = Rc::downgrade(&self.answer);
        let window = self.window.downgrade();
        let id = id.to_string();
        button.connect_clicked(move |_| {
            if let Some(answer) = answer.upgrade() {
                answer.give(&id);
            }
            if let Some(window) = window.upgrade() {
                window.close();
            }
        });
        self.buttons.append(&button);
    }

    /// Run `handler` with the id of the answer. It runs once, whichever way
    /// the alert closes.
    pub fn connect_answer(&self, handler: impl Fn(&str) + 'static) {
        self.answer.handler.replace(Some(Box::new(handler)));
    }

    /// Show it over the window `over` is in.
    pub fn present(&self, over: Option<&impl IsA<gtk::Widget>>) {
        let parent = over.and_then(|widget| widget.as_ref().root());
        self.window
            .set_transient_for(parent.and_downcast::<gtk::Window>().as_ref());
        self.window.present();
        // The default button has the focus, as in AppKit, unless a form is
        // there to be filled in.
        let window = self.window.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(window) = window.upgrade()
                && let Some(default) = window.default_widget()
                && GtkWindowExt::focus(&window).is_none_or(|focus| focus.is::<gtk::Button>())
            {
                default.grab_focus();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An alert with Cancel and Delete, and what it answered.
    fn alert() -> (Alert, Rc<RefCell<Vec<String>>>) {
        let alert = Alert::new("Delete Folder", Some("Are you sure?"));
        alert.add_button("cancel", "Cancel", Role::Cancel);
        alert.add_button("delete", "Delete", Role::Destructive);
        let answers = Rc::new(RefCell::new(Vec::new()));
        let log = answers.clone();
        alert.connect_answer(move |id| log.borrow_mut().push(id.to_string()));
        (alert, answers)
    }

    fn button(alert: &Alert, label: &str) -> gtk::Button {
        std::iter::successors(alert.buttons.first_child(), |b| b.next_sibling())
            .filter_map(|b| b.downcast::<gtk::Button>().ok())
            .find(|b| b.label().is_some_and(|l| l == label))
            .expect("a button of that name")
    }

    /// What Escape and the desktop's close button lead to. (`close` does
    /// nothing to a window that isn't on the screen.)
    fn dismiss(window: &gtk::Window) {
        window.emit_by_name::<bool>("close-request", &[]);
    }

    #[gtk::test]
    fn a_button_answers_once() {
        let (alert, answers) = alert();
        button(&alert, "Delete").emit_clicked();
        dismiss(&alert.window);
        assert_eq!(*answers.borrow(), ["delete"]);
    }

    #[gtk::test]
    fn closing_it_is_cancel() {
        let (alert, answers) = alert();
        dismiss(&alert.window);
        assert_eq!(*answers.borrow(), ["cancel"]);
    }

    /// The answer still arrives when nobody holds the `Alert` any more.
    #[gtk::test]
    fn the_window_keeps_the_answer() {
        let (alert, answers) = alert();
        let window = alert.window.clone();
        drop(alert);
        dismiss(&window);
        assert_eq!(*answers.borrow(), ["cancel"]);
    }

    /// Return never deletes; with something to save, it saves.
    #[gtk::test]
    fn return_presses_the_safe_button() {
        let (deletes, _) = alert();
        let cancel = button(&deletes, "Cancel");
        assert_eq!(deletes.window.default_widget(), Some(cancel.upcast()));

        let saves = Alert::new("Settings", None);
        saves.add_button("cancel", "Cancel", Role::Cancel);
        saves.add_button("save", "Save", Role::Default);
        let save = button(&saves, "Save");
        assert_eq!(saves.window.default_widget(), Some(save.upcast()));
    }

    #[gtk::test]
    fn a_list_of_settings_widens_it() {
        let (alert, _) = alert();
        assert_eq!(alert.window.default_width(), WIDTH);
        let group = crate::ui::rows::group(None, None);
        alert.set_accessory(group.widget());
        assert_eq!(alert.window.default_width(), FORM_WIDTH);
    }
}
