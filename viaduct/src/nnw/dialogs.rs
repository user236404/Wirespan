// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! Viaduct's other dialogs in this look: every window but the main one
//! takes the sheet's background and AppKit's controls (`nnw.css`,
//! "Sheets and dialogs"), and the confirmations (vir-gtk's `Alert`) take
//! NSAlert's layout on Tahoe: the app's icon on top, a bold message over
//! small text, all centered, and the buttons side by side across the
//! width. The dialogs' own code is untouched; this restyles each window
//! as it appears.
//!
//! The windows with a title bar (Activity Log, New Smart Feed, Welcome,
//! the account windows, About, Keyboard Shortcuts) are framed as the Settings window is: on
//! the window glass, with the round window buttons and the title on the
//! glass across the top. The title bar's own buttons move: Cancel and the
//! default button to the bottom right, as AppKit places them, the rest
//! onto the bar at the right. A list that is only labeled fields becomes
//! NetNewsWire's column of right-aligned labels; other lists keep their
//! rows, grouped as Tahoe groups a form.

use gtk::glib;
use gtk::prelude::*;

/// NSAlert's width on Tahoe, in points.
const ALERT_WIDTH: i32 = 260;
const ALERT_ICON: i32 = 64;
/// An alert with a form in it.
const FORM_WIDTH: i32 = 400;

/// Watch for new windows and restyle each as it is realized. Called once
/// from [`super::install`].
pub fn install() {
    let toplevels = gtk::Window::toplevels();
    toplevels.connect_items_changed(|list, position, _removed, added| {
        for i in position..position + added {
            let Some(window) = list.item(i).and_downcast::<gtk::Window>() else {
                continue;
            };
            if window.is::<crate::ui::window::ViaductWindow>() {
                continue;
            }
            window.add_css_class("nnw-dialog");
            // The child isn't set yet while the window is being built.
            window.connect_realize(|window| {
                if let Some(content) = alert_content(window) {
                    restyle_alert(window, &content);
                } else if framed(window) {
                    frame(window);
                }
            });
        }
    });
}

/// The content box of a vir-gtk `Alert`: a vertical box whose first child
/// is the bold heading and whose last is the row of buttons.
fn alert_content(window: &gtk::Window) -> Option<gtk::Box> {
    let content = window.child().and_downcast::<gtk::Box>()?;
    if content.orientation() != gtk::Orientation::Vertical || window.has_css_class("nnw-alert") {
        return None;
    }
    let first = content.first_child().and_downcast::<gtk::Label>()?;
    let last = content.last_child().and_downcast::<gtk::Box>()?;
    (first.has_css_class("heading")
        && last.orientation() == gtk::Orientation::Horizontal
        && last.first_child().is_some_and(|b| b.is::<gtk::Button>()))
    .then_some(content)
}

fn restyle_alert(window: &gtk::Window, content: &gtk::Box) {
    window.add_css_class("nnw-alert");
    // An alert holding a form (feed settings, a list of switches) takes
    // the room it needs, as an NSAlert with an accessory view widens.
    let has_form = has_descendant::<gtk::ListBox>(content.upcast_ref());
    window.set_default_size(if has_form { FORM_WIDTH } else { ALERT_WIDTH }, -1);
    // No title bar, as on a sheet.
    window.set_titlebar(Some(&super::sheet::no_titlebar()));
    content.set_spacing(8);

    // The app's icon, where it is installed (a build run from the source
    // tree has none, and a missing-image glyph would be worse than none).
    let installed = gtk::IconTheme::for_display(&WidgetExt::display(window))
        .has_icon(crate::preferences::APP_ID);
    if installed {
        let icon = gtk::Image::from_icon_name(crate::preferences::APP_ID);
        icon.set_pixel_size(ALERT_ICON);
        icon.set_margin_bottom(4);
        content.prepend(&icon);
    }

    let mut child = content.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            if !has_form {
                label.set_max_width_chars(30);
            }
            if !label.has_css_class("heading") {
                label.add_css_class("nnw-alert-body");
            }
        }
    }
    if let Some(buttons) = content.last_child().and_downcast::<gtk::Box>() {
        buttons.set_halign(gtk::Align::Fill);
        buttons.set_homogeneous(true);
        buttons.set_margin_top(8);
        let mut button = buttons.first_child();
        while let Some(widget) = button {
            widget.set_hexpand(true);
            button = widget.next_sibling();
        }
    }
    // Focus the default button, as AppKit does (Return presses it).
    let window = window.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(window) = window.upgrade()
            && let Some(default) = window.default_widget()
            && GtkWindowExt::focus(&window).is_none_or(|f| f.is::<gtk::Button>())
        {
            default.grab_focus();
        }
    });
}

/// Whether `window` is one this look frames: a plain window or the About
/// window, with GTK's header bar for its title bar, and not already on
/// the glass (the Settings and video windows, the sheets).
fn framed(window: &gtk::Window) -> bool {
    let plain = window.type_() == gtk::Window::static_type()
        || window.is::<gtk::AboutDialog>()
        || window.is::<gtk::ShortcutsWindow>();
    plain
        && !window.has_css_class("nnw-glass-window")
        && !window.has_css_class("nnw-sheet")
        && window
            .titlebar()
            .is_some_and(|bar| bar.is::<gtk::HeaderBar>())
}

/// What a header bar held: the buttons packed at each end, and its title
/// widget.
struct HeaderParts {
    start: Vec<gtk::Widget>,
    end: Vec<gtk::Widget>,
    title: Option<gtk::Widget>,
}

/// Take a header bar's packed widgets and title widget out of it.
/// `None` when its insides aren't laid out as GTK 4 lays them out (a
/// handle, holding a center box, whose ends are boxes).
fn take_header_parts(header: &gtk::HeaderBar) -> Option<HeaderParts> {
    let center = header
        .first_child()
        .and_downcast::<gtk::WindowHandle>()?
        .child()
        .and_downcast::<gtk::CenterBox>()?;
    let start_box = center.start_widget().and_downcast::<gtk::Box>()?;
    let end_box = center.end_widget().and_downcast::<gtk::Box>()?;
    let packed = |container: &gtk::Box| {
        let mut widgets = Vec::new();
        let mut child = container.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if !widget.is::<gtk::WindowControls>() {
                container.remove(&widget);
                widgets.push(widget);
            }
        }
        widgets
    };
    let start = packed(&start_box);
    let end = packed(&end_box);
    let title = header.title_widget();
    if title.is_some() {
        header.set_title_widget(None::<&gtk::Widget>);
    }
    Some(HeaderParts { start, end, title })
}

/// Cancel, or a default or destructive button: these go to the bottom
/// right.
fn is_footer_button(widget: &gtk::Widget) -> bool {
    let Some(button) = widget.downcast_ref::<gtk::Button>() else {
        return false;
    };
    button.has_css_class("suggested-action")
        || button.has_css_class("destructive-action")
        || button.label().is_some_and(|label| label == "Cancel")
}

/// Put `window` on the glass, with its title (or its header bar's title
/// widget) and window buttons across the top.
fn frame(window: &gtk::Window) {
    let Some(header) = window.titlebar().and_downcast::<gtk::HeaderBar>() else {
        return;
    };
    let Some(child) = window.child() else {
        return;
    };
    let Some(parts) = take_header_parts(&header) else {
        return;
    };
    window.set_child(None::<&gtk::Widget>);

    let title = gtk::Label::new(window.title().as_deref());
    let bar = super::glass::glass_bar(&title);
    if let Some(widget) = &parts.title {
        bar.set_center_widget(Some(widget));
    }
    let (footer, toolbar): (Vec<_>, Vec<_>) = parts
        .start
        .into_iter()
        .chain(parts.end)
        .partition(is_footer_button);
    if !toolbar.is_empty() {
        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        tools.add_css_class("nnw-glass-tools");
        for widget in &toolbar {
            tools.append(widget);
        }
        let end = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        end.append(&tools);
        if let Some(controls) = bar.end_widget() {
            bar.set_end_widget(None::<&gtk::Widget>);
            end.append(&controls);
        }
        bar.set_end_widget(Some(&end));
    }
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&bar));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("nnw-framed");
    content.append(&handle);
    child.set_vexpand(true);
    content.append(&child);
    if !footer.is_empty() {
        // Cancel first, then the default button, at the bottom right.
        let buttons = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .homogeneous(true)
            .halign(gtk::Align::End)
            .build();
        buttons.add_css_class("nnw-framed-footer");
        let mut footer = footer;
        footer.sort_by_key(|w| {
            !w.downcast_ref::<gtk::Button>()
                .is_some_and(|b| b.label().is_some_and(|l| l == "Cancel"))
        });
        for widget in &footer {
            buttons.append(widget);
        }
        content.append(&buttons);
    }
    formify(child.upcast_ref());
    super::glass::glass_window(window, &content);
}

/// Rebuild each list under `root` that is only labeled fields (a title
/// and a text field, pop-up or stepper on each row) as NetNewsWire's
/// column of right-aligned "Label:" captions beside the fields, the
/// rows' subtitles as help text under them.
fn formify(root: &gtk::Widget) {
    let mut lists = Vec::new();
    collect::<gtk::ListBox>(root, &mut lists);
    for list in lists {
        if !list.has_css_class("boxed-list") {
            continue;
        }
        let Some(parent) = list.parent().and_downcast::<gtk::Box>() else {
            continue;
        };
        let Some(rows) = form_rows(&list) else {
            continue;
        };
        let pane = super::settings::Pane::form();
        for row in rows {
            if let Some(container) = row.control.parent().and_downcast::<gtk::Box>() {
                container.remove(&row.control);
            }
            pane.row(&format!("{}:", row.title), &row.control);
            if let Some(help) = row.help {
                pane.help(&help);
            }
        }
        if pane.len() == 0 {
            continue;
        }
        let form = pane.widget();
        parent.insert_child_after(&form, Some(&list));
        parent.remove(&list);
    }
}

/// One labeled field in a list.
struct FormRow {
    title: String,
    help: Option<String>,
    control: gtk::Widget,
}

/// A list's rows as labeled fields, or `None` if any row is something
/// else (a line of data, a button, a switch).
fn form_rows(list: &gtk::ListBox) -> Option<Vec<FormRow>> {
    let mut rows = Vec::new();
    let mut child = list.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        let row = widget.downcast::<gtk::ListBoxRow>().ok()?;
        let content = row.child().and_downcast::<gtk::Box>()?;
        let text = content.first_child().and_downcast::<gtk::Box>()?;
        let control = content.last_child()?;
        let field = control.is::<gtk::Entry>()
            || control.is::<gtk::PasswordEntry>()
            || control.is::<gtk::DropDown>()
            || control.is::<gtk::SpinButton>();
        if !field || control == text.clone().upcast::<gtk::Widget>() {
            return None;
        }
        let mut title = None;
        let mut help = None;
        let mut part = text.first_child();
        while let Some(label) = part {
            part = label.next_sibling();
            let Some(label) = label.downcast_ref::<gtk::Label>() else {
                continue;
            };
            if label.has_css_class("caption") {
                if label.is_visible() && !label.text().is_empty() {
                    help = Some(label.text().to_string());
                }
            } else if title.is_none() {
                title = Some(label.text().to_string());
            }
        }
        rows.push(FormRow {
            title: title?,
            help,
            control,
        });
    }
    (!rows.is_empty()).then_some(rows)
}

/// Every `T` under `widget`, outermost first.
fn collect<T: IsA<gtk::Widget>>(widget: &gtk::Widget, found: &mut Vec<T>) {
    let mut child = widget.first_child();
    while let Some(c) = child {
        child = c.next_sibling();
        match c.clone().downcast::<T>() {
            Ok(t) => found.push(t),
            Err(c) => collect(&c, found),
        }
    }
}

/// Whether `widget` holds a `T` anywhere under it.
fn has_descendant<T: IsA<gtk::Widget>>(widget: &gtk::Widget) -> bool {
    let mut child = widget.first_child();
    while let Some(c) = child {
        if c.is::<T>() || has_descendant::<T>(&c) {
            return true;
        }
        child = c.next_sibling();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::rows;

    fn grids_and_lists(root: &gtk::Widget) -> (Vec<gtk::Grid>, Vec<gtk::ListBox>) {
        let (mut grids, mut lists) = (Vec::new(), Vec::new());
        collect::<gtk::Grid>(root, &mut grids);
        collect::<gtk::ListBox>(root, &mut lists);
        (grids, lists)
    }

    /// A list of labeled fields becomes the label column, its fields
    /// moved across and its subtitles kept as help text.
    #[gtk::test]
    fn a_list_of_fields_becomes_the_label_column() {
        let group = rows::group(Some("Account"), None);
        let (url_row, url) = rows::entry_row(Some("Server URL"), Some("Where it runs"), None, None);
        let (kind_row, _) = rows::combo_row("Kind", None, &["One", "Two"]);
        group.add(&url_row);
        group.add(&kind_row);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(group.widget());

        formify(root.upcast_ref());
        let (grids, lists) = grids_and_lists(root.upcast_ref());
        assert!(lists.is_empty(), "the list is gone");
        let grid = &grids[0];
        let label = grid.child_at(0, 0).and_downcast::<gtk::Label>().unwrap();
        assert_eq!(label.text(), "Server URL:");
        assert_eq!(grid.child_at(1, 0).as_ref(), Some(url.upcast_ref()));
        let help = grid.child_at(1, 1).and_downcast::<gtk::Label>().unwrap();
        assert_eq!(help.text(), "Where it runs");
        let kind = grid.child_at(0, 2).and_downcast::<gtk::Label>().unwrap();
        assert_eq!(kind.text(), "Kind:");
    }

    /// A list of data (a time beside each line) or of buttons keeps its
    /// rows.
    #[gtk::test]
    fn other_lists_keep_their_rows() {
        let group = rows::group(None, None);
        let time = gtk::Label::new(Some("Just now"));
        group.add(&rows::row(
            "https://example.com/feed",
            None,
            Some(time.upcast_ref()),
        ));
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(group.widget());

        formify(root.upcast_ref());
        let (grids, lists) = grids_and_lists(root.upcast_ref());
        assert!(grids.is_empty());
        assert_eq!(lists.len(), 1);
    }

    /// The title bar's buttons come out of GTK's header bar; Cancel and
    /// the default button are the ones bound for the bottom right.
    #[gtk::test]
    fn header_buttons_are_taken_and_sorted() {
        let header = gtk::HeaderBar::new();
        let cancel = gtk::Button::with_label("Cancel");
        let save = gtk::Button::with_label("Save");
        save.add_css_class("suggested-action");
        let clear = gtk::Button::with_label("Clear");
        header.pack_start(&cancel);
        header.pack_end(&save);
        header.pack_end(&clear);

        let parts = take_header_parts(&header).expect("GTK's header layout");
        assert_eq!(parts.start, vec![cancel.clone().upcast::<gtk::Widget>()]);
        assert_eq!(parts.end.len(), 2);
        assert!(cancel.parent().is_none() && save.parent().is_none());
        assert!(is_footer_button(cancel.upcast_ref()));
        assert!(is_footer_button(save.upcast_ref()));
        assert!(!is_footer_button(clear.upcast_ref()));
    }
}
