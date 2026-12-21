// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! The Keyboard Shortcuts window (Ctrl+?).
//!
//! One page with every shortcut, in two columns of grouped lists, as
//! Tahoe groups a form: a heading over a rounded panel, the action on
//! the left of each row and its keys on the right. Each key is a small
//! key cap; a second way to do the same thing follows a quiet "or".
//! A search field at the top narrows the list as you type.
//!
//! `nnw/dialogs.rs` frames the window on the glass, as it does Settings.

use std::cell::RefCell;

use gtk::prelude::*;
use gtk::{gdk, glib};

/// One row: what it does, and every accelerator that does it, in GTK's
/// accelerator syntax.
struct Entry {
    title: &'static str,
    accels: &'static [&'static str],
}

struct Group {
    title: &'static str,
    entries: &'static [Entry],
}

const fn e(title: &'static str, accels: &'static [&'static str]) -> Entry {
    Entry { title, accels }
}

/// The left column. Keep these in step with `ui/actions.rs`,
/// `ui/nnw_actions.rs` and the window's nav bindings.
const LEFT: &[Group] = &[
    Group {
        title: "Navigate",
        entries: &[
            e("Next Unread", &["n", "plus", "<Ctrl>slash"]),
            e("Previous Unread", &["minus"]),
            e("Move Down", &["Down", "j"]),
            e("Move Up", &["Up"]),
            e("Next Subscription", &["z"]),
            e("Previous Subscription", &["a"]),
            e("Go to Today", &["<Ctrl>1"]),
            e("Go to All Unread", &["<Ctrl>2"]),
            e("Go to Starred", &["<Ctrl>3"]),
            e("Focus Article Pane", &["F6"]),
        ],
    },
    Group {
        title: "Mark",
        entries: &[
            e("Toggle Read", &["r", "u", "<Ctrl><Shift>u"]),
            e("Toggle Starred", &["s", "<Ctrl><Shift>l"]),
            e("Mark Unread and Go to Next Unread", &["m"]),
            e("Mark All as Read", &["k", "<Ctrl>k"]),
            e("Mark All as Read and Go to Next Unread", &["l"]),
            e("Mark Older as Read", &["o"]),
            e("Mark Above as Read", &["<Ctrl><Alt>k"]),
            e("Mark Below as Read", &["<Ctrl><Shift>k"]),
        ],
    },
    Group {
        title: "Timeline",
        entries: &[
            e("Hide Read Articles", &["<Ctrl><Shift>h"]),
            e("Clean Up Articles", &["quotedbl", "<Ctrl>apostrophe"]),
        ],
    },
    Group {
        title: "Find",
        entries: &[
            e("Find in Article", &["<Ctrl>f"]),
            e("Find Next", &["<Ctrl>g"]),
            e("Find Previous", &["<Ctrl><Shift>g"]),
            e("Close Find Bar", &["Escape"]),
            e("Search Articles", &["<Ctrl><Alt>f"]),
        ],
    },
];

/// The right column.
const RIGHT: &[Group] = &[
    Group {
        title: "Article",
        entries: &[
            e("Scroll Down", &["space"]),
            e("Scroll Up", &["<Shift>space"]),
            e("Open in Browser", &["b", "Return"]),
            e("Open Enclosure", &["<Ctrl>Return"]),
            e("Copy Article URL", &["<Ctrl><Shift>c"]),
            e("Toggle Reader View", &["<Ctrl><Shift>r"]),
            e("Print", &["<Ctrl>p"]),
            e("Bigger Text", &["<Ctrl>equal", "<Ctrl>plus"]),
            e("Smaller Text", &["<Ctrl>minus"]),
            e("Actual Text Size", &["<Ctrl>0"]),
            e("Close Article", &["Escape"]),
        ],
    },
    Group {
        title: "Sidebar",
        entries: &[
            e("Show or Hide Sidebar", &["F9"]),
            e("Hide Read Feeds", &["<Ctrl><Shift>f"]),
            e("Collapse Folder", &["comma"]),
            e("Expand Folder", &["period"]),
            e("Collapse All Folders", &["semicolon"]),
            e("Expand All Folders", &["apostrophe"]),
            e("Delete Feed or Folder", &["Delete", "BackSpace"]),
        ],
    },
    Group {
        title: "Application",
        entries: &[
            e("Add Feed", &["<Ctrl>n"]),
            e("New Folder", &["<Ctrl><Shift>n"]),
            e("Refresh Feeds", &["<Ctrl>r"]),
            e("Export Subscriptions", &["<Ctrl><Alt>e"]),
            e("Activity Log", &["<Ctrl>8"]),
            e("Error Log", &["<Ctrl>9"]),
            e("Dinosaurs", &["<Ctrl>6"]),
            e("Settings", &["<Ctrl>comma"]),
            e("Keyboard Shortcuts", &["<Ctrl>question"]),
            e("Close Window", &["<Ctrl>w"]),
            e("Quit", &["<Ctrl>q"]),
        ],
    },
];

const WIDTH: i32 = 860;
const HEIGHT: i32 = 640;

thread_local! {
    static OPEN: RefCell<glib::WeakRef<gtk::Window>> = RefCell::new(glib::WeakRef::new());
}

/// Open the window over `parent`, or bring it forward.
pub fn present(parent: &impl IsA<gtk::Window>) {
    if let Some(window) = OPEN.with(|open| open.borrow().upgrade()) {
        window.present();
        return;
    }
    let window = build(parent.upcast_ref());
    OPEN.with(|open| open.borrow().set(Some(&window)));
    window.present();
}

/// A row and the text it is found by.
struct Row {
    widget: gtk::Box,
    text: String,
}

/// A group's heading, its panel, and its rows.
struct Section {
    heading: gtk::Label,
    panel: gtk::Box,
    rows: Vec<Row>,
}

fn build(parent: &gtk::Window) -> gtk::Window {
    let window = gtk::Window::builder()
        .title("Keyboard Shortcuts")
        .transient_for(parent)
        .modal(true)
        .default_width(WIDTH)
        .default_height(HEIGHT)
        .build();
    window.add_css_class("nnw-shortcuts");
    // A header bar, so `nnw::dialogs` frames the window on the glass.
    window.set_titlebar(Some(&gtk::HeaderBar::new()));

    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search shortcuts")
        .width_chars(28)
        .halign(gtk::Align::Center)
        .build();
    search.add_css_class("nnw-shortcuts-search");

    let mut sections = Vec::new();
    let columns = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(24)
        .homogeneous(true)
        .build();
    columns.add_css_class("nnw-shortcuts-columns");
    for groups in [LEFT, RIGHT] {
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .valign(gtk::Align::Start)
            .build();
        for group in groups {
            let section = build_group(group);
            column.append(&section.heading);
            column.append(&section.panel);
            sections.push(section);
        }
        columns.append(&column);
    }

    let empty = gtk::Label::builder()
        .label("No shortcuts match")
        .vexpand(true)
        .valign(gtk::Align::Center)
        .visible(false)
        .build();
    empty.add_css_class("dim-label");

    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.append(&columns);
    page.append(&empty);
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&page)
        .build();

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&search);
    content.append(&scroller);
    window.set_child(Some(&content));

    // Typing anywhere goes to the search field.
    search.set_key_capture_widget(Some(&window));
    let sections = std::rc::Rc::new(sections);
    filter(&sections, &empty, "");
    search.connect_search_changed(glib::clone!(
        #[strong]
        sections,
        #[weak]
        empty,
        move |search| filter(&sections, &empty, &search.text())
    ));

    // Escape clears the search first, then closes the window.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        window,
        #[weak]
        search,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, state| {
            let ctrl_w = key == gdk::Key::w && state.contains(gdk::ModifierType::CONTROL_MASK);
            if key == gdk::Key::Escape && !search.text().is_empty() {
                search.set_text("");
                glib::Propagation::Stop
            } else if key == gdk::Key::Escape || ctrl_w {
                window.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        }
    ));
    window.add_controller(keys);
    window
}

fn build_group(group: &Group) -> Section {
    let heading = gtk::Label::builder().label(group.title).xalign(0.0).build();
    heading.add_css_class("heading");
    heading.add_css_class("nnw-shortcuts-heading");

    let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
    panel.add_css_class("nnw-shortcuts-group");
    let mut rows = Vec::new();
    for entry in group.entries {
        let row = build_row(entry);
        panel.append(&row);
        let keys: Vec<String> = entry.accels.iter().flat_map(|a| key_caps(a)).collect();
        rows.push(Row {
            widget: row,
            text: format!("{} {} {}", group.title, entry.title, keys.join(" ")).to_lowercase(),
        });
    }
    Section {
        heading,
        panel,
        rows,
    }
}

fn build_row(entry: &Entry) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("nnw-shortcuts-row");
    let title = gtk::Label::builder()
        .label(entry.title)
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .build();
    row.append(&title);

    let keys = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    keys.set_valign(gtk::Align::Center);
    let mut spoken = Vec::new();
    for (i, accel) in entry.accels.iter().enumerate() {
        if i > 0 {
            let or = gtk::Label::new(Some("or"));
            or.add_css_class("nnw-shortcuts-or");
            keys.append(&or);
        }
        let caps = key_caps(accel);
        for cap in &caps {
            let label = gtk::Label::new(Some(cap));
            label.add_css_class("nnw-keycap");
            keys.append(&label);
        }
        spoken.push(caps.join(" "));
    }
    row.append(&keys);
    row.update_property(&[gtk::accessible::Property::Label(&format!(
        "{}: {}",
        entry.title,
        spoken.join(" or ")
    ))]);
    row
}

/// Show only the rows whose action, group or keys hold every word typed.
fn filter(sections: &[Section], empty: &gtk::Label, query: &str) {
    let query = query.to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let mut any = false;
    for section in sections {
        let mut shown = 0;
        for row in &section.rows {
            let visible = words.iter().all(|w| row.text.contains(w));
            row.widget.set_visible(visible);
            shown += usize::from(visible);
        }
        section.heading.set_visible(shown > 0);
        section.panel.set_visible(shown > 0);
        any |= shown > 0;
        // The last visible row has no line under it.
        let mut last = true;
        for row in section.rows.iter().rev() {
            if row.widget.is_visible() {
                if last {
                    row.widget.add_css_class("last");
                    last = false;
                } else {
                    row.widget.remove_css_class("last");
                }
            }
        }
    }
    empty.set_visible(!any);
}

/// The key caps for one accelerator: the modifiers, then the key.
/// Plain string work, so it needs no display (the tests run without one).
fn key_caps(accel: &str) -> Vec<String> {
    let mut rest = accel;
    let (mut ctrl, mut alt, mut shift) = (false, false, false);
    while let Some(after) = rest.strip_prefix('<') {
        let Some((modifier, tail)) = after.split_once('>') else {
            break;
        };
        match modifier {
            "Ctrl" | "Control" | "Primary" => ctrl = true,
            "Alt" => alt = true,
            "Shift" => shift = true,
            _ => {}
        }
        rest = tail;
    }
    let mut caps = Vec::new();
    for (on, name) in [(ctrl, "Ctrl"), (alt, "Alt"), (shift, "Shift")] {
        if on {
            caps.push(name.to_string());
        }
    }
    caps.push(key_name(rest).unwrap_or_else(|| rest.to_string()));
    caps
}

/// What a key's cap says, from its GDK name; `None` for a name this
/// window doesn't know.
fn key_name(name: &str) -> Option<String> {
    let named = match name {
        "space" => "Space",
        "Return" | "KP_Enter" => "Enter",
        "Escape" => "Esc",
        "BackSpace" => "Backspace",
        "Delete" => "Delete",
        "Up" => "↑",
        "Down" => "↓",
        "Left" => "←",
        "Right" => "→",
        "plus" => "+",
        "equal" => "=",
        "minus" => "-",
        "slash" => "/",
        "question" => "?",
        "comma" => ",",
        "period" => ".",
        "semicolon" => ";",
        "apostrophe" => "'",
        "quotedbl" => "\"",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.to_string());
    }
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => Some(c.to_ascii_uppercase().to_string()),
        _ if name.len() <= 3
            && name.starts_with('F')
            && name[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) =>
        {
            Some(name.to_string())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_a_cap() {
        for group in LEFT.iter().chain(RIGHT) {
            for entry in group.entries {
                assert!(!entry.accels.is_empty(), "{} has no keys", entry.title);
                for accel in entry.accels {
                    let key = accel.rsplit('>').next().unwrap_or(accel);
                    assert!(
                        key_name(key).is_some(),
                        "{accel} ({}) has no key cap",
                        entry.title
                    );
                }
            }
        }
    }

    #[test]
    fn key_caps_read_as_printed() {
        assert_eq!(key_caps("<Ctrl><Shift>k"), ["Ctrl", "Shift", "K"]);
        assert_eq!(key_caps("<Ctrl>question"), ["Ctrl", "?"]);
        assert_eq!(key_caps("quotedbl"), ["\""]);
        assert_eq!(key_caps("Down"), ["↓"]);
        assert_eq!(key_caps("F9"), ["F9"]);
        assert_eq!(key_caps("<Shift>space"), ["Shift", "Space"]);
        assert_eq!(key_caps("<Ctrl>equal"), ["Ctrl", "="]);
    }
}
