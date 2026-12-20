// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Preferences dialog. Port of NNW's `AppearancePreferencesView` and the
//! "General" tab of NSPreferencesWindow.
//!
//! Phase 20c: a plain modal `gtk::Window` over `ui::rows`, replacing the
//! `AdwPreferencesDialog` / `Page` / `Group` / `ComboRow` / `SwitchRow` /
//! `EntryRow` set. Escape-to-close is explicit (`ui::close_on_escape`);
//! the adw sheet gave it for free.
//!
//! For v0.8.0 we expose color-scheme follow + new-article notifications.
//! Other schema keys (refresh interval, retention days, font overrides) are
//! reserved for future phases that wire them into behavior.

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::preferences::keys;
use crate::ui::rows;
use crate::ui::window::ViaductWindow;

/// Build and present the preferences dialog. When the schema isn't resolvable
/// (no installed schema and no dev `gschemas.compiled`), the dialog renders a
/// single explanatory group instead of husking out five empty ones.
pub fn present(parent: &ViaductWindow) {
    let Some(settings) = crate::preferences::settings() else {
        present_unavailable(parent);
        return;
    };
    // The Settings window, laid out as NetNewsWire's: tabs in the
    // toolbar, a pane of labeled controls each.
    crate::nnw::settings::present(parent, &settings);
}

/// The no-schema path: one honest explanatory page instead of the four empty
/// group husks the old else-branch produced (the Appearance group got a
/// note; the other four rendered headers and descriptions with zero rows,
/// which read as a broken dialog).
fn present_unavailable(parent: &ViaductWindow) {
    let group = rows::group(Some("Preferences unavailable"), None);
    group.add(&rows::row(
        "Settings could not be loaded",
        Some(
            "The GSettings schema isn't installed. If you're running from the source tree, rebuild once (cargo build) so build.rs compiles the schema, then relaunch. This run will use default values for every preference.",
        ),
        None,
    ));

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(24)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .valign(gtk::Align::Start)
        .build();
    content.append(group.widget());

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&content)
        .build();

    let window = gtk::Window::builder()
        .title("Preferences")
        .transient_for(parent)
        .modal(true)
        .default_width(600)
        .default_height(400)
        .child(&scroller)
        .build();
    // The header is the window's titlebar: in the content, GTK drew its
    // own title bar above it as well and the window showed two.
    window.set_titlebar(Some(&gtk::HeaderBar::new()));
    crate::ui::close_on_escape(&window);
    window.present();
}

/// The article theme choices, index for index with
/// [`theme_nick_to_index`]: every theme. "auto", the stored default, is
/// NetNewsWire's Default, as NetNewsWire has no automatic theme.
pub(crate) fn theme_labels() -> Vec<String> {
    use crate::ui::article_renderer::THEMES;
    THEMES.iter().map(|t| t.display_name.to_string()).collect()
}

pub(crate) fn theme_nick_to_index(nick: &str) -> u32 {
    use crate::ui::article_renderer::THEMES;
    let id_form = match nick {
        "auto" | "" => "default".to_owned(),
        nick => nick.replace('-', "_"),
    };
    let position = |id: &str| THEMES.iter().position(|t| t.id == id);
    position(&id_form)
        .or_else(|| position("default"))
        .unwrap_or(0) as u32
}

pub(crate) fn theme_index_to_nick(index: u32) -> &'static str {
    use crate::ui::article_renderer::THEMES;
    // Map the underscore form back to the schema's dash form; Default is
    // stored as "auto", the default.
    match THEMES.get(index as usize).map(|t| t.id) {
        Some("sepia") => "sepia",
        Some("appanoose") => "appanoose",
        Some("biblioteca") => "biblioteca",
        Some("hyperlegible") => "hyperlegible",
        Some("newsfax") => "newsfax",
        Some("promenade") => "promenade",
        Some("tiqoe_dark") => "tiqoe-dark",
        Some("verdana_revival") => "verdana-revival",
        Some("gray") => "gray",
        Some("plum") => "plum",
        _ => "auto",
    }
}

pub(crate) fn video_mode_nick_to_index(nick: &str) -> u32 {
    match nick {
        "external" => 1,
        "disabled" => 2,
        _ => 0,
    }
}

pub(crate) fn video_mode_index_to_nick(index: u32) -> &'static str {
    match index {
        1 => "external",
        2 => "disabled",
        _ => "in-pane",
    }
}

// v2.6.21: free-form font-family entry row. Each of the three
// font-override GSettings (font-ui, font-serif for the reading pane,
// font-monospace) wires through this same helper. The text is bound
// bidirectionally to the GSetting; empty string means "use default",
// which the CSS pipeline in preferences::apply_fonts and
// article_renderer::render_themed reads as "skip the override rule
// entirely". A free-text row rather than gtk::FontDialogButton because
// the font picker yields a full pango::FontDescription (family + size
// + weight + style) and we only persist the family name; round-tripping
// through the picker would be lossy and awkward.
/// Periodic-refresh interval picker. Discrete options map to integer
/// minute values stored in `refresh-interval-minutes` (0 = disabled).
pub(crate) const REFRESH_INTERVAL_OPTIONS: &[(i32, &str)] = &[
    (0, "Never"),
    (15, "Every 15 minutes"),
    (30, "Every 30 minutes"),
    (60, "Every hour"),
    (120, "Every 2 hours"),
    (360, "Every 6 hours"),
    (1440, "Once a day"),
];

/// Ask the desktop for the background grant whenever `run-in-background`
/// turns on, and turn it back off (with a toast on `parent`) if the
/// desktop says no. The caller disconnects the returned handler when its
/// control goes away, or each opening of Preferences would ask again.
pub(crate) fn watch_background_permission(
    settings: &gio::Settings,
    parent: &ViaductWindow,
) -> glib::SignalHandlerId {
    // Fire the portal request when the GSetting flips to true, regardless
    // of whether the change came from this switch or from elsewhere
    // (dconf-editor, another viaduct window). On denial we set the
    // GSetting back to false; the bind syncs the switch off automatically
    // and connect_changed re-fires with `false` (no-op for us).
    settings.connect_changed(
        Some(keys::RUN_IN_BACKGROUND),
        glib::clone!(
            #[weak]
            parent,
            move |s, _| {
                if !s.boolean(keys::RUN_IN_BACKGROUND) {
                    return;
                }
                let settings_for_response = s.clone();
                let (tx, rx) = tokio::sync::oneshot::channel();
                crate::spawn_on_runtime(async move {
                    let result =
                        crate::network::background::request_background_permission().await;
                    let _ = tx.send(result);
                });
                glib::spawn_future_local(glib::clone!(
                    #[weak]
                    parent,
                    async move {
                        let response = rx.await;
                        let granted = matches!(response, Ok(Ok(true)));
                        if granted {
                            return;
                        }
                        if let Err(e) = settings_for_response.set_boolean(
                            keys::RUN_IN_BACKGROUND,
                            false,
                        ) {
                            tracing::warn!(?e, "failed to clear run-in-background after portal denial");
                        }
                        let message = match response {
                            Ok(Ok(false)) => {
                                "Background permission denied. Enable it in your system settings to run viaduct in the background."
                            }
                            _ => {
                                "Could not request background permission. Disabled."
                            }
                        };
                        parent.show_toast_public(message);
                    }
                ));
            }
        ),
    )
}

/// Pick the closest discrete dropdown index for an arbitrary minute
/// value. Values that don't exactly match a preset (e.g. someone set
/// it to `45` via `dconf-editor`) snap to the nearest representable
/// option so the dropdown still shows something coherent.
pub(crate) fn refresh_interval_to_index(minutes: i32) -> u32 {
    if let Some(idx) = REFRESH_INTERVAL_OPTIONS
        .iter()
        .position(|(v, _)| *v == minutes)
    {
        return idx as u32;
    }
    // No exact match — find the option whose value is closest.
    REFRESH_INTERVAL_OPTIONS
        .iter()
        .enumerate()
        .min_by_key(|(_, (v, _))| (v - minutes).abs())
        .map(|(i, _)| i as u32)
        .unwrap_or(0)
}

pub(crate) fn nick_to_index(nick: &str) -> u32 {
    match nick {
        "force-light" => 1,
        "force-dark" => 2,
        _ => 0,
    }
}

pub(crate) fn index_to_nick(index: u32) -> &'static str {
    match index {
        1 => "force-light",
        2 => "force-dark",
        _ => "default",
    }
}
