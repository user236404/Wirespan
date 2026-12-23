// Copyright (c) 2026 vrnvctss (vir-gtk)
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! Lists of rows for the dialogs: a title over an optional smaller line,
//! with something at the end (a field, a switch, a date), in one rounded
//! panel under a heading.
//!
//! They carry the class names `heading`, `caption`, `dim-label` and
//! `boxed-list`, which `nnw.css` draws as a grouped form on macOS 26. Where
//! every row of a list is a labeled field, `nnw/dialogs.rs` turns the list
//! into NetNewsWire's column of labels when its window opens, so the shape
//! of a row (the texts first, the control last) matters there.
//!
//! After vir-gtk's `widgets` module.

use gtk::pango;
use gtk::prelude::*;

/// The space around a row's content and between its parts, in points.
const ROW_MARGIN: i32 = 12;
const ROW_MARGIN_VERTICAL: i32 = 10;

fn text(content: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(content)
        .xalign(0.0)
        .css_classes(classes.to_vec())
        .build()
}

/// A row of a list. Texts too long for it are cut off, with the whole of
/// `detail` in a tooltip.
pub fn row(title: &str, detail: Option<&str>, end: Option<&gtk::Widget>) -> gtk::ListBoxRow {
    let detail = detail.map(|detail| {
        let label = text(detail, &["caption", "dim-label"]);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.set_tooltip_text(Some(detail));
        label
    });
    build(title, detail.as_ref(), end)
}

fn build(title: &str, detail: Option<&gtk::Label>, end: Option<&gtk::Widget>) -> gtk::ListBoxRow {
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 0);
    texts.set_hexpand(true);
    texts.set_valign(gtk::Align::Center);
    let title = text(title, &[]);
    title.set_ellipsize(pango::EllipsizeMode::End);
    texts.append(&title);
    if let Some(detail) = detail {
        texts.append(detail);
    }

    let content = gtk::Box::new(gtk::Orientation::Horizontal, ROW_MARGIN);
    content.set_margin_top(ROW_MARGIN_VERTICAL);
    content.set_margin_bottom(ROW_MARGIN_VERTICAL);
    content.set_margin_start(ROW_MARGIN);
    content.set_margin_end(ROW_MARGIN);
    content.append(&texts);
    if let Some(end) = end {
        end.set_valign(gtk::Align::Center);
        content.append(end);
    }
    gtk::ListBoxRow::builder()
        .activatable(false)
        .child(&content)
        .build()
}

/// A row of a form: `control`, and what it does, on as many lines as that
/// takes. The keyboard goes straight to the control, not to the row first.
pub fn control_row(
    title: &str,
    detail: Option<&str>,
    control: &impl IsA<gtk::Widget>,
) -> gtk::ListBoxRow {
    let detail = detail.map(|detail| {
        let label = text(detail, &["caption", "dim-label"]);
        label.set_wrap(true);
        label
    });
    let row = build(title, detail.as_ref(), Some(control.upcast_ref()));
    row.set_focusable(false);
    control
        .as_ref()
        .update_property(&[gtk::accessible::Property::Label(title)]);
    row
}

pub fn switch_row(title: &str, detail: Option<&str>) -> (gtk::ListBoxRow, gtk::Switch) {
    let switch = gtk::Switch::new();
    (control_row(title, detail, &switch), switch)
}

/// A text field, with `hint` in it while it is empty.
pub fn entry_row(
    title: &str,
    detail: Option<&str>,
    hint: Option<&str>,
) -> (gtk::ListBoxRow, gtk::Entry) {
    let entry = gtk::Entry::new();
    entry.set_hexpand(true);
    entry.set_placeholder_text(hint);
    (control_row(title, detail, &entry), entry)
}

/// A row that presses `button` wherever it is clicked.
pub fn button_row(title: &str, detail: Option<&str>, button: &gtk::Button) -> gtk::ListBoxRow {
    let row = row(title, detail, Some(button.upcast_ref()));
    row.set_activatable(true);
    let button = button.clone();
    row.connect_activate(move |_| button.emit_clicked());
    row
}

/// A panel of rows under its heading and explanation. A clone is the same
/// panel.
#[derive(Clone)]
pub struct Group {
    root: gtk::Box,
    list: gtk::ListBox,
}

pub fn group(heading: Option<&str>, explanation: Option<&str>) -> Group {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    if heading.is_some() || explanation.is_some() {
        let header = gtk::Box::new(gtk::Orientation::Vertical, 2);
        if let Some(heading) = heading {
            header.append(&text(heading, &["heading"]));
        }
        if let Some(explanation) = explanation {
            let label = text(explanation, &["caption", "dim-label"]);
            label.set_wrap(true);
            header.append(&label);
        }
        root.append(&header);
    }
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("boxed-list");
    root.append(&list);
    Group { root, list }
}

impl Group {
    /// The whole of it, to put in a window.
    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    pub fn add(&self, row: &gtk::ListBoxRow) {
        self.list.append(row);
    }

    pub fn clear(&self) {
        self.list.remove_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    fn count(group: &Group) -> usize {
        std::iter::successors(group.list.first_child(), |row| row.next_sibling()).count()
    }

    #[gtk::test]
    fn a_group_is_emptied_and_filled_again() {
        let group = group(Some("Recent"), None);
        for name in ["one", "two"] {
            group.add(&row(name, None, None));
        }
        assert_eq!(count(&group), 2);
        group.clone().clear();
        assert_eq!(count(&group), 0, "a clone is the same panel");
        group.add(&row("three", Some("detail"), None));
        assert_eq!(count(&group), 1);
    }

    #[gtk::test]
    fn a_button_row_presses_its_button() {
        let button = gtk::Button::new();
        let pressed = Rc::new(Cell::new(0));
        let count = pressed.clone();
        button.connect_clicked(move |_| count.set(count.get() + 1));
        let row = button_row("Subscribe", None, &button);
        row.emit_activate();
        assert_eq!(pressed.get(), 1);
    }

    /// Tab goes to the switch or field itself; a line of a log can still
    /// be reached.
    #[gtk::test]
    fn the_keyboard_skips_rows_that_hold_a_control() {
        assert!(!switch_row("Notify", None).0.is_focusable());
        assert!(!entry_row("Name", None, None).0.is_focusable());
        assert!(row("A line", None, None).is_focusable());
    }
}
