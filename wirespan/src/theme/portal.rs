// Copyright (c) 2026 Brandon LaRocque
// Copyright (c) 2026 vrnvctss (vir-gtk)
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Whether a Linux desktop prefers dark, from the settings portal. Adapted
//! from vir-gtk 1.5.0's `portal` module.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};

use super::scheme::COLOR_SCHEME;

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_SETTINGS: &str = "org.freedesktop.portal.Settings";
const APPEARANCE: &str = "org.freedesktop.appearance";

thread_local! {
    /// Changes the portal has announced. An answer to a read that was sent
    /// before the latest one is out of date.
    static ANNOUNCED: Cell<u64> = const { Cell::new(0) };
    /// Dropping these would end them.
    static SUBSCRIPTIONS: RefCell<Vec<gio::SignalSubscription>> = const { RefCell::new(Vec::new()) };
}

/// Tell `heard` the desktop's color scheme, now and at each change: 1
/// prefers dark and 2 prefers light. Doesn't wait for the portal: its
/// answer arrives through the main loop.
pub(super) fn follow(heard: fn(u32)) {
    gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, move |bus| {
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
            move |signal| {
                if let Some(scheme) = announced_scheme(signal.parameters) {
                    ANNOUNCED.set(ANNOUNCED.get() + 1);
                    heard(scheme);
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
                        read(&bus, heard);
                    }
                }
            ),
        );
        SUBSCRIPTIONS.set(vec![changed, started]);
        read(&bus, heard);
    });
}

fn read(bus: &gio::DBusConnection, heard: fn(u32)) {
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
            Ok(Some(scheme)) => heard(scheme),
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
}
