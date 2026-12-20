// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! NetNewsWire's sheets: the small forms that slide down over the main
//! window (Add Feed, Add Folder, Rename). AppKit lays each out as a column
//! of bold, right-aligned labels ("URL:", "Folder Name:") with their
//! fields beside them, then Cancel and the default button at the bottom
//! right, with no title bar (`AddFeedSheet.xib`, `AddFolderSheet.xib`,
//! `RenameSheet.xib`).
//!
//! GTK can't attach a window to another's title bar, so a sheet here is a
//! modal, undecorated window transient for the main one; GNOME centers it
//! over its parent, and it fades and scales in (`nnw.css`, "Sheets").
//! Viaduct's dialogs keep their own logic and widgets: they hand them to
//! [`Sheet`] for the layout when this look is on.

use gtk::glib;
use gtk::prelude::*;
use std::cell::Cell;

/// AppKit's sheet margins and spacing, in points (the xibs' constraints).
const MARGIN: i32 = 20;
const LABEL_GAP: i32 = 8;
const ROW_GAP: i32 = 10;
const BUTTON_GAP: i32 = 12;

/// A sheet under construction: rows of label and field, a status line,
/// and the buttons.
pub struct Sheet {
    window: gtk::Window,
    grid: gtk::Grid,
    rows: Cell<i32>,
    footer: gtk::Box,
    buttons: gtk::Box,
}

impl Sheet {
    /// A sheet `width` points wide over `parent`, titled `title` for the
    /// window list and screen readers (it shows no title bar).
    pub fn new(parent: &impl IsA<gtk::Window>, title: &str, width: i32) -> Self {
        let grid = gtk::Grid::builder()
            .column_spacing(LABEL_GAP)
            .row_spacing(ROW_GAP)
            .build();
        let buttons = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(BUTTON_GAP)
            .homogeneous(true)
            .hexpand(true)
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .build();
        let footer = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(BUTTON_GAP)
            .margin_top(MARGIN)
            .build();
        footer.append(&buttons);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .margin_top(MARGIN)
            .margin_bottom(MARGIN)
            .margin_start(MARGIN)
            .margin_end(MARGIN)
            .build();
        content.append(&grid);
        content.append(&footer);

        let window = gtk::Window::builder()
            .title(title)
            .transient_for(parent)
            .modal(true)
            .resizable(false)
            .default_width(width)
            .child(&content)
            .build();
        // No title bar: an empty titlebar widget keeps the client-side
        // frame (rounded corners, shadow) without the header.
        window.set_titlebar(Some(&no_titlebar()));
        window.add_css_class("nnw-sheet");
        crate::ui::close_on_escape(&window);

        Self {
            window,
            grid,
            rows: Cell::new(0),
            footer,
            buttons,
        }
    }

    /// The sheet's window, to close it or hand to code that wants one.
    pub fn window(&self) -> &gtk::Window {
        &self.window
    }

    /// One row: `label` ("URL:") right-aligned beside `field`, which takes
    /// the rest of the width. A tall field (the URL box) keeps its label
    /// at the top, where the xib pins it; the others sit on the field's
    /// baseline.
    pub fn add_row(&self, label: &str, field: &impl IsA<gtk::Widget>) {
        let row = self.rows.get();
        let text = gtk::Label::builder()
            .label(label)
            .xalign(1.0)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Baseline)
            .build();
        text.add_css_class("nnw-sheet-label");
        let field = field.as_ref();
        field.set_hexpand(true);
        if field.has_css_class("nnw-sheet-textbox") {
            text.set_valign(gtk::Align::Start);
            text.set_margin_top(4);
        } else {
            field.set_valign(gtk::Align::Baseline);
        }
        self.grid.attach(&text, 0, row, 1, 1);
        self.grid.attach(field, 1, row, 1, 1);
        self.rows.set(row + 1);
    }

    /// A line of text across the whole width ("Rename “X” to:"), regular
    /// weight, as RenameSheet.xib sets it over its field.
    pub fn add_prompt(&self, text: &str) {
        let row = self.rows.get();
        let label = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .wrap(true)
            .build();
        label.add_css_class("nnw-sheet-prompt");
        self.grid.attach(&label, 0, row, 2, 1);
        self.rows.set(row + 1);
    }

    /// A field across the whole width, under a prompt.
    pub fn add_wide(&self, field: &impl IsA<gtk::Widget>) {
        let row = self.rows.get();
        field.as_ref().set_hexpand(true);
        self.grid.attach(field, 0, row, 2, 1);
        self.rows.set(row + 1);
    }

    /// A line of progress or error text at the bottom left, beside the
    /// buttons (where NetNewsWire puts a progress panel or an alert).
    pub fn set_status(&self, status: &gtk::Label) {
        status.set_hexpand(true);
        status.set_xalign(0.0);
        status.set_valign(gtk::Align::Center);
        status.set_wrap(true);
        status.remove_css_class("caption");
        status.add_css_class("nnw-sheet-status");
        self.footer.prepend(status);
    }

    /// Cancel, which closes the sheet (as Escape does).
    pub fn add_cancel(&self) -> gtk::Button {
        let cancel = gtk::Button::with_label("Cancel");
        let window = self.window.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        });
        self.buttons.append(&cancel);
        cancel
    }

    /// The default button (blue; Return presses it from any field that
    /// activates the default).
    pub fn add_default(&self, button: &gtk::Button) {
        button.add_css_class("suggested-action");
        self.buttons.append(button);
        self.window.set_default_widget(Some(button));
    }

    pub fn present(&self) {
        self.window.present();
    }
}

/// An empty title bar: it keeps GTK's client-side frame (rounded
/// corners, the shadow) and takes no height (`nnw.css`).
pub(crate) fn no_titlebar() -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    bar.add_css_class("nnw-no-titlebar");
    bar
}

/// NetNewsWire's tall URL box: a bezeled text view that wraps a long
/// address over several lines. It writes every change into `entry`, the
/// dialog's own (hidden) field, so the dialog's logic reads and watches
/// that as before; Return in the box activates `entry`.
pub fn url_box(entry: &gtk::Entry) -> gtk::Widget {
    let buffer = gtk::TextBuffer::new(None);
    buffer.set_text(&entry.text());
    let view = gtk::TextView::builder()
        .buffer(&buffer)
        .wrap_mode(gtk::WrapMode::Char)
        .accepts_tab(false)
        .left_margin(4)
        .right_margin(4)
        .top_margin(3)
        .bottom_margin(3)
        .build();
    view.add_css_class("nnw-sheet-textview");
    {
        let entry = entry.clone();
        buffer.connect_changed(move |buffer| {
            let (start, end) = buffer.bounds();
            // No newlines in a URL: a paste with one keeps the first line.
            let text = buffer.text(&start, &end, false);
            let line = text.lines().next().unwrap_or_default().to_owned();
            if line != text.as_str() {
                buffer.set_text(&line);
                return;
            }
            if entry.text() != line {
                entry.set_text(&line);
            }
        });
    }
    let keys = gtk::EventControllerKey::new();
    {
        let entry = entry.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if matches!(
                key,
                gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter | gtk::gdk::Key::ISO_Enter
            ) {
                entry.emit_activate();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
    }
    view.add_controller(keys);

    let frame = gtk::ScrolledWindow::builder()
        .child(&view)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .min_content_height(73)
        .build();
    frame.add_css_class("nnw-sheet-textbox");
    // The box takes the focus when the sheet opens, with the address
    // selected, as AppKit makes the first field first responder.
    {
        let view = view.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(view) = view.upgrade() {
                view.grab_focus();
                let buffer = view.buffer();
                let (start, end) = buffer.bounds();
                buffer.select_range(&start, &end);
            }
        });
    }
    frame.upcast()
}

/// Show `drop_down`'s choices as NetNewsWire's folder pop-up lists them:
/// the account at the top, its folders indented under it. `labels` are
/// the display strings, index for index with the drop-down's own model,
/// whose first entry stands for the account's top level. Only the text
/// changes; the selected index means what it meant.
pub fn folder_popup(drop_down: &gtk::DropDown, labels: &[&str]) {
    style_popup(drop_down, labels, true);
}

/// Give `drop_down` an AppKit pop-up menu's list: the check before the
/// chosen item, and (with `indent`) every item after the first indented
/// one level under it.
fn style_popup(drop_down: &gtk::DropDown, labels: &[&str], indent: bool) {
    let selected = drop_down.selected();
    drop_down.set_model(Some(&gtk::StringList::new(labels)));
    drop_down.set_selected(selected);
    drop_down.add_css_class("nnw-popup");
    let list = gtk::SignalListItemFactory::new();
    // Each row: a check column (the chosen item's check, on the left as
    // in an AppKit pop-up menu), then the name.
    list.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("ListItem");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let check = gtk::Image::from_icon_name("object-select-symbolic");
        check.set_pixel_size(12);
        check.add_css_class("nnw-popup-check");
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        row.append(&check);
        row.append(&label);
        item.set_child(Some(&row));
        item.bind_property("selected", &check, "opacity")
            .transform_to(|_, selected: bool| Some(if selected { 1.0f64 } else { 0.0 }))
            .sync_create()
            .build();
    });
    list.connect_bind(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("ListItem");
        let (Some(row), Some(text)) = (
            item.child().and_downcast::<gtk::Box>(),
            item.item().and_downcast::<gtk::StringObject>(),
        ) else {
            return;
        };
        let Some(label) = row.last_child().and_downcast::<gtk::Label>() else {
            return;
        };
        label.set_text(&text.string());
        // FolderTreeMenu indents each folder one level under its account.
        label.set_margin_start(if indent && item.position() > 0 { 14 } else { 0 });
    });
    drop_down.set_list_factory(Some(&list));
}

/// A plain pop-up button for a fixed list (the Add Folder sheet's
/// Account, the Settings window's choices): no indentation.
pub fn popup(labels: &[&str]) -> gtk::DropDown {
    let drop_down = gtk::DropDown::from_strings(labels);
    style_popup(&drop_down, labels, false);
    drop_down
}

/// The text field style of a sheet: a bezeled box with an optional
/// placeholder ("Optional").
pub fn style_field(entry: &gtk::Entry, placeholder: Option<&str>) {
    entry.add_css_class("nnw-sheet-field");
    entry.set_placeholder_text(placeholder);
    entry.set_activates_default(true);
}

/// The Add Feed sheet (`AddFeedSheet.xib`, 480pt wide): URL, Name and
/// Folder, then Cancel and Add. Takes the Add Feed dialog's own widgets
/// (out of the rows they were built in) and returns the window.
pub fn add_feed(
    parent: &crate::ui::window::ViaductWindow,
    url_entry: &gtk::Entry,
    name_entry: &gtk::Entry,
    folder: &gtk::DropDown,
    folder_names: &[String],
    status: &gtk::Label,
    add: &gtk::Button,
) -> gtk::Window {
    use super::toolbar::detach;
    for widget in [
        url_entry.upcast_ref::<gtk::Widget>(),
        name_entry.upcast_ref(),
        folder.upcast_ref(),
        status.upcast_ref(),
    ] {
        detach(widget);
    }
    let sheet = Sheet::new(parent, "Add Feed", 480);

    // The dialog keeps reading the (unshown) entry; the box feeds it.
    sheet.add_row("URL:", &url_box(url_entry));
    style_field(name_entry, Some("Optional"));
    sheet.add_row("Name:", name_entry);

    let account = super::sidebar::account_name(&parent.account());
    let mut labels = vec![account];
    labels.extend(folder_names.iter().map(String::as_str));
    folder_popup(folder, &labels);
    sheet.add_row("Folder:", folder);

    sheet.set_status(status);
    sheet.add_cancel();
    sheet.add_default(add);
    sheet.window().clone()
}

/// The Add Folder sheet (`AddFolderSheet.xib`, 480pt): Folder Name and
/// Account, then Cancel and Add Folder, which stays dim until there is a
/// name. `create` gets the name.
pub fn add_folder(parent: &crate::ui::window::ViaductWindow, create: impl Fn(String) + 'static) {
    let sheet = Sheet::new(parent, "Add Folder", 480);
    let name = gtk::Entry::new();
    style_field(&name, None);
    sheet.add_row("Folder Name:", &name);
    // Viaduct shows one account at a time, so the pop-up lists just it.
    let account = popup(&[super::sidebar::account_name(&parent.account())]);
    sheet.add_row("Account:", &account);

    sheet.add_cancel();
    let add = gtk::Button::with_label("Add Folder");
    add.set_sensitive(false);
    sheet.add_default(&add);
    {
        let add = add.clone();
        name.connect_changed(move |entry| add.set_sensitive(!entry.text().trim().is_empty()));
    }
    let window = sheet.window().downgrade();
    {
        let name = name.clone();
        add.connect_clicked(move |_| {
            let text = name.text().trim().to_owned();
            if text.is_empty() {
                return;
            }
            create(text);
            if let Some(window) = window.upgrade() {
                window.close();
            }
        });
    }
    sheet.present();
    name.grab_focus();
}

/// The Rename sheet (`RenameSheet.xib`, 424pt): "Rename “X” to:" over a
/// field holding the current name, then Cancel and Rename, which stays dim
/// until the name changes. (Viaduct lets an empty name stand: it brings
/// back the feed's own title.) `rename` gets the new name.
pub fn rename(
    parent: &crate::ui::window::ViaductWindow,
    current: &str,
    rename: impl Fn(String) + 'static,
) {
    let sheet = Sheet::new(parent, "Rename", 424);
    sheet.add_prompt(&format!("Rename “{current}” to:"));
    let name = gtk::Entry::new();
    style_field(&name, None);
    name.set_text(current);
    sheet.add_wide(&name);

    sheet.add_cancel();
    let button = gtk::Button::with_label("Rename");
    button.set_sensitive(false);
    sheet.add_default(&button);
    {
        let button = button.clone();
        let current = current.to_owned();
        name.connect_changed(move |entry| button.set_sensitive(entry.text() != current));
    }
    let window = sheet.window().downgrade();
    {
        let name = name.clone();
        button.connect_clicked(move |_| {
            rename(name.text().to_string());
            if let Some(window) = window.upgrade() {
                window.close();
            }
        });
    }
    sheet.present();
    name.grab_focus();
    name.select_region(0, -1);
}
