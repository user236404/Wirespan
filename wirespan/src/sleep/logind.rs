// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! logind's `PrepareForSleep` on the system bus. With no system bus (a
//! container, a sandbox without the logind permission) sleep simply isn't
//! followed.

use gtk::gio;

pub type Subscription = gio::SignalSubscription;

pub async fn follow(heard: impl Fn(bool) + 'static) -> Option<Subscription> {
    let bus = match gio::bus_get_future(gio::BusType::System).await {
        Ok(bus) => bus,
        Err(e) => {
            tracing::debug!(?e, "no system bus; sleep and wake aren't followed");
            return None;
        }
    };
    Some(bus.subscribe_to_signal(
        Some("org.freedesktop.login1"),
        Some("org.freedesktop.login1.Manager"),
        Some("PrepareForSleep"),
        Some("/org/freedesktop/login1"),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            if let Some((going_to_sleep,)) = signal.parameters.get::<(bool,)>() {
                heard(going_to_sleep);
            }
        },
    ))
}
