// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! When a timed refresh may run: NetNewsWire's `AccountRefreshTimer`
//! (suspended on `NSWorkspace.willSleepNotification`, resumed on
//! `didWakeNotification` with a refresh if one fell due meanwhile) and
//! `AccountManager.refreshAll`'s `NetworkMonitor.shared.isConnected`
//! guard.
//!
//! The decisions live here, apart from the GIO wiring (`refresh.rs`),
//! so they can be tested. Only timed refreshes (the startup refresh and
//! the periodic timer) go through the gate; a refresh the user asks for
//! always runs.

use gtk::glib;

/// The state behind the decisions. Times are wall-clock Unix seconds:
/// the monotonic clock GLib's timers use stops while the machine
/// sleeps, so it can't say how long ago the last refresh was after a
/// wake.
#[derive(Debug)]
pub struct RefreshGate {
    /// The network monitor's last word. Assumed connected until it says
    /// otherwise, as NetNewsWire's `NetworkMonitor.isConnected` is.
    online: bool,
    /// Between logind's `PrepareForSleep(true)` and `(false)`.
    sleeping: bool,
    /// A timed refresh was skipped for want of a network; run one when
    /// it comes back.
    skipped_offline: bool,
    /// When the last timed refresh ran (or was due), else launch.
    last_timed: i64,
}

impl Default for RefreshGate {
    fn default() -> Self {
        Self::new(now())
    }
}

/// What to do with a timed refresh that fell due.
#[derive(Debug, PartialEq, Eq)]
pub enum TimedRefresh {
    Run,
    /// Skipped: the machine is going to sleep.
    SkipAsleep,
    /// Skipped: no network. One runs when it comes back.
    SkipOffline,
}

impl RefreshGate {
    pub fn new(launched_at: i64) -> Self {
        Self {
            online: true,
            sleeping: false,
            skipped_offline: false,
            last_timed: launched_at,
        }
    }

    /// A timed refresh fell due at `now`.
    pub fn timed_refresh(&mut self, now: i64) -> TimedRefresh {
        if self.sleeping {
            // NetNewsWire's `timedRefresh` while `isSystemSleeping`:
            // counted as done, so waking doesn't run it straight away.
            self.last_timed = now;
            return TimedRefresh::SkipAsleep;
        }
        if !self.online {
            self.skipped_offline = true;
            return TimedRefresh::SkipOffline;
        }
        self.last_timed = now;
        TimedRefresh::Run
    }

    /// The network monitor reported `online`. True when a refresh
    /// skipped for want of a network should run now.
    pub fn network_changed(&mut self, online: bool) -> bool {
        self.online = online;
        if online && self.skipped_offline && !self.sleeping {
            self.skipped_offline = false;
            return true;
        }
        false
    }

    /// logind's `PrepareForSleep(true)`.
    pub fn will_sleep(&mut self) {
        self.sleeping = true;
    }

    /// logind's `PrepareForSleep(false)` at `now`, with timed refreshes
    /// every `interval_secs` (0: off). True when one fell due while the
    /// machine slept (or was skipped offline before it), so it should
    /// run now.
    pub fn did_wake(&mut self, now: i64, interval_secs: i64) -> bool {
        self.sleeping = false;
        if interval_secs <= 0 && !self.skipped_offline {
            return false;
        }
        let due = self.skipped_offline || now - self.last_timed >= interval_secs;
        if due && !self.online {
            // Due, but there's no network: run it on reconnect.
            self.skipped_offline = true;
            return false;
        }
        if due {
            self.skipped_offline = false;
            self.last_timed = now;
        }
        due
    }
}

impl RefreshGate {
    /// How long until the next timed refresh is due, every
    /// `interval_secs` from the last one (NetNewsWire's
    /// `AccountRefreshTimer.update()`).
    pub fn seconds_until_due(&self, now: i64, interval_secs: i64) -> i64 {
        (self.last_timed + interval_secs - now).clamp(1, interval_secs.max(1))
    }
}

/// Now, in wall-clock Unix seconds.
pub fn now() -> i64 {
    glib::real_time() / 1_000_000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timed_refresh_runs_when_online_and_awake() {
        let mut gate = RefreshGate::new(0);
        assert_eq!(gate.timed_refresh(100), TimedRefresh::Run);
    }

    #[test]
    fn an_offline_refresh_runs_once_on_reconnect() {
        let mut gate = RefreshGate::new(0);
        assert!(!gate.network_changed(false));
        assert_eq!(gate.timed_refresh(100), TimedRefresh::SkipOffline);
        assert_eq!(gate.timed_refresh(200), TimedRefresh::SkipOffline);
        assert!(gate.network_changed(true));
        // Once only.
        assert!(!gate.network_changed(false));
        assert!(!gate.network_changed(true));
    }

    #[test]
    fn reconnecting_with_nothing_skipped_runs_nothing() {
        let mut gate = RefreshGate::new(0);
        assert!(!gate.network_changed(false));
        assert!(!gate.network_changed(true));
    }

    #[test]
    fn waking_refreshes_when_the_interval_elapsed() {
        let mut gate = RefreshGate::new(0);
        assert_eq!(gate.timed_refresh(100), TimedRefresh::Run);
        gate.will_sleep();
        assert!(gate.did_wake(100 + 1800, 1800));
    }

    #[test]
    fn waking_early_waits_for_the_timer() {
        let mut gate = RefreshGate::new(0);
        assert_eq!(gate.timed_refresh(100), TimedRefresh::Run);
        gate.will_sleep();
        assert!(!gate.did_wake(100 + 600, 1800));
    }

    #[test]
    fn a_refresh_due_while_asleep_is_skipped_and_counted() {
        let mut gate = RefreshGate::new(0);
        gate.will_sleep();
        assert_eq!(gate.timed_refresh(500), TimedRefresh::SkipAsleep);
        assert!(!gate.did_wake(600, 1800));
    }

    #[test]
    fn the_timer_resumes_with_what_was_left_of_its_interval() {
        let mut gate = RefreshGate::new(0);
        assert_eq!(gate.timed_refresh(100), TimedRefresh::Run);
        gate.will_sleep();
        assert!(!gate.did_wake(700, 1800));
        assert_eq!(gate.seconds_until_due(700, 1800), 1200);
        // A clock set back can't stretch it past one interval.
        assert_eq!(gate.seconds_until_due(-5000, 1800), 1800);
    }

    #[test]
    fn waking_with_refresh_off_runs_nothing() {
        let mut gate = RefreshGate::new(0);
        gate.will_sleep();
        assert!(!gate.did_wake(1_000_000, 0));
    }

    #[test]
    fn waking_offline_waits_for_the_network() {
        let mut gate = RefreshGate::new(0);
        gate.network_changed(false);
        gate.will_sleep();
        assert!(!gate.did_wake(10_000, 1800));
        assert!(gate.network_changed(true));
    }
}
