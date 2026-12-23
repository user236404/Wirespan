// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! NetNewsWire's Settings window (`PreferencesWindowController.swift` and
//! the pane xibs): a toolbar of tabs with a glyph over each name, the
//! chosen one lit, and under it one pane of controls. Each pane is a
//! column of right-aligned labels ending in a colon ("Unread Counts:"),
//! with pop-up buttons, checkboxes and radio buttons beside them and
//! small gray help text under some. The window takes the pane's name as
//! its title.
//!
//! Wirespan's settings are grouped the way NetNewsWire groups its own:
//! General (unread counts, refreshing, notifications, videos), Accounts
//! (the account and its sign-out, adding another), Appearance
//! (the style, light or dark, the article theme, and this look's window
//! buttons, sidebar glow and glass), Timeline (thumbnails, sort order,
//! read articles) and Advanced (font overrides). Every control writes the
//! same GSettings key the Wirespan layout's Preferences writes, and follows
//! changes made elsewhere.

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};

use super::icons;
use super::keys as nnw_keys;
use crate::preferences::keys;
use crate::ui::preferences_dialog as dialog;
use crate::ui::window::WirespanWindow;

/// The pane's width and margins, in points. NetNewsWire's panes are 515pt
/// wide at the least; Wirespan's longest labels and help text want a little
/// more.
const PANE_WIDTH: i32 = 540;
const MARGIN: i32 = 20;
/// The labels' column: right-aligned, ending where the controls begin.
const LABEL_COLUMN: i32 = 170;
const LABEL_GAP: i32 = 8;
/// Between one labeled row and the next, and between a group of rows and
/// the next group.
const ROW_GAP: i32 = 10;
const GROUP_GAP: i32 = 22;
/// Between a control and the one under it in the same row (a checkbox
/// under a pop-up), and above a row's help text.
const STACK_GAP: i32 = 6;
const HELP_GAP: i32 = 3;

/// The tabs, in NetNewsWire's order.
const TABS: &[Tab] = &[
    Tab {
        name: "general",
        title: "General",
        icon: icons::SETTINGS_GENERAL,
        build: general,
    },
    Tab {
        name: "accounts",
        title: "Accounts",
        icon: icons::SETTINGS_ACCOUNTS,
        build: super::accounts::pane,
    },
    Tab {
        name: "appearance",
        title: "Appearance",
        icon: icons::SETTINGS_APPEARANCE,
        build: appearance,
    },
    Tab {
        name: "timeline",
        title: "Timeline",
        icon: icons::SETTINGS_TIMELINE,
        build: timeline,
    },
    Tab {
        name: "advanced",
        title: "Advanced",
        icon: icons::SETTINGS_ADVANCED,
        build: advanced,
    },
];

struct Tab {
    name: &'static str,
    title: &'static str,
    icon: &'static str,
    build: fn(&gio::Settings, &WirespanWindow) -> gtk::Widget,
}

thread_local! {
    /// The open Settings window, so a second Preferences brings it forward
    /// instead of opening another, as on macOS.
    static OPEN: RefCell<glib::WeakRef<gtk::Window>> = RefCell::new(glib::WeakRef::new());
    /// The tab last shown, which the window opens on next time.
    static LAST_TAB: Cell<usize> = const { Cell::new(0) };
}

/// Open the Settings window, or bring it forward. It is a window of its
/// own, as NetNewsWire's is, not one kept over `parent`: so it can be
/// minimized (GTK offers minimize only to windows without a parent).
pub fn present(parent: &WirespanWindow, settings: &gio::Settings) {
    if let Some(window) = OPEN.with(|open| open.borrow().upgrade()) {
        window.present();
        return;
    }
    let window = build(parent, settings);
    OPEN.with(|open| open.borrow().set(Some(&window)));
    window.present();
}

fn build(parent: &WirespanWindow, settings: &gio::Settings) -> gtk::Window {
    let window = gtk::Window::builder().resizable(false).build();
    window.add_css_class("nnw-settings");

    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(150)
        .hhomogeneous(true)
        .vhomogeneous(false)
        .interpolate_size(true)
        .width_request(PANE_WIDTH)
        .build();
    for tab in TABS {
        let pane = any_height(&(tab.build)(settings, parent));
        stack.add_named(&pane, Some(tab.name));
    }

    let title = gtk::Label::new(None);
    let tabs = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(2)
        .halign(gtk::Align::Center)
        .build();
    tabs.add_css_class("nnw-settings-tabs");
    let mut first: Option<gtk::ToggleButton> = None;
    let mut buttons = Vec::new();
    for (index, tab) in TABS.iter().enumerate() {
        let button = tab_button(tab);
        if let Some(first) = &first {
            button.set_group(Some(first));
        } else {
            first = Some(button.clone());
        }
        let stack = stack.downgrade();
        let title = title.downgrade();
        let window_ref = window.downgrade();
        button.connect_toggled(move |button| {
            if !button.is_active() {
                return;
            }
            let (Some(stack), Some(title), Some(window)) =
                (stack.upgrade(), title.upgrade(), window_ref.upgrade())
            else {
                return;
            };
            stack.set_visible_child_name(TABS[index].name);
            title.set_text(TABS[index].title);
            window.set_title(Some(TABS[index].title));
            LAST_TAB.with(|last| last.set(index));
        });
        tabs.append(&button);
        buttons.push(button);
    }

    let header = gtk::Box::new(gtk::Orientation::Vertical, 0);
    header.append(&super::glass::glass_bar(&title));
    header.append(&tabs);
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&header));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&handle);
    content.append(&stack);
    super::glass::glass_window(&window, &content);
    crate::ui::close_on_escape(&window);
    #[cfg(windows)]
    {
        crate::win32::follow_content(&window);
        crate::win32::open_over(&window, parent);
    }

    // Open on the tab shown last; without a transition, so the window
    // starts at that pane's size.
    let start = LAST_TAB.with(Cell::get).min(TABS.len() - 1);
    stack.set_transition_type(gtk::StackTransitionType::None);
    buttons[start].set_active(true);
    buttons[start].emit_by_name::<()>("toggled", &[]);
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    window
}

/// `pane`, allowed to be shorter than it needs. From one tab to the next
/// the window passes every height between the two panes', and GTK warns
/// about a widget it measures at less than its minimum. A scroller has no
/// minimum; this one shows no bar, and the window always ends at the
/// pane's full height.
fn any_height(pane: &gtk::Widget) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(pane)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::External)
        .propagate_natural_height(true)
        .focusable(false)
        .build()
}

/// A toolbar tab: its glyph over its name, lit while chosen.
fn tab_button(tab: &Tab) -> gtk::ToggleButton {
    let glyph = gtk::Image::from_icon_name(tab.icon);
    glyph.set_pixel_size(22);
    let name = gtk::Label::new(Some(tab.title));
    let face = gtk::Box::new(gtk::Orientation::Vertical, 3);
    face.append(&glyph);
    face.append(&name);
    let button = gtk::ToggleButton::builder().child(&face).build();
    button.add_css_class("nnw-settings-tab");
    button.update_property(&[gtk::accessible::Property::Label(tab.title)]);
    button
}

// ---- Panes ------------------------------------------------------------

fn general(settings: &gio::Settings, parent: &WirespanWindow) -> gtk::Widget {
    let pane = Pane::new();
    pane.row(
        "Unread Counts:",
        &radios(
            settings,
            keys::UNREAD_COUNT_DISPLAY,
            &[("count", "Show"), ("dot", "Show dot"), ("hidden", "Hide")],
        ),
    );
    pane.row(
        "App Icon:",
        &check(
            settings,
            keys::ICON_UNREAD_BADGE,
            "Show the number of unread articles",
        ),
    );
    pane.help("In docks and taskbars that can.");

    pane.group();
    pane.row("Refresh Feeds:", &refresh_popup(settings));
    pane.more(&check(
        settings,
        keys::REFRESH_ON_STARTUP,
        "Refresh when Wirespan opens",
    ));
    pane.more(&check(
        settings,
        keys::RUN_IN_BACKGROUND,
        "Keep refreshing after the window is closed",
    ));
    pane.help(if cfg!(windows) {
        "Wirespan keeps running without its window, as an icon in the notification area."
    } else {
        "Wirespan keeps running without its window. The desktop asks for permission the \
         first time."
    });
    let watch = dialog::watch_background_permission(settings, parent);
    pane.disconnect_on_destroy(settings, watch);

    pane.group();
    pane.row(
        "Keep articles for:",
        &days_field(settings, keys::RETENTION_DAYS),
    );
    pane.help("Older articles are removed from the database. Starred articles are kept.");

    pane.group();
    pane.row(
        "Notifications:",
        &check(
            settings,
            keys::NOTIFICATIONS_ON_REFRESH,
            "Notify about new articles",
        ),
    );
    pane.help("Choose the feeds with Notify About New Articles in each feed's menu.");

    pane.group();
    pane.row(
        "Videos:",
        &mapped_popup(
            settings,
            keys::VIDEO_PLAYBACK_MODE,
            &[
                "Play in Wirespan",
                "Open in the default app",
                "Don’t show a play button",
            ],
            dialog::video_mode_nick_to_index,
            dialog::video_mode_index_to_nick,
        ),
    );
    pane.help("For videos in articles.");
    pane.widget()
}

fn appearance(settings: &gio::Settings, _parent: &WirespanWindow) -> gtk::Widget {
    let pane = Pane::new();
    pane.row(
        "Appearance:",
        &mapped_popup(
            settings,
            keys::COLOR_SCHEME,
            &["System", "Light", "Dark"],
            dialog::nick_to_index,
            dialog::index_to_nick,
        ),
    );
    let themes = dialog::theme_labels();
    let themes: Vec<&str> = themes.iter().map(String::as_str).collect();
    pane.row(
        "Article Theme:",
        &mapped_popup(
            settings,
            keys::ARTICLE_THEME,
            &themes,
            dialog::theme_nick_to_index,
            dialog::theme_index_to_nick,
        ),
    );

    pane.group();
    pane.row(
        "Window Buttons:",
        &enum_popup(
            settings,
            nnw_keys::WINDOW_BUTTONS,
            super::prefs::WINDOW_BUTTONS,
        ),
    );
    pane.row(
        "Corners:",
        &check(
            settings,
            nnw_keys::ROUNDED_CORNERS,
            "Round windows, sheets and menus",
        ),
    );
    pane.row(
        "Sidebar:",
        &check(
            settings,
            nnw_keys::SIDEBAR_GLOW,
            "Glow with the timeline’s colors",
        ),
    );
    pane.row(
        "Glass:",
        &check(
            settings,
            nnw_keys::GLASS,
            "Let the wallpaper’s light through",
        ),
    );
    if super::gpu::turned_off_for_software(settings) {
        pane.help(
            "This and the glow started off because this computer draws \
             without a graphics card, where they slow scrolling.",
        );
    }
    let pictures = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    pictures.set_halign(gtk::Align::Start);
    pane.more(&pictures);
    let status = pane.help("");
    super::glass::wallpaper_picker(settings, &pictures, &status);
    pane.more(&check(
        settings,
        nnw_keys::SEE_THROUGH_TOOLBARS,
        "Show what scrolls under the toolbars",
    ));
    pane.widget()
}

fn timeline(settings: &gio::Settings, _parent: &WirespanWindow) -> gtk::Widget {
    let pane = Pane::new();
    pane.row(
        "Thumbnails:",
        &enum_popup(
            settings,
            nnw_keys::TIMELINE_THUMBNAILS,
            super::prefs::THUMBNAILS,
        ),
    );
    pane.help("Small sits at the right of the text; large goes under it.");
    pane.row(
        "Sort Order:",
        &enum_popup(
            settings,
            keys::TIMELINE_SORT_ORDER,
            &[
                ("newest-first", "Newest first"),
                ("oldest-first", "Oldest first"),
                ("title-ascending", "Title, A to Z"),
                ("title-descending", "Title, Z to A"),
            ],
        ),
    );
    pane.row(
        "Read Articles:",
        &check(
            settings,
            keys::TIMELINE_SHOW_READ,
            "Show read articles in feeds and folders",
        ),
    );
    pane.help("Smart feeds keep their own rules.");
    pane.widget()
}

fn advanced(settings: &gio::Settings, _parent: &WirespanWindow) -> gtk::Widget {
    let pane = Pane::new();
    pane.row("App Font:", &font_field(settings, keys::FONT_UI));
    pane.row("Reading Font:", &font_field(settings, keys::FONT_SERIF));
    pane.row("Code Font:", &font_field(settings, keys::FONT_MONOSPACE));
    pane.help(
        "Type a font family exactly as installed, such as Atkinson Hyperlegible. Leave a \
         field empty for the default.",
    );
    pane.widget()
}

// ---- Layout -----------------------------------------------------------

/// One pane under construction: rows of a label and its controls.
pub(crate) struct Pane {
    grid: gtk::Grid,
    rows: Cell<i32>,
    /// The space above the next labeled row.
    gap: Cell<i32>,
    /// The labels' column width, or -1 to fit the longest label.
    label_width: i32,
}

impl Pane {
    /// A Settings pane: margins all round and a fixed labels' column, so
    /// the panes line up as the tabs change.
    pub(crate) fn new() -> Self {
        let pane = Self::form();
        pane.grid.set_margin_top(MARGIN);
        pane.grid.set_margin_bottom(MARGIN + 4);
        pane.grid.set_margin_start(MARGIN);
        pane.grid.set_margin_end(MARGIN);
        Self {
            label_width: LABEL_COLUMN,
            ..pane
        }
    }

    /// A form inside another window's content: no margins of its own,
    /// and the labels' column as wide as its longest label (the account
    /// sheets' layout).
    pub(crate) fn form() -> Self {
        let grid = gtk::Grid::builder().column_spacing(LABEL_GAP).build();
        grid.add_css_class("nnw-settings-pane");
        Self {
            grid,
            rows: Cell::new(0),
            gap: Cell::new(0),
            label_width: -1,
        }
    }

    /// A row: `label` ("Browser:") right-aligned in the labels' column,
    /// `control` beside it on the same baseline.
    pub(crate) fn row(&self, label: &str, control: &impl IsA<gtk::Widget>) {
        let row = self.rows.get();
        let text = gtk::Label::builder()
            .label(label)
            .xalign(1.0)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Baseline)
            .width_request(self.label_width)
            .build();
        text.add_css_class("nnw-settings-label");
        let control = control.as_ref();
        if control.is::<gtk::Entry>() || control.is::<gtk::PasswordEntry>() {
            // Text fields take the column's width.
            control.set_halign(gtk::Align::Fill);
            control.set_hexpand(true);
        } else {
            control.set_halign(gtk::Align::Start);
        }
        if control
            .downcast_ref::<gtk::Box>()
            .is_some_and(|b| b.orientation() == gtk::Orientation::Vertical)
        {
            // A column of radio buttons: the label sits on the first.
            control.set_valign(gtk::Align::Start);
            text.set_valign(gtk::Align::Start);
            text.set_margin_top(1);
        } else {
            control.set_valign(gtk::Align::Baseline);
        }
        let gap = if row == 0 {
            0
        } else {
            self.gap.get().max(ROW_GAP)
        };
        text.set_margin_top(text.margin_top() + gap);
        control.set_margin_top(gap);
        self.grid.attach(&text, 0, row, 1, 1);
        self.grid.attach(control, 1, row, 1, 1);
        self.rows.set(row + 1);
        self.gap.set(ROW_GAP);
    }

    /// Another control under the last, in the controls' column.
    pub(crate) fn more(&self, control: &impl IsA<gtk::Widget>) {
        let row = self.rows.get();
        let control = control.as_ref();
        control.set_halign(gtk::Align::Start);
        control.set_margin_top(STACK_GAP);
        self.grid.attach(control, 1, row, 1, 1);
        self.rows.set(row + 1);
    }

    /// Small gray text under the last control, wrapped to the column.
    /// Returns the label, for text that changes.
    pub(crate) fn help(&self, text: &str) -> gtk::Label {
        let row = self.rows.get();
        let label = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .wrap(true)
            .max_width_chars(44)
            .width_chars(if self.label_width > 0 { 44 } else { -1 })
            .margin_top(HELP_GAP)
            .build();
        label.add_css_class("nnw-settings-help");
        // A checkbox's help lines up with its title, past the box.
        let after_check = self
            .grid
            .child_at(1, row - 1)
            .is_some_and(|w| w.is::<gtk::CheckButton>());
        if after_check {
            label.set_margin_start(22);
        }
        self.grid.attach(&label, 1, row, 1, 1);
        self.rows.set(row + 1);
        label
    }

    /// Start a new group of rows, with more space above it.
    pub(crate) fn group(&self) {
        self.gap.set(GROUP_GAP);
    }

    /// Drop a settings handler the pane made when the pane goes.
    fn disconnect_on_destroy(&self, settings: &gio::Settings, id: glib::SignalHandlerId) {
        let settings = settings.clone();
        let id = Cell::new(Some(id));
        self.grid.connect_destroy(move |_| {
            if let Some(id) = id.take() {
                settings.disconnect(id);
            }
        });
    }

    pub(crate) fn widget(&self) -> gtk::Widget {
        self.grid.clone().upcast()
    }

    /// How many rows the pane has.
    pub(crate) fn len(&self) -> i32 {
        self.rows.get()
    }
}

// ---- Controls ---------------------------------------------------------

/// Run `f` whenever `key` changes, for as long as `widget` lives.
fn follow(
    settings: &gio::Settings,
    key: &str,
    widget: &impl IsA<gtk::Widget>,
    f: impl Fn(&gio::Settings) + 'static,
) {
    let id = settings.connect_changed(Some(key), move |s, _| f(s));
    let settings = settings.clone();
    let id = Cell::new(Some(id));
    widget.as_ref().connect_destroy(move |_| {
        if let Some(id) = id.take() {
            settings.disconnect(id);
        }
    });
}

/// A checkbox bound to a boolean key.
fn check(settings: &gio::Settings, key: &str, label: &str) -> gtk::CheckButton {
    let check = gtk::CheckButton::with_label(label);
    settings.bind(key, &check, "active").build();
    check
}

/// A column of radio buttons over an enum key, one per `(nick, label)`.
fn radios(
    settings: &gio::Settings,
    key: &'static str,
    choices: &'static [(&'static str, &'static str)],
) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, STACK_GAP);
    let mut buttons: Vec<gtk::CheckButton> = Vec::new();
    for (nick, label) in choices {
        let button = gtk::CheckButton::with_label(label);
        if let Some(first) = buttons.first() {
            button.set_group(Some(first));
        }
        let settings = settings.clone();
        button.connect_toggled(move |button| {
            if button.is_active()
                && settings.string(key).as_str() != *nick
                && let Err(e) = settings.set_string(key, nick)
            {
                tracing::warn!(?e, key, "failed to write setting");
            }
        });
        column.append(&button);
        buttons.push(button);
    }
    let weak: Vec<_> = buttons.iter().map(|b| b.downgrade()).collect();
    let sync = move |s: &gio::Settings| {
        let current = s.string(key);
        let index = choices
            .iter()
            .position(|(nick, _)| *nick == current.as_str())
            .unwrap_or(0);
        if let Some(button) = weak.get(index).and_then(|b| b.upgrade()) {
            button.set_active(true);
        }
    };
    sync(settings);
    follow(settings, key, &column, sync);
    column
}

/// A pop-up button over an enum key, one item per `(nick, label)`.
fn enum_popup(
    settings: &gio::Settings,
    key: &'static str,
    choices: &'static [(&'static str, &'static str)],
) -> gtk::DropDown {
    let labels: Vec<&str> = choices.iter().map(|(_, label)| *label).collect();
    mapped_popup(
        settings,
        key,
        &labels,
        move |nick| choices.iter().position(|(n, _)| *n == nick).unwrap_or(0) as u32,
        move |index| choices.get(index as usize).map_or(choices[0].0, |(n, _)| n),
    )
}

/// A pop-up button over a string key, with the dialog's own mapping
/// between a stored nick and the item's index.
fn mapped_popup(
    settings: &gio::Settings,
    key: &'static str,
    labels: &[&str],
    to_index: impl Fn(&str) -> u32 + Clone + 'static,
    to_nick: impl Fn(u32) -> &'static str + 'static,
) -> gtk::DropDown {
    let popup = super::sheet::popup(labels);
    popup.set_selected(to_index(&settings.string(key)));
    {
        let settings = settings.clone();
        popup.connect_selected_notify(move |popup| {
            let nick = to_nick(popup.selected());
            if settings.string(key).as_str() != nick
                && let Err(e) = settings.set_string(key, nick)
            {
                tracing::warn!(?e, key, "failed to write setting");
            }
        });
    }
    let weak = popup.downgrade();
    follow(settings, key, &popup, move |s| {
        if let Some(popup) = weak.upgrade() {
            popup.set_selected(to_index(&s.string(key)));
        }
    });
    popup
}

/// The refresh interval's pop-up, over the integer minutes key, with
/// NetNewsWire's "Manually only" for none.
fn refresh_popup(settings: &gio::Settings) -> gtk::DropDown {
    let labels: Vec<&str> = dialog::REFRESH_INTERVAL_OPTIONS
        .iter()
        .map(|(minutes, label)| {
            if *minutes == 0 {
                "Manually only"
            } else {
                *label
            }
        })
        .collect();
    let popup = super::sheet::popup(&labels);
    let key = keys::REFRESH_INTERVAL_MINUTES;
    popup.set_selected(dialog::refresh_interval_to_index(settings.int(key)));
    {
        let settings = settings.clone();
        popup.connect_selected_notify(move |popup| {
            let minutes = dialog::REFRESH_INTERVAL_OPTIONS
                .get(popup.selected() as usize)
                .map_or(0, |(minutes, _)| *minutes);
            if settings.int(key) != minutes
                && let Err(e) = settings.set_int(key, minutes)
            {
                tracing::warn!(?e, "failed to write refresh-interval-minutes");
            }
        });
    }
    let weak = popup.downgrade();
    follow(settings, key, &popup, move |s| {
        if let Some(popup) = weak.upgrade() {
            popup.set_selected(dialog::refresh_interval_to_index(s.int(key)));
        }
    });
    popup
}

/// A number of days, 1–365, over an integer key (`retention-days`), with
/// "days" after it. Not an NNW setting: NetNewsWire keeps articles by its
/// own fixed rules, Wirespan lets the user choose.
fn days_field(settings: &gio::Settings, key: &'static str) -> gtk::Box {
    let spin = gtk::SpinButton::with_range(1.0, 365.0, 1.0);
    spin.set_value(f64::from(settings.int(key).clamp(1, 365)));
    spin.set_valign(gtk::Align::Baseline);
    let writing = settings.clone();
    spin.connect_value_changed(move |spin| {
        let days = spin.value_as_int();
        if writing.int(key) != days
            && let Err(e) = writing.set_int(key, days)
        {
            tracing::warn!(?e, "failed to write {key}");
        }
    });
    let spin_weak = spin.downgrade();
    follow(settings, key, &spin, move |s| {
        if let Some(spin) = spin_weak.upgrade() {
            let days = f64::from(s.int(key).clamp(1, 365));
            if spin.value() != days {
                spin.set_value(days);
            }
        }
    });
    let field = gtk::Box::new(gtk::Orientation::Horizontal, LABEL_GAP);
    field.append(&spin);
    let unit = gtk::Label::new(Some("days"));
    unit.set_valign(gtk::Align::Baseline);
    field.append(&unit);
    field
}

/// A text field for a font family, bound to its key; empty is the default.
fn font_field(settings: &gio::Settings, key: &str) -> gtk::Entry {
    let entry = gtk::Entry::builder()
        .placeholder_text("Default")
        .width_chars(26)
        .build();
    settings.bind(key, &entry, "text").build();
    entry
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

    #[gtk::test]
    fn a_pane_can_be_shorter_than_it_needs() {
        let pane = Pane::new();
        pane.row("Videos:", &gtk::Label::new(Some("Play in Wirespan")));
        pane.help("For videos in articles. A second sentence wraps this text onto another line.");
        let pane = pane.widget();
        let scroller = any_height(&pane);
        let vertical = gtk::Orientation::Vertical;
        let (needed, natural, _, _) = pane.measure(vertical, PANE_WIDTH);
        assert!(needed > 0);
        let (least, full, _, _) = scroller.measure(vertical, PANE_WIDTH);
        assert_eq!(least, 0, "GTK warns while the window changes height");
        assert_eq!(full, natural, "the window ends at another height");
    }

    #[gtk::test]
    fn radios_write_and_follow_the_setting() {
        let Some(settings) = test_settings() else {
            return;
        };
        let column = radios(
            &settings,
            keys::UNREAD_COUNT_DISPLAY,
            &[("count", "Show"), ("dot", "Show dot"), ("hidden", "Hide")],
        );
        let buttons: Vec<gtk::CheckButton> = {
            let mut list = Vec::new();
            let mut child = column.first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                list.push(widget.downcast::<gtk::CheckButton>().unwrap());
            }
            list
        };
        assert!(buttons[0].is_active(), "starts on the default, Show");

        buttons[1].set_active(true);
        assert_eq!(settings.string(keys::UNREAD_COUNT_DISPLAY), "dot");
        assert!(!buttons[0].is_active());

        settings
            .set_string(keys::UNREAD_COUNT_DISPLAY, "hidden")
            .unwrap();
        assert!(buttons[2].is_active());
    }

    #[gtk::test]
    fn popups_write_and_follow_the_setting() {
        let Some(settings) = test_settings() else {
            return;
        };
        let sort = enum_popup(
            &settings,
            keys::TIMELINE_SORT_ORDER,
            &[
                ("newest-first", "Newest first"),
                ("oldest-first", "Oldest first"),
            ],
        );
        assert_eq!(sort.selected(), 0);
        sort.set_selected(1);
        assert_eq!(settings.string(keys::TIMELINE_SORT_ORDER), "oldest-first");
        settings
            .set_string(keys::TIMELINE_SORT_ORDER, "newest-first")
            .unwrap();
        assert_eq!(sort.selected(), 0);

        let refresh = refresh_popup(&settings);
        refresh.set_selected(0);
        assert_eq!(settings.int(keys::REFRESH_INTERVAL_MINUTES), 0);
        settings
            .set_int(keys::REFRESH_INTERVAL_MINUTES, 60)
            .unwrap();
        assert_eq!(
            dialog::REFRESH_INTERVAL_OPTIONS[refresh.selected() as usize].0,
            60
        );
    }

    #[gtk::test]
    fn days_field_writes_and_follows_the_setting() {
        let Some(settings) = test_settings() else {
            return;
        };
        let field = days_field(&settings, keys::RETENTION_DAYS);
        let spin = field
            .first_child()
            .and_downcast::<gtk::SpinButton>()
            .expect("spin button");
        assert_eq!(spin.value_as_int(), 30);
        spin.set_value(90.0);
        assert_eq!(settings.int(keys::RETENTION_DAYS), 90);
        settings.set_int(keys::RETENTION_DAYS, 7).unwrap();
        assert_eq!(spin.value_as_int(), 7);
    }

    #[gtk::test]
    fn checkboxes_follow_their_keys() {
        let Some(settings) = test_settings() else {
            return;
        };
        let show_read = check(&settings, keys::TIMELINE_SHOW_READ, "Show read");
        assert!(show_read.is_active());
        show_read.set_active(false);
        assert!(!settings.boolean(keys::TIMELINE_SHOW_READ));
    }
}
