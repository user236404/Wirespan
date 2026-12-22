// Copyright (c) 2026 Brandon LaRocque
// Copyright (c) 2026 vrnvctss (vir-gtk)
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Light or dark: the desktop's preference, read from the settings portal
//! and followed live, with the user's own choice in Preferences on top.
//!
//! Adapted from vir-gtk 1.5.0's `portal` module, which can only tell GTK
//! through `gtk-application-prefer-dark-theme`. GTK 4.20 replaced that
//! setting and later versions print a warning each time it is set.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_SETTINGS: &str = "org.freedesktop.portal.Settings";
const APPEARANCE: &str = "org.freedesktop.appearance";
const COLOR_SCHEME: &str = "color-scheme";

type Listener = (glib::WeakRef<glib::Object>, Rc<dyn Fn(bool)>);

// Light until the portal answers, and when it has no preference or is
// missing (spec.md §12.3).
static SYSTEM_DARK: AtomicBool = AtomicBool::new(false);
static RESOLVED_DARK: AtomicBool = AtomicBool::new(false);

thread_local! {
    static INITIALIZED: Cell<bool> = const { Cell::new(false) };
    static SETTINGS: RefCell<Option<gio::Settings>> = const { RefCell::new(None) };
    /// Changes the portal has announced. An answer to a read that was sent
    /// before the latest one is out of date.
    static ANNOUNCED: Cell<u64> = const { Cell::new(0) };
    /// Dropping these would end them.
    static SUBSCRIPTIONS: RefCell<Vec<gio::SignalSubscription>> = const { RefCell::new(Vec::new()) };
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(Vec::new()) };
}

/// Whether the desktop prefers dark, whatever the user chose in Preferences.
pub fn system_is_dark() -> bool {
    SYSTEM_DARK.load(Relaxed)
}

/// Whether the app is dark right now.
pub fn is_dark() -> bool {
    RESOLVED_DARK.load(Relaxed)
}

/// Run `f` each time the app turns light or dark, for as long as `owner`
/// is alive.
pub fn connect_dark_changed<F>(owner: &impl IsA<glib::Object>, f: F)
where
    F: Fn(bool) + 'static,
{
    let owner = owner.upcast_ref::<glib::Object>().downgrade();
    LISTENERS.with_borrow_mut(|listeners| listeners.push((owner, Rc::new(f))));
}

/// Start following the desktop and the `color-scheme` key of `settings`.
/// Does not wait for the portal: its answer arrives through the main loop.
pub fn init(settings: Option<gio::Settings>) {
    if INITIALIZED.replace(true) {
        return;
    }
    if let Some(settings) = settings {
        settings.connect_changed(Some(COLOR_SCHEME), |_, _| resolve());
        SETTINGS.set(Some(settings));
    }
    let dark = resolved();
    RESOLVED_DARK.store(dark, Relaxed);
    tell_gtk(dark);

    gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, |bus| {
        let bus = match bus {
            Ok(bus) => bus,
            Err(error) => {
                tracing::warn!(%error, "no session bus, so the app can't follow light and dark");
                return;
            }
        };
        let changed = bus.subscribe_to_signal(
            Some(PORTAL),
            Some(PORTAL_SETTINGS),
            Some("SettingChanged"),
            Some(PORTAL_PATH),
            Some(APPEARANCE),
            gio::DBusSignalFlags::NONE,
            |signal| {
                if let Some(scheme) = announced_scheme(signal.parameters) {
                    ANNOUNCED.set(ANNOUNCED.get() + 1);
                    set_system_scheme(scheme);
                }
            },
        );
        // The portal can start after the app, or restart: ask again then.
        let started = bus.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(PORTAL),
            gio::DBusSignalFlags::NONE,
            glib::clone!(
                #[strong]
                bus,
                move |signal| {
                    if has_new_owner(signal.parameters) {
                        read_system_scheme(&bus);
                    }
                }
            ),
        );
        SUBSCRIPTIONS.set(vec![changed, started]);
        read_system_scheme(&bus);
    });
}

/// The desktop's preference, unless the user forced one. Any other value of
/// the key follows the desktop.
fn resolve_is_dark(choice: Option<&str>, system_dark: bool) -> bool {
    match choice {
        Some("force-light") => false,
        Some("force-dark") => true,
        _ => system_dark,
    }
}

fn resolved() -> bool {
    let choice = SETTINGS.with_borrow(|s| s.as_ref().map(|s| s.string(COLOR_SCHEME)));
    resolve_is_dark(choice.as_deref(), system_is_dark())
}

fn resolve() {
    let dark = resolved();
    if RESOLVED_DARK.swap(dark, Relaxed) != dark {
        tell_gtk(dark);
        broadcast(dark);
    }
}

/// For the parts GTK draws in its own colors, and for the article pane: the
/// themes' `prefers-color-scheme` rules follow what WebKit reads from these
/// settings. The new one is newer than the GTK we build against, so it is
/// looked up by name.
///
/// WebKitGTK reads the new setting from 2.54 on. Before that it knows only
/// the old one, whatever GTK it runs with (Ubuntu 26.04 has GTK 4.22 with
/// WebKitGTK 2.52), and articles stayed white in dark mode. There the old
/// setting is kept in step too, at the price of GTK's warning about it.
pub(crate) fn tell_gtk(dark: bool) {
    let Some(settings) = gtk::Settings::default() else {
        return;
    };
    let name = "gtk-interface-color-scheme";
    let scheme = settings.find_property(name).and_then(|property| {
        glib::EnumClass::with_type(property.value_type())?.to_value_by_nick(if dark {
            "dark"
        } else {
            "light"
        })
    });
    match scheme {
        Some(scheme) => {
            settings.set_property_from_value(name, &scheme);
            if webkit_reads_the_old_setting()
                && settings.is_gtk_application_prefer_dark_theme() != dark
            {
                settings.set_gtk_application_prefer_dark_theme(dark);
            }
        }
        None => settings.set_gtk_application_prefer_dark_theme(dark),
    }
}

fn webkit_reads_the_old_setting() -> bool {
    (
        webkit6::functions::major_version(),
        webkit6::functions::minor_version(),
    ) < (2, 54)
}

/// Listeners run outside the borrow, since they may add listeners.
fn broadcast(dark: bool) {
    let listeners = LISTENERS.with_borrow_mut(|listeners| {
        listeners.retain(|(owner, _)| owner.upgrade().is_some());
        listeners.clone()
    });
    for (owner, f) in listeners {
        if owner.upgrade().is_some() {
            f(dark);
        }
    }
}

/// 1 prefers dark and 2 prefers light. Anything else is no preference.
fn set_system_scheme(scheme: u32) {
    SYSTEM_DARK.store(scheme == 1, Relaxed);
    resolve();
}

fn read_system_scheme(bus: &gio::DBusConnection) {
    let bus = bus.clone();
    let announced = ANNOUNCED.get();
    glib::spawn_future_local(async move {
        // Portals from before `ReadOne` have only `Read`, whose answer is
        // wrapped once more.
        let mut answer = ask(&bus, "ReadOne").await;
        if answer.is_err() {
            answer = ask(&bus, "Read").await;
        }
        match answer.map(|answer| scheme_in(&answer)) {
            Ok(_) if ANNOUNCED.get() != announced => {}
            Ok(Some(scheme)) => set_system_scheme(scheme),
            Ok(None) => tracing::warn!("the settings portal's color scheme isn't a number"),
            Err(error) => {
                tracing::warn!(%error, "the settings portal didn't answer; staying as it is");
            }
        }
    });
}

async fn ask(bus: &gio::DBusConnection, method: &str) -> Result<glib::Variant, glib::Error> {
    bus.call_future(
        Some(PORTAL),
        PORTAL_PATH,
        PORTAL_SETTINGS,
        method,
        Some(&(APPEARANCE, COLOR_SCHEME).to_variant()),
        Some(glib::VariantTy::new("(v)").expect("a valid type")),
        gio::DBusCallFlags::NONE,
        1000,
    )
    .await
}

/// The number in a `ReadOne` answer, or in the further wrapped `Read` one.
fn scheme_in(answer: &glib::Variant) -> Option<u32> {
    number_in(answer.try_child_value(0)?)
}

fn number_in(mut value: glib::Variant) -> Option<u32> {
    while value.type_() == glib::VariantTy::VARIANT {
        value = value.as_variant()?;
    }
    value.get()
}

/// The new color scheme, if that is the setting which changed.
fn announced_scheme(change: &glib::Variant) -> Option<u32> {
    let is = |index, name: &str| {
        change
            .try_child_value(index)
            .is_some_and(|v| v.str() == Some(name))
    };
    if !is(0, APPEARANCE) || !is(1, COLOR_SCHEME) {
        return None;
    }
    number_in(change.try_child_value(2)?)
}

fn has_new_owner(change: &glib::Variant) -> bool {
    change
        .try_child_value(2)
        .is_some_and(|owner| owner.str().is_some_and(|owner| !owner.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_users_choice_beats_the_desktop() {
        for system in [false, true] {
            assert!(!resolve_is_dark(Some("force-light"), system));
            assert!(resolve_is_dark(Some("force-dark"), system));
            assert_eq!(resolve_is_dark(Some("default"), system), system);
            assert_eq!(resolve_is_dark(None, system), system);
        }
    }

    #[test]
    fn portal_messages_are_read_and_malformed_ones_ignored() {
        let message = |text| glib::Variant::parse(None, text).expect("a valid message");
        assert_eq!(scheme_in(&message("(<uint32 1>,)")), Some(1));
        assert_eq!(scheme_in(&message("(<<uint32 1>>,)")), Some(1));
        assert_eq!(scheme_in(&message("(<'dark'>,)")), None);
        assert_eq!(scheme_in(&message("()")), None);

        for (text, scheme) in [
            (
                "('org.freedesktop.appearance', 'color-scheme', <uint32 2>)",
                Some(2),
            ),
            (
                "('org.freedesktop.appearance', 'contrast', <uint32 1>)",
                None,
            ),
            ("('org.example', 'color-scheme', <uint32 1>)", None),
            ("('org.freedesktop.appearance', 'color-scheme')", None),
            ("(1, 2, 3)", None),
            ("()", None),
        ] {
            assert_eq!(announced_scheme(&message(text)), scheme, "{text}");
        }

        assert!(has_new_owner(&message("('the.portal', '', ':1.5')")));
        assert!(!has_new_owner(&message("('the.portal', ':1.5', '')")));
        assert!(!has_new_owner(&message("()")));
    }

    #[test]
    fn a_listener_may_add_listeners_and_goes_with_its_owner() {
        let owner = gio::Cancellable::new();
        let calls = Rc::new(Cell::new(0));
        connect_dark_changed(
            &owner,
            glib::clone!(
                #[strong]
                calls,
                #[weak]
                owner,
                move |_| {
                    calls.set(calls.get() + 1);
                    connect_dark_changed(&owner, |_| {});
                }
            ),
        );
        broadcast(true);
        assert_eq!(calls.get(), 1);
        drop(owner);
        broadcast(false);
        assert_eq!(calls.get(), 1);
        LISTENERS.with_borrow(|listeners| assert!(listeners.is_empty()));
    }

    #[gtk::test]
    fn gtk_is_told_through_the_setting_it_has() {
        let settings = gtk::Settings::default().expect("a display");
        let name = "gtk-interface-color-scheme";
        for dark in [true, false] {
            tell_gtk(dark);
            if settings.find_property(name).is_some() {
                let value = settings.property_value(name);
                let (_, value) = glib::EnumValue::from_value(&value).expect("an enum");
                assert_eq!(value.nick(), if dark { "dark" } else { "light" });
            }
            if settings.find_property(name).is_none() || webkit_reads_the_old_setting() {
                assert_eq!(settings.is_gtk_application_prefer_dark_theme(), dark);
            }
        }
    }
}
