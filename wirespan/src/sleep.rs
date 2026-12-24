// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Hearing that the computer goes to sleep and that it woke up:
//! NetNewsWire's `NSWorkspace.willSleepNotification` and
//! `didWakeNotification`.

#[cfg(windows)]
#[path = "sleep/windows.rs"]
mod desktop;
#[cfg(not(windows))]
#[path = "sleep/logind.rs"]
mod desktop;

/// Dropping it ends the calls.
pub use desktop::Subscription;

/// Call `heard` with true before the computer sleeps and with false when it
/// has woken up, on the GTK thread. None where nobody tells.
pub use desktop::follow;
