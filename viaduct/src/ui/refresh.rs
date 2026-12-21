// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Refresh subsystem, extracted from `window.rs` (v2.8.x). Owns the refresh
//! cycle end to end: the auto-refresh wiring and periodic timer, the manual /
//! forced / per-feed entry points, the bottom progress strip, the completion
//! toast and per-feed desktop notifications, and the `RefreshTally` /
//! `RefreshProgress` value types threaded through a cycle. The methods live in
//! a second `impl ViaductWindow` block so call sites and `actions.rs` stay
//! unchanged; the value types and the `run_refresh_with_tally` engine are free
//! items, unit-tested at the bottom.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use std::sync::Arc;

use crate::database::accounts::Account;
use crate::database::opml::OpmlFile;
use crate::models::Feed;
use crate::ui::window::ViaductWindow;

impl ViaductWindow {
    /// Wire the v1.8.0 sync-on-open + periodic-refresh preferences.
    ///
    /// `refresh-on-startup` (default false): when true, fires one
    /// `act_refresh()` shortly after the OPML load completes. The
    /// 1500 ms delay gives the sidebar / timeline a chance to render
    /// first so the user isn't staring at an empty UI while the
    /// network round-trips.
    ///
    /// `refresh-interval-minutes` (default 0 = disabled, range 0..=1440):
    /// when > 0, installs a `glib::timeout_add_seconds_local` that calls
    /// `act_refresh()` every `interval * 60` seconds. Re-arms when the
    /// user changes the interval in preferences (cancels the old timer
    /// first so we don't pile up handlers).
    pub(crate) fn wire_auto_refresh(&self) {
        let Some(settings) = crate::preferences::settings() else {
            return;
        };

        // --- Startup refresh ---
        if crate::preferences::refresh_on_startup(&settings) {
            let weak = self.downgrade();
            // 1500 ms gives the OPML load + sidebar binding time to
            // finish so the user sees something before the spinner
            // takes over the sync button.
            glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
                if let Some(window) = weak.upgrade() {
                    if window.imp().did_startup_refresh.get() {
                        return;
                    }
                    window.imp().did_startup_refresh.set(true);
                    window.act_refresh_periodic();
                }
            });
        }

        // --- Sleep and network ---
        self.wire_refresh_conditions();

        // --- Periodic refresh ---
        self.arm_periodic_refresh(&settings);
        let weak = self.downgrade();
        settings.connect_changed(
            Some(crate::preferences::keys::REFRESH_INTERVAL_MINUTES),
            move |s, _| {
                if let Some(window) = weak.upgrade() {
                    window.arm_periodic_refresh(s);
                }
            },
        );
    }

    /// Cancel any active periodic-refresh timer and start a new one
    /// based on the current `refresh-interval-minutes` setting. A value
    /// of 0 leaves the timer cancelled.
    fn arm_periodic_refresh(&self, settings: &gio::Settings) {
        // Always cancel the previous timer first; otherwise toggling
        // the dropdown a few times piles up handlers and we end up
        // refreshing more often than the user asked for.
        if let Some(prev) = self.imp().periodic_refresh_timeout.borrow_mut().take() {
            prev.remove();
        }
        let minutes = crate::preferences::refresh_interval_minutes(settings);
        if minutes <= 0 {
            return;
        }
        let secs: u32 = (minutes as u32).saturating_mul(60);
        self.arm_periodic_refresh_every(secs);
    }

    /// The periodic timer, first firing after `first_secs` (the rest of
    /// an interval that a sleep interrupted) and then every interval.
    fn arm_periodic_refresh_after(&self, settings: &gio::Settings, first_secs: i64) {
        if let Some(prev) = self.imp().periodic_refresh_timeout.borrow_mut().take() {
            prev.remove();
        }
        if crate::preferences::refresh_interval_minutes(settings) <= 0 {
            return;
        }
        let first = u32::try_from(first_secs.max(1)).unwrap_or(u32::MAX);
        let weak = self.downgrade();
        let source_id = glib::timeout_add_seconds_local_once(first, move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            // This one-shot is done; the repeating timer takes over.
            window.imp().periodic_refresh_timeout.replace(None);
            window.act_refresh_periodic();
            if let Some(settings) = crate::preferences::settings() {
                window.arm_periodic_refresh(&settings);
            }
        });
        self.imp()
            .periodic_refresh_timeout
            .borrow_mut()
            .replace(source_id);
    }

    fn arm_periodic_refresh_every(&self, secs: u32) {
        let weak = self.downgrade();
        let source_id = glib::timeout_add_seconds_local(secs, move || {
            if let Some(window) = weak.upgrade() {
                window.act_refresh_periodic();
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
        self.imp()
            .periodic_refresh_timeout
            .borrow_mut()
            .replace(source_id);
    }
    /// User-initiated refresh (sync button, Ctrl+R, OPML import). Always
    /// `force = true`: bypasses the minimum-time skip throttle and the
    /// content-hash short-circuit so an explicit click always hits the
    /// network and re-parses. Driven from the `win.refresh` action.
    pub(crate) fn act_refresh(&self) {
        self.start_refresh(true);
    }

    /// Timer-initiated refresh (the `refresh-on-startup` and
    /// `refresh-interval-minutes` paths). Always `force = false`:
    /// conditional-GET headers stay in the request, the minimum-time skip
    /// applies, and content-hash matches short-circuit before parse.
    /// Most periodic cycles produce no DB writes — they 304 and exit.
    ///
    /// Skipped while the machine is going to sleep or there is no
    /// network (`ui::refresh_gate`); a refresh skipped offline runs when
    /// the network comes back.
    pub(crate) fn act_refresh_periodic(&self) {
        use crate::ui::refresh_gate::{TimedRefresh, now};
        let decision = self.imp().refresh_gate.borrow_mut().timed_refresh(now());
        match decision {
            TimedRefresh::Run => self.start_refresh(false),
            TimedRefresh::SkipAsleep => {
                tracing::info!("timed refresh skipped: the computer is going to sleep");
            }
            TimedRefresh::SkipOffline => {
                tracing::info!("timed refresh skipped: no network; will refresh on reconnect");
            }
        }
    }

    /// Follow the network and the machine's sleep for the timed
    /// refreshes.
    ///
    /// The network: `gio::NetworkMonitor` (NetNewsWire's
    /// `NetworkMonitor`, on `NWPathMonitor`). A timed refresh with no
    /// network is skipped, and one runs a few seconds after it comes
    /// back (DNS and the like settle first).
    ///
    /// Sleep: logind's `PrepareForSleep` on the system bus (NetNewsWire's
    /// `NSWorkspace.willSleepNotification` / `didWakeNotification`). On
    /// wake, a refresh runs if the periodic interval went by while the
    /// machine slept: GLib's timers run on the monotonic clock, which
    /// stops during sleep, so the periodic timer alone would wait out
    /// the rest of its interval. With no system bus (a container, a
    /// sandbox without the logind permission) sleep simply isn't
    /// followed.
    fn wire_refresh_conditions(&self) {
        let monitor = gio::NetworkMonitor::default();
        self.imp()
            .refresh_gate
            .borrow_mut()
            .network_changed(monitor.is_network_available());
        let weak = self.downgrade();
        monitor.connect_network_changed(move |_, available| {
            if let Some(window) = weak.upgrade() {
                window.network_changed(available);
            }
        });

        let weak = self.downgrade();
        glib::spawn_future_local(async move {
            let bus = match gio::bus_get_future(gio::BusType::System).await {
                Ok(bus) => bus,
                Err(e) => {
                    tracing::debug!(?e, "no system bus; sleep and wake aren't followed");
                    return;
                }
            };
            let Some(window) = weak.upgrade() else {
                return;
            };
            let weak = window.downgrade();
            let subscription = bus.subscribe_to_signal(
                Some("org.freedesktop.login1"),
                Some("org.freedesktop.login1.Manager"),
                Some("PrepareForSleep"),
                Some("/org/freedesktop/login1"),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let Some((going_to_sleep,)) = signal.parameters.get::<(bool,)>() else {
                        return;
                    };
                    if let Some(window) = weak.upgrade() {
                        window.prepare_for_sleep(going_to_sleep);
                    }
                },
            );
            window.imp().sleep_subscription.replace(Some(subscription));
        });
    }

    fn network_changed(&self, available: bool) {
        let refresh = self
            .imp()
            .refresh_gate
            .borrow_mut()
            .network_changed(available);
        if !refresh || self.imp().reconnect_refresh.borrow().is_some() {
            return;
        }
        tracing::info!("network is back: refreshing what was skipped offline");
        let weak = self.downgrade();
        let source =
            glib::timeout_add_seconds_local_once(RECONNECT_REFRESH_DELAY_SECS, move || {
                if let Some(window) = weak.upgrade() {
                    window.imp().reconnect_refresh.replace(None);
                    window.act_refresh_periodic();
                }
            });
        self.imp().reconnect_refresh.replace(Some(source));
    }

    fn prepare_for_sleep(&self, going_to_sleep: bool) {
        let imp = self.imp();
        if going_to_sleep {
            // NetNewsWire's `AccountRefreshTimer.suspend()`.
            tracing::info!("going to sleep: timed refreshes paused");
            imp.refresh_gate.borrow_mut().will_sleep();
            if let Some(timer) = imp.periodic_refresh_timeout.borrow_mut().take() {
                timer.remove();
            }
            return;
        }
        // `resume()`: refresh now if one fell due while asleep, and
        // restart the timer for the next.
        let Some(settings) = crate::preferences::settings() else {
            return;
        };
        let interval_secs = i64::from(crate::preferences::refresh_interval_minutes(&settings)) * 60;
        let now = crate::ui::refresh_gate::now();
        let due = imp.refresh_gate.borrow_mut().did_wake(now, interval_secs);
        tracing::info!(due, "woke from sleep");
        if due {
            self.arm_periodic_refresh(&settings);
            self.start_refresh(false);
        } else {
            let wait = imp
                .refresh_gate
                .borrow()
                .seconds_until_due(now, interval_secs);
            self.arm_periodic_refresh_after(&settings, wait);
        }
    }

    /// Shared body of `act_refresh` and `act_refresh_periodic`. Drives
    /// `AccountRefresher::refresh_feeds[_forced]` over the full OPML.
    /// Refresher needs a tokio runtime context, so we dispatch on the
    /// global runtime. Tallies `new_articles` across the whole cycle
    /// and routes the count back to the GTK thread for an optional
    /// desktop notification.
    fn start_refresh(&self, force: bool) {
        // v2.6.13: re-entry guard. The periodic-refresh
        // `glib::timeout_add_seconds_local` calls into this directly,
        // bypassing the action-group disable that
        // `set_refresh_in_progress(true)` installs for menu/keyboard
        // entry points. At normal 30-min cadence this is harmless,
        // but at sub-cycle-duration cadence the timer fires another
        // refresh before the previous one completes, stacking N
        // overlapping cycles — each allocates its own per-cycle state,
        // so peak appears as N × per-cycle delta.
        // `refresh_progress_source` is `Some` for the duration of a
        // cycle; checking it tells us whether we're already running.
        if self.imp().refresh_progress_source.borrow().is_some() {
            tracing::debug!("start_refresh: skipping — previous cycle still in flight");
            return;
        }
        let account = self.account();
        let activity_log = Some(self.activity_log());
        let window_weak = self.downgrade();
        let retention_days = current_retention_days();
        let progress = RefreshProgress::new();
        let progress_for_runtime = progress.clone();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<RefreshTally>();
        crate::spawn_on_runtime(async move {
            let opml = match account.load_opml().await {
                Ok(o) => o,
                Err(e) => {
                    tracing::warn!(?e, "refresh: OPML load failed");
                    let _ = done_tx.send(RefreshTally::default());
                    return;
                }
            };
            let mut feeds: Vec<crate::models::Feed> = Vec::new();
            feeds.extend(opml.standalone_feeds.iter().cloned());
            for folder in &opml.folders {
                feeds.extend(folder.feeds.iter().cloned());
            }
            if feeds.is_empty() {
                // v4.4.3 (issue #1): an empty local list used to skip
                // the whole cycle — including the account delegate's
                // remote sync, whose reconcile is what populates the
                // list from the server. A fresh Inoreader login could
                // therefore never pull its subscriptions: the bootstrap
                // sync only ever ran for non-empty lists. Run the sync
                // half; per-feed fetching is empty by definition.
                let (opml_changed, sync_error) = sync_and_compare_opml(&account).await;
                let _ = done_tx.send(RefreshTally {
                    feeds_attempted: 0,
                    // A sync that fills an empty list is the account's
                    // first download, not news: drop its counts.
                    per_feed_new: {
                        account.take_synced_new_counts();
                        std::collections::HashMap::new()
                    },
                    per_feed_new_articles: std::collections::HashMap::new(),
                    opml_changed,
                    sync_error,
                    synced: !account.is_local_account(),
                });
                return;
            }
            let paired = pair_feeds_with_settings(&account, feeds).await;
            let tally = run_refresh_with_tally(
                account,
                paired,
                retention_days,
                force,
                Some(progress_for_runtime),
                activity_log,
            )
            .await;
            let _ = done_tx.send(tally);
        });
        self.imp().batch_update.start();
        self.set_refresh_in_progress(true);
        self.show_refresh_progress(progress);
        glib::spawn_future_local(async move {
            let Ok(tally) = done_rx.await else {
                if let Some(window) = window_weak.upgrade() {
                    window.imp().batch_update.end();
                    window.set_refresh_in_progress(false);
                    window.hide_refresh_progress();
                }
                return;
            };
            if let Some(window) = window_weak.upgrade() {
                // v2.6.15: when run-in-background hid the window,
                // skip the toast (no visible target) and the
                // timeline ListStore repopulate (wasted work — the
                // user can't see it, and `main.rs build_ui` already
                // calls `reload_current_timeline` on re-summon).
                // Pre-v2.6.15 we unconditionally repopulated the
                // timeline every cycle while hidden, allocating
                // ~20-30 MB of `ArticleNode` + `Article` structs +
                // spawning a video-thumb fetch per row. The desktop
                // notification + sidebar unread-count refresh stay
                // unconditional: notifications go through the OS
                // regardless of window visibility, and the unread
                // walk is a cheap DB query so badges are accurate
                // the moment the user re-shows the window.
                window.dispatch_refresh_notification(&tally);
                // v4.4.3 (issue #1): the account sync may have changed
                // the OPML tree (bootstrap reconcile, server-side
                // subscription change); rebuild the sidebar so the
                // change shows without a restart.
                if tally.opml_changed {
                    window.reload_sidebar_after_opml_change();
                }
                // v4.4.3 (issue #1): surface the one actionable sync
                // failure. The toast texts itself with the exact fix,
                // so the user isn't left guessing why refresh produced
                // nothing.
                if let Some(message) = &tally.sync_error {
                    window.show_toast_public(message);
                }
                window.refresh_unread_counts();
                if window.is_visible() {
                    window.show_refresh_toast(&tally);
                    // First-run affordance: the startup selection is the
                    // "Smart Feeds" group header, whose timeline is empty
                    // by design. After a cycle that actually brought
                    // articles in, land on the first feed so the fetched
                    // articles are visible without the user having to know
                    // to click a feed.
                    if tally.total_new_articles() > 0 && window.selection_is_group_header() {
                        window.select_first_feed();
                    }
                    // Re-fetch the timeline for the currently-selected sidebar
                    // item so newly-fetched articles appear without the user
                    // having to click around. Without this, the timeline shows
                    // stale (often empty) results until the next sidebar click.
                    window.reload_current_timeline();
                }
                window.imp().batch_update.end();
                window.set_refresh_in_progress(false);
                window.hide_refresh_progress();
            }
        });
    }

    /// Bring the sidebar's per-feed error marks up to date with the
    /// Activity Log (a no-op when no failure landed or cleared since).
    pub(crate) fn sync_feed_error_marks(&self) {
        let log = self.activity_log();
        self.imp()
            .sidebar_view
            .get()
            .sync_feed_errors(log.failure_generation(), || {
                log.feed_errors()
                    .iter()
                    .map(|(id, ev)| (id.clone(), crate::ui::activity_dialog::display_subtitle(ev)))
                    .collect()
            });
    }

    /// Toast feedback so a refresh that produces no visible state change
    /// is at least surfaced. Dismissed automatically by `AdwToast`.
    /// Flip the sync button's icon → spinner. Call at refresh start;
    /// pair with `set_refresh_in_progress(false)` at completion. Also
    /// disables the `win.refresh` action while the cycle runs so a
    /// double-click can't kick off a parallel refresher (which would
    /// double the network load and produce mismatched batch_update
    /// start/end pairs).
    pub(crate) fn set_refresh_in_progress(&self, on: bool) {
        // Sync-button visual state (spinner ↔ icon) lives on SidebarView.
        // The action-disable path stays here because the gio action
        // group does too.
        self.imp().sidebar_view.get().set_refresh_in_progress(on);
        if let Some(action) = self.lookup_action("refresh")
            && let Some(simple) = action.downcast_ref::<gio::SimpleAction>()
        {
            simple.set_enabled(!on);
        }
    }

    /// v2.6.10: reveal the bottom progress strip and start a 250 ms
    /// poll loop that reads the cycle's `RefreshProgress` counters
    /// and updates the bar fraction + label. Call at the same time as
    /// v4.4.0 status bar: the label/bars live in the always-visible
    /// bottom bar now. The poll loop pulses indeterminately while
    /// `total == 0` (the refresher hasn't yet computed `paired.len()`)
    /// and switches to a determinate `completed / total` fraction once
    /// the total is published. Same 250ms cadence as the old strip.
    pub(crate) fn show_refresh_progress(&self, progress: RefreshProgress) {
        let imp = self.imp();
        // If a previous cycle's poll loop is somehow still active
        // (manual + auto refresh racing), drop it so we don't
        // double-update.
        if let Some(source) = imp.refresh_progress_source.borrow_mut().take() {
            source.remove();
        }
        let bar = imp.refresh_progress_bar.get();
        let label = imp.refresh_progress_label.get();
        bar.set_visible(true);
        bar.set_fraction(0.0);
        label.set_text("Refreshing feeds…");

        let bar_weak = bar.downgrade();
        let label_weak = label.downgrade();
        let window_weak = self.downgrade();
        let source = glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
            use std::sync::atomic::Ordering;
            // Error marks land as each feed fails, not at the end.
            if let Some(window) = window_weak.upgrade() {
                window.sync_feed_error_marks();
            }
            let total = progress.total.load(Ordering::Relaxed);
            let completed = progress.completed.load(Ordering::Relaxed);
            let Some(bar) = bar_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let Some(label) = label_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if total == 0 {
                // Pulse-mode: refresher hasn't published the count
                // yet (load_opml + pairing still running). Keeps the
                // user-visible bar moving so they know we're alive.
                bar.pulse();
                label.set_text("Refreshing feeds…");
            } else {
                let fraction = (completed as f64 / total as f64).clamp(0.0, 1.0);
                bar.set_fraction(fraction);
                label.set_text(&crate::nnw::statusbar::progress_text(completed, total));
            }
            glib::ControlFlow::Continue
        });
        imp.refresh_progress_source.borrow_mut().replace(source);
    }

    /// v4.4.0: cancel the poll loop, hide the thin bar, and stamp the
    /// status label with the completion time (the wall clock, not the
    /// DB's per-feed check dates, which can lag the cycle end). Call at
    /// the same time as `set_refresh_in_progress(false)`.
    pub(crate) fn hide_refresh_progress(&self) {
        self.sync_feed_error_marks();
        let imp = self.imp();
        if let Some(source) = imp.refresh_progress_source.borrow_mut().take() {
            source.remove();
        }
        imp.refresh_progress_bar.get().set_visible(false);
        imp.refresh_progress_bar.get().set_fraction(0.0);
        let now = chrono::Local::now();
        imp.refresh_progress_label
            .get()
            .set_text(&format_last_refresh(Some(now)));
    }

    fn show_refresh_toast(&self, tally: &RefreshTally) {
        let total = tally.total_new_articles();
        // A sync account's feeds are fetched by its server, so it attempts
        // no feeds itself; it used to be told its subscription list was
        // empty after every refresh.
        let msg = if tally.synced {
            if total == 0 {
                "Synced — no new articles.".to_string()
            } else {
                format!(
                    "Synced — {} new article{}.",
                    total,
                    if total == 1 { "" } else { "s" }
                )
            }
        } else if tally.feeds_attempted == 0 {
            "No feeds in subscription list.".to_string()
        } else if total == 0 {
            format!(
                "Refreshed {} feed{} — no new articles.",
                tally.feeds_attempted,
                if tally.feeds_attempted == 1 { "" } else { "s" }
            )
        } else {
            format!(
                "Refreshed {} feed{} — {} new article{}.",
                tally.feeds_attempted,
                if tally.feeds_attempted == 1 { "" } else { "s" },
                total,
                if total == 1 { "" } else { "s" },
            )
        };
        self.show_toast_public(&msg);
    }

    /// Show desktop notifications for a refresh cycle's new articles:
    /// one for each new unread article, as NetNewsWire's
    /// `UserNotificationManager.accountDidDownloadArticles(_:)` sends
    /// (titled with the feed's name, the article's title under it), for
    /// the feeds whose per-feed `new_article_notifications_enabled` flag
    /// is set, while the global `notifications-on-refresh` GSetting is on.
    ///
    /// Capped where NetNewsWire is not: at most
    /// [`MAX_ARTICLE_NOTIFICATIONS_PER_FEED`] per feed per refresh, the
    /// newest, and then one "N more new articles" notification for the
    /// feed, so a feed that posts thirty items at once doesn't bury the
    /// desktop. A sync account's feeds report counts, not articles, and
    /// get that one per-feed notification alone.
    ///
    /// Clicking a notification opens its article (`app.open-article`,
    /// NetNewsWire's `OPEN_ARTICLE` action; the summary opens the feed),
    /// and an article's notification is withdrawn when it is marked read
    /// (`statusesDidChange(_:)`; `withdraw_article_notifications`).
    ///
    /// **Gated on unread, not new.** A newly-arrived article is not
    /// necessarily unread: `UpdateFeed` marks anything older than six
    /// months `read = 1` on insert, so a feed that backfills its archive
    /// reports a large `per_feed_new` while leaving the user nothing to
    /// read. A feed sitting at zero unread stays silent, and each
    /// article's own status is checked, as NetNewsWire's
    /// `!article.status.read` is.
    fn dispatch_refresh_notification(&self, tally: &RefreshTally) {
        if tally.per_feed_new.is_empty() {
            return;
        }
        let Some(settings) = crate::preferences::settings() else {
            return;
        };
        if !crate::preferences::notifications_enabled(&settings) {
            return;
        }
        let Some(app) = self.application() else {
            return;
        };
        let account = self.account();
        let feed_names = self.imp().sidebar_view.get().feed_names();
        let entries: Vec<(String, usize, Vec<NewArticle>)> = tally
            .per_feed_new
            .iter()
            .filter(|(_, count)| **count > 0)
            .map(|(id, count)| {
                let articles = tally
                    .per_feed_new_articles
                    .get(id)
                    .cloned()
                    .unwrap_or_default();
                (id.clone(), *count, articles)
            })
            .collect();
        let weak = self.downgrade();
        glib::spawn_future_local(async move {
            // One bulk query for the whole cycle rather than per feed;
            // a feed absent from the map has no unread rows at all.
            let unread = account.unread_counts_by_feed().await.unwrap_or_default();
            for (feed_id, count, articles) in entries {
                if unread.get(&feed_id).copied().unwrap_or(0) <= 0 {
                    continue;
                }
                let s = match account.fetch_feed_settings(feed_id.clone()).await {
                    Ok(Some(s)) => s,
                    _ => continue,
                };
                if !s.new_article_notifications_enabled {
                    continue;
                }
                let display_name = feed_names
                    .borrow()
                    .get(&feed_id)
                    .cloned()
                    .unwrap_or_else(|| s.feed_url.clone());
                let statuses = if articles.is_empty() {
                    Default::default()
                } else {
                    let ids = articles.iter().map(|a| a.article_id.clone()).collect();
                    account.fetch_statuses_by_ids(ids).await.unwrap_or_default()
                };
                let plan = plan_feed_notifications(count, articles, |id| {
                    statuses.get(id).is_some_and(|(read, _)| *read)
                });
                let mut sent: Vec<String> = Vec::new();
                for article in &plan.articles {
                    let notif = gio::Notification::new(&display_name);
                    notif.set_body(Some(&article.title));
                    notif.set_priority(gio::NotificationPriority::Normal);
                    notif.set_default_action_and_target_value(
                        "app.open-article",
                        Some(&(s.feed_url.as_str(), article.article_id.as_str()).to_variant()),
                    );
                    let id = article_notification_id(&article.article_id);
                    app.send_notification(Some(&id), &notif);
                    sent.push(id);
                }
                if plan.rest > 0 {
                    let body = if plan.articles.is_empty() {
                        if plan.rest == 1 {
                            "1 new article".to_string()
                        } else {
                            format!("{} new articles", plan.rest)
                        }
                    } else if plan.rest == 1 {
                        "1 more new article".to_string()
                    } else {
                        format!("{} more new articles", plan.rest)
                    };
                    let notif = gio::Notification::new(&display_name);
                    notif.set_body(Some(&body));
                    notif.set_priority(gio::NotificationPriority::Normal);
                    // No article: opens the feed.
                    notif.set_default_action_and_target_value(
                        "app.open-article",
                        Some(&(s.feed_url.as_str(), "").to_variant()),
                    );
                    // Per-feed `id` so the notification daemon coalesces
                    // repeated refreshes of the same feed instead of
                    // stacking them.
                    let id = feed_notification_id(&feed_id);
                    app.send_notification(Some(&id), &notif);
                    sent.push(id);
                }
                if let Some(window) = weak.upgrade() {
                    window.imp().sent_notification_ids.borrow_mut().extend(sent);
                }
            }
        });
    }

    /// Withdraw the notifications of articles just marked read, as
    /// NetNewsWire's `UserNotificationManager.statusesDidChange(_:)`
    /// removes the delivered `articleID:` notifications.
    pub(crate) fn withdraw_article_notifications(&self, article_ids: &[String]) {
        let imp = self.imp();
        if imp.sent_notification_ids.borrow().is_empty() || article_ids.is_empty() {
            return;
        }
        let Some(app) = self.application() else {
            return;
        };
        let read: std::collections::HashSet<&str> =
            article_ids.iter().map(String::as_str).collect();
        imp.sent_notification_ids.borrow_mut().retain(|id| {
            let is_read = id
                .strip_prefix(ARTICLE_NOTIFICATION_PREFIX)
                .is_some_and(|article_id| read.contains(article_id));
            if is_read {
                app.withdraw_notification(id);
            }
            !is_read
        });
    }

    /// Withdraw the per-feed refresh notifications ("N more new
    /// articles") this session sent and forget their ids. Called when the
    /// window becomes active (the user is looking at the app, so a
    /// notification telling them to look at the app is noise) and on the
    /// background re-summon path. An article's own notification stays
    /// until the article is read, as in NetNewsWire
    /// (`withdraw_article_notifications`).
    ///
    /// Withdrawing an id that has already been dismissed is harmless, so
    /// there is no need to track which ones are still on screen.
    pub(crate) fn withdraw_refresh_notifications(&self) {
        let Some(app) = self.application() else {
            return;
        };
        self.imp().sent_notification_ids.borrow_mut().retain(|id| {
            let per_feed = id.starts_with(FEED_NOTIFICATION_PREFIX);
            if per_feed {
                app.withdraw_notification(id);
            }
            !per_feed
        });
    }
    pub(crate) fn refresh_specific_feeds(&self, feeds: Vec<crate::models::Feed>) {
        // v2.6.13: same re-entry guard as `act_refresh`. Used by the
        // OPML-import + Add Feed paths; if a refresh is already
        // running we skip and let the in-flight cycle pick up the
        // new feeds at next cycle (Account::add_feed has already
        // persisted them to OPML so they'll be in the next pair).
        if self.imp().refresh_progress_source.borrow().is_some() {
            tracing::debug!("refresh_specific_feeds: skipping — previous cycle still in flight");
            return;
        }
        let account = self.account();
        let activity_log = Some(self.activity_log());
        let window_weak = self.downgrade();
        let retention_days = current_retention_days();
        let progress = RefreshProgress::new();
        let progress_for_runtime = progress.clone();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<RefreshTally>();
        self.set_refresh_in_progress(true);
        self.show_refresh_progress(progress);
        crate::spawn_on_runtime(async move {
            let paired = pair_feeds_with_settings(&account, feeds).await;
            // Force=true: post-import re-fetch is also an explicit user
            // intent, not auto-refresh.
            let tally = run_refresh_with_tally(
                account,
                paired,
                retention_days,
                true,
                Some(progress_for_runtime),
                activity_log,
            )
            .await;
            let _ = done_tx.send(tally);
        });
        glib::spawn_future_local(async move {
            let Ok(tally) = done_rx.await else {
                if let Some(window) = window_weak.upgrade() {
                    window.set_refresh_in_progress(false);
                    window.hide_refresh_progress();
                }
                return;
            };
            if let Some(window) = window_weak.upgrade() {
                // v2.6.15: same hidden-window short-circuit as
                // `act_refresh`. Notifications + sidebar unread-count
                // refresh stay unconditional; the timeline ListStore
                // repopulate waits until the user re-summons the
                // window (`main.rs build_ui` calls it on re-show).
                window.dispatch_refresh_notification(&tally);
                // v4.4.3 (issue #1): the account sync may have changed
                // the OPML tree (bootstrap reconcile, server-side
                // subscription change); rebuild the sidebar so the
                // change shows without a restart.
                if tally.opml_changed {
                    window.reload_sidebar_after_opml_change();
                }
                // v4.4.3 (issue #1): surface the one actionable sync
                // failure. The toast texts itself with the exact fix,
                // so the user isn't left guessing why refresh produced
                // nothing.
                if let Some(message) = &tally.sync_error {
                    window.show_toast_public(message);
                }
                window.refresh_unread_counts();
                if window.is_visible() {
                    window.reload_current_timeline();
                }
                window.set_refresh_in_progress(false);
                window.hide_refresh_progress();
            }
        });
    }
}

/// Pair each feed with its persisted FeedSettings (or a blank one if the
/// feed hasn't been seen before). The refresher uses settings for
/// conditional-GET info, content hash, last_check_date, etc. One bulk
/// worker round-trip for the whole cycle instead of one per feed.
async fn pair_feeds_with_settings(
    account: &Arc<Account>,
    feeds: Vec<crate::models::Feed>,
) -> Vec<(crate::models::Feed, crate::models::FeedSettings)> {
    let ids: Vec<String> = feeds.iter().map(|f| f.id.clone()).collect();
    let stored = account
        .fetch_feed_settings_many(ids)
        .await
        .unwrap_or_default();
    feeds
        .into_iter()
        .map(|feed| {
            let settings =
                stored
                    .get(&feed.id)
                    .cloned()
                    .unwrap_or_else(|| crate::models::FeedSettings {
                        feed_id: feed.id.clone(),
                        feed_url: feed.url.clone(),
                        home_page_url: feed.home_page_url.clone(),
                        icon_url: None,
                        favicon_url: None,
                        edited_name: feed.edited_name.clone(),
                        content_hash: None,
                        last_modified: None,
                        etag: None,
                        date_created: None,
                        max_age: None,
                        authors_json: None,
                        folder_relationship_json: None,
                        last_check_date: None,
                        reader_view_always_enabled: false,
                        new_article_notifications_enabled: false,
                        last_response_code: None,
                        favicon_discovery_at: None,
                    });
            (feed, settings)
        })
        .collect()
}

/// Register `app.open-article`, the action behind a click on a
/// new-article notification (NetNewsWire's `OPEN_ARTICLE`). Its target is
/// the feed's URL and the article's id (empty for a feed's summary).
/// Registered on the application before it runs, so that a click that
/// starts Viaduct finds it: with no window yet, the choice goes where
/// the restored selection is read from and the window opens on it.
pub fn install_notification_actions(app: &gtk::Application) {
    let action = gio::SimpleAction::new(
        "open-article",
        Some(&<(String, String)>::static_variant_type()),
    );
    let app_weak = app.downgrade();
    action.connect_activate(move |_, target| {
        let Some((feed_url, article_id)) = target.and_then(|t| t.get::<(String, String)>()) else {
            return;
        };
        let Some(app) = app_weak.upgrade() else {
            return;
        };
        let window = app
            .windows()
            .into_iter()
            .find_map(|w| w.downcast::<ViaductWindow>().ok());
        match window {
            Some(window) => window.open_article_from_notification(&feed_url, &article_id),
            None => {
                if let Some(settings) = crate::preferences::settings() {
                    use crate::nnw::restore::keys;
                    let _ = settings
                        .set_string(keys::SELECTED_SIDEBAR_ITEM, &format!("feed:{feed_url}"));
                    let _ = settings.set_string(keys::SELECTED_ARTICLE_ID, &article_id);
                }
                app.activate();
            }
        }
    });
    app.add_action(&action);
}

/// How long after the network comes back the refresh skipped offline
/// runs, so that DNS and the like are ready.
const RECONNECT_REFRESH_DELAY_SECS: u32 = 3;

/// The most articles of one feed that get a notification each in one
/// refresh; the rest share one "N more new articles" notification.
pub(crate) const MAX_ARTICLE_NOTIFICATIONS_PER_FEED: usize = 5;

/// How many of a feed's newest new articles a refresh keeps for its
/// notifications. More than [`MAX_ARTICLE_NOTIFICATIONS_PER_FEED`], so
/// that the newest unread ones can still be found among them when some
/// arrive already read (older than six months), and few enough that a
/// first fetch of a large archive keeps no more than this per feed.
pub(crate) const NOTIFICATION_CANDIDATES_PER_FEED: usize = 20;

/// The id prefix of an article's notification: NetNewsWire's
/// `"articleID:\(article.articleID)"` request identifier.
const ARTICLE_NOTIFICATION_PREFIX: &str = "viaduct.article.";
/// The id prefix of a feed's "N more new articles" notification.
const FEED_NOTIFICATION_PREFIX: &str = "viaduct.refresh.";

pub(crate) fn article_notification_id(article_id: &str) -> String {
    format!("{ARTICLE_NOTIFICATION_PREFIX}{article_id}")
}

fn feed_notification_id(feed_id: &str) -> String {
    format!("{FEED_NOTIFICATION_PREFIX}{feed_id}")
}

/// What a notification needs of a new article.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NewArticle {
    pub article_id: String,
    /// The title as NetNewsWire's `truncatedTitle` shows it: HTML taken
    /// out, "Untitled" when there is none.
    pub title: String,
    /// Published (else arrival) time, for picking the newest.
    pub date: i64,
}

impl NewArticle {
    fn from_article(article: &crate::models::Article) -> Self {
        let title = article
            .title
            .as_deref()
            .map(|t| crate::text::sanitized_title(t.trim(), false))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Untitled".to_string());
        Self {
            article_id: article.article_id.clone(),
            title,
            date: article
                .date_published
                .map(|d| d.timestamp())
                .unwrap_or_else(|| chrono::Utc::now().timestamp()),
        }
    }
}

/// Keep `article` in `list` if it is among the `cap` newest seen.
fn keep_newest(list: &mut Vec<NewArticle>, article: NewArticle, cap: usize) {
    if list.len() < cap {
        list.push(article);
        return;
    }
    if let Some((oldest, _)) = list
        .iter()
        .enumerate()
        .min_by_key(|(_, a)| a.date)
        .filter(|(_, a)| a.date < article.date)
    {
        list[oldest] = article;
    }
}

/// One feed's notifications for a refresh.
#[derive(Debug, PartialEq)]
struct FeedNotifications {
    /// The articles that get one each, newest first.
    articles: Vec<NewArticle>,
    /// How many more new articles share the summary notification.
    rest: usize,
}

/// Split a feed's `count` new articles (`newest`: the newest of them,
/// newest first) into the unread ones that get a notification each and
/// the rest, leaving out those `is_read` says arrived read.
fn plan_feed_notifications(
    count: usize,
    newest: Vec<NewArticle>,
    is_read: impl Fn(&str) -> bool,
) -> FeedNotifications {
    let known = newest.len();
    let unread: Vec<NewArticle> = newest
        .into_iter()
        .filter(|a| !is_read(&a.article_id))
        .collect();
    let read = known - unread.len();
    let articles: Vec<NewArticle> = unread
        .into_iter()
        .take(MAX_ARTICLE_NOTIFICATIONS_PER_FEED)
        .collect();
    let rest = count.saturating_sub(read).saturating_sub(articles.len());
    FeedNotifications { articles, rest }
}

/// Run a refresh cycle and return the total `new_articles` count across all
/// `ArticleChanges` batches the refresher emitted. Drops the refresher
/// before awaiting the drain task so all `changes_tx` clones close and the
/// drain returns naturally. `retention_days` is forwarded to `update_feed`
/// for the per-feed prune.
/// Result of a refresh cycle, broken out so the UI can render a toast or
/// a desktop notification with both numbers.
///
/// **v2.4.0**: now tracks new-article counts **per feed** (`per_feed_new`)
/// in addition to the feed-attempt count, so `dispatch_refresh_notification`
/// can fire one `gio::Notification` per feed with `new_article_notifications_enabled`
/// set in `FeedSettings`. The `total_new_articles()` accessor sums the
/// values for the existing toast / global-summary callers.
#[derive(Debug, Default, Clone)]
pub(crate) struct RefreshTally {
    pub feeds_attempted: usize,
    pub per_feed_new: std::collections::HashMap<String, usize>,
    /// The newest of each feed's new articles (at most
    /// [`NOTIFICATION_CANDIDATES_PER_FEED`], newest first), for the
    /// per-article notifications. Only the per-feed refresher fills it:
    /// a sync account's new articles arrive as counts alone, so its feeds
    /// get the one per-feed notification.
    pub per_feed_new_articles: std::collections::HashMap<String, Vec<NewArticle>>,
    /// v4.4.3 (issue #1): the account sync changed the OPML tree
    /// (bootstrap reconcile, server-side subscription change), so the
    /// caller must rebuild the sidebar for it to show without a
    /// restart.
    pub opml_changed: bool,
    /// v4.4.3 (issue #1): the one actionable account-sync failure, for
    /// a toast. `Some` only for a missing Inoreader app registration;
    /// other sync failures stay log-only.
    pub sync_error: Option<String>,
    /// The cycle was a sync account's: the server fetches its feeds, so
    /// `feeds_attempted` is 0 and says nothing about the subscriptions.
    pub synced: bool,
}

impl RefreshTally {
    pub fn total_new_articles(&self) -> usize {
        self.per_feed_new.values().sum()
    }
}

async fn run_refresh_with_tally(
    account: Arc<Account>,
    paired: Vec<(crate::models::Feed, crate::models::FeedSettings)>,
    retention_days: i64,
    force: bool,
    progress: Option<RefreshProgress>,
    activity_log: Option<Arc<crate::network::activity::ActivityLog>>,
) -> RefreshTally {
    // A sync account's feeds (Miniflux and Inoreader) are fetched by the
    // server itself; the delegate's sync is the entire content path. The
    // per-feed HTTP refresher must not also fetch them: the refresher keys
    // articles by RSS-guid while the sync keys them by the server's item
    // id, so the same article would land in the database twice under two
    // ids with its status split between them. The cycle becomes sync-only.
    let (paired, feeds_attempted): (Vec<_>, usize) = if !account.is_local_account() {
        (Vec::new(), 0)
    } else {
        let n = paired.len();
        (paired, n)
    };
    // v2.6.10: publish the total to the GTK side BEFORE running so the
    // poll loop can switch from indeterminate-pulse to fraction mode.
    if let Some(p) = progress.as_ref() {
        p.total
            .store(feeds_attempted, std::sync::atomic::Ordering::Relaxed);
    }
    // v2.6.3 + v2.6.16: pre-cycle peak + breakdown so the post-cycle
    // line carries deltas. The breakdown (anon_mb / file_mb /
    // shmem_mb) localises growth — anon_mb climbing means heap
    // (mimalloc / Rust allocations); file_mb means SQLite mmap or
    // similar; shmem_mb means WebKit's shared regions with its
    // WebProcess child.
    let (rss_before, peak_before) = crate::read_memory_mb();
    let breakdown_before = crate::rss_breakdown();
    tracing::info!(
        rss_mb = rss_before,
        peak_mb = peak_before,
        anon_mb = breakdown_before.anon_mb,
        file_mb = breakdown_before.file_mb,
        shmem_mb = breakdown_before.shmem_mb,
        feeds_attempted,
        force,
        "diag: refresh cycle pre"
    );
    let (changes_tx, mut changes_rx) =
        tokio::sync::mpsc::unbounded_channel::<crate::models::ArticleChanges>();
    let drain = tokio::spawn(async move {
        let mut per_feed: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut per_feed_articles: std::collections::HashMap<String, Vec<NewArticle>> =
            std::collections::HashMap::new();
        while let Some(changes) = changes_rx.recv().await {
            for article in &changes.new_articles {
                *per_feed.entry(article.feed_id.clone()).or_insert(0) += 1;
                keep_newest(
                    per_feed_articles
                        .entry(article.feed_id.clone())
                        .or_default(),
                    NewArticle::from_article(article),
                    NOTIFICATION_CANDIDATES_PER_FEED,
                );
            }
        }
        for list in per_feed_articles.values_mut() {
            list.sort_by_key(|a| std::cmp::Reverse(a.date));
        }
        (per_feed, per_feed_articles)
    });
    let mut refresher =
        crate::network::AccountRefresher::new(account.clone(), changes_tx, retention_days);
    if let Some(p) = progress.as_ref() {
        refresher = refresher.with_completion_counter(p.completed.clone());
    }
    if let Some(log) = activity_log {
        refresher = refresher.with_activity_log(log);
    }
    if force {
        refresher.refresh_feeds_forced(paired).await;
    } else {
        refresher.refresh_feeds(paired).await;
    }
    drop(refresher);
    let (mut per_feed_new, per_feed_new_articles) = drain.await.unwrap_or_default();
    // v2.6.14: force mimalloc to return per-cycle transient pages to
    // the OS before we log post-cycle RSS. Without this, the cycle's
    // freed-but-cached allocations sit in mimalloc's internal pools
    // until the default 1 s purge delay expires — even with the
    // `MIMALLOC_PURGE_DELAY=100` startup tweak, the synchronous
    // collect makes the diagnostic log line reflect the true post-
    // cycle floor instead of an inflated transient.
    crate::mimalloc_collect();
    let (rss_after, peak_after) = crate::read_memory_mb();
    let breakdown_after = crate::rss_breakdown();
    tracing::info!(
        rss_mb = rss_after,
        peak_mb = peak_after,
        peak_delta_mb = peak_after.saturating_sub(peak_before),
        anon_mb = breakdown_after.anon_mb,
        anon_delta_mb = (breakdown_after.anon_mb as i64) - (breakdown_before.anon_mb as i64),
        file_mb = breakdown_after.file_mb,
        file_delta_mb = (breakdown_after.file_mb as i64) - (breakdown_before.file_mb as i64),
        shmem_mb = breakdown_after.shmem_mb,
        shmem_delta_mb = (breakdown_after.shmem_mb as i64) - (breakdown_before.shmem_mb as i64),
        feeds_attempted,
        "diag: refresh cycle post"
    );
    // v3.6.0: drive the account delegate's sync after the feed refresh
    // completes. The Phase 15 Inoreader engine (reconcile subscription/
    // tag lists, send queued statuses, pull status deltas, fetch
    // missing-article bodies) had no driver in the app until now: feeds
    // refreshed, but read/star state never reconciled with the server.
    // A local account is a no-op. Deliberately after the diag-post line
    // so the memory diagnostic stays feed-cycle-pure, and deliberately
    // non-fatal: the tally describes feed fetching, not account sync.
    // Known limitation, recorded in the roadmap: NNW also sends statuses
    // on an independent short timer (our upstream candidate 416); until
    // that lands, status sync rides the refresh cadence.
    // v4.4.3 (issue #1): the sync now also reports whether it changed
    // the OPML tree, so a server-side subscription change reaches the
    // sidebar without a restart, and surfaces the one actionable sync
    // failure (a missing Inoreader app registration) to the user.
    let (opml_changed, sync_error) = sync_and_compare_opml(&account).await;
    for (feed_id, count) in account.take_synced_new_counts() {
        *per_feed_new.entry(feed_id).or_insert(0) += count;
    }
    RefreshTally {
        feeds_attempted,
        per_feed_new,
        per_feed_new_articles,
        opml_changed,
        sync_error,
        synced: !account.is_local_account(),
    }
}

/// Drive the account delegate's remote sync (the v3.6.0 driver) and
/// report whether it changed the local OPML tree. A local account
/// never syncs and never changes the tree. The compare lets the
/// caller rebuild the sidebar when the server added, removed, moved,
/// or renamed a feed — previously such changes only appeared after an
/// app restart. The second value is a user-facing error for the one
/// failure with an actionable fix: a missing Inoreader app
/// registration (every call would 403 "AppId required!"), which
/// replaces the doomed network round trip. Other sync failures keep
/// the log-only shape they always had.
async fn sync_and_compare_opml(account: &Arc<Account>) -> (bool, Option<String>) {
    if account.is_local_account() {
        return (false, None);
    }
    // The AppId/AppKey gate is Inoreader-specific: Miniflux and the
    // other Reader API services authenticate with their own credentials
    // and must not be told to register an Inoreader app.
    if account.reader_api_variant() == Some(crate::network::inoreader::ReaderAPIVariant::Inoreader)
        && !crate::network::inoreader::inoreader_app_credentials_configured()
    {
        let path = crate::paths::inoreader_app_config_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "~/.config/viaduct/inoreader.json".to_string());
        return (
            false,
            Some(format!(
                "Inoreader sync is unconfigured: register an app at inoreader.dev, then put its AppId and AppKey in {path} as {{\"app_id\": \"…\", \"app_key\": \"…\"}} (or set INOREADER_APP_ID and INOREADER_APP_KEY)."
            )),
        );
    }
    let before = match account.load_opml().await {
        Ok(opml) => opml_tree_signature(&opml),
        Err(e) => {
            tracing::warn!(?e, "refresh: OPML load failed before account sync");
            return (false, None);
        }
    };
    if let Err(e) = account.sync_with_remote().await {
        tracing::warn!(?e, "account sync failed; feeds refreshed regardless");
    }
    let after = match account.load_opml().await {
        Ok(opml) => opml_tree_signature(&opml),
        Err(e) => {
            tracing::warn!(?e, "refresh: OPML load failed after account sync");
            return (false, None);
        }
    };
    (before != after, None)
}

/// Identity signature of the OPML tree: one entry per (folder, feed,
/// display name). Captures everything the sidebar renders, so any
/// server-side add / remove / move / rename flips it. BTreeSet keeps
/// the comparison order-independent.
fn opml_tree_signature(opml: &OpmlFile) -> std::collections::BTreeSet<String> {
    fn display_name(f: &Feed) -> &str {
        f.edited_name
            .as_deref()
            .or(f.name.as_deref())
            .unwrap_or_default()
    }
    let mut sig = std::collections::BTreeSet::new();
    for feed in &opml.standalone_feeds {
        sig.insert(format!("|{}|{}", feed.id, display_name(feed)));
    }
    for folder in &opml.folders {
        for feed in &folder.feeds {
            sig.insert(format!(
                "{}|{}|{}",
                folder.name,
                feed.id,
                display_name(feed)
            ));
        }
    }
    sig
}

/// Pair of atomic counters threaded through `run_refresh_with_tally`
/// so the GTK-side progress poll loop can render a determinate bar.
/// `total` starts at 0 (poll loop pulses indeterminately); set to
/// `paired.len()` once the refresher has it. `completed` increments
/// in the per-feed task tail (success / 304 / error all count) and
/// also at the skip branch in the refresher loop.
#[derive(Clone)]
pub(crate) struct RefreshProgress {
    pub completed: Arc<std::sync::atomic::AtomicUsize>,
    pub total: Arc<std::sync::atomic::AtomicUsize>,
}

impl RefreshProgress {
    pub fn new() -> Self {
        Self {
            completed: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            total: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }
}

/// Read `retention-days` fresh from GSettings on the GTK thread. Falls back
/// to the schema default (30) when the schema isn't installed (dev env
/// without `glib-compile-schemas`). `gio::Settings` is `!Send`, so this
/// helper must run before we hand control to the tokio runtime.
fn current_retention_days() -> i64 {
    crate::preferences::settings()
        .map(|s| crate::preferences::retention_days(&s))
        .unwrap_or(30)
}

/// The status bar's rest-state line. `None` (nothing checked this
/// install) reads "Never refreshed"; today's stamps show the time only,
/// older ones carry the date so a bar left over the weekend still reads.
pub(crate) fn format_last_refresh(last: Option<chrono::DateTime<chrono::Local>>) -> String {
    crate::nnw::statusbar::last_refresh_text(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Folder;

    fn test_feed(id: &str, name: Option<&str>, edited_name: Option<&str>) -> Feed {
        Feed {
            id: id.to_string(),
            url: format!("https://example.com/{id}.xml"),
            name: name.map(str::to_string),
            edited_name: edited_name.map(str::to_string),
            home_page_url: None,
        }
    }

    fn new_article(id: &str, date: i64) -> NewArticle {
        NewArticle {
            article_id: id.to_string(),
            title: format!("Title {id}"),
            date,
        }
    }

    #[test]
    fn keep_newest_holds_the_newest_up_to_the_cap() {
        let mut list = Vec::new();
        for (i, date) in [5, 1, 9, 3, 7].into_iter().enumerate() {
            keep_newest(&mut list, new_article(&i.to_string(), date), 3);
        }
        let mut dates: Vec<i64> = list.iter().map(|a| a.date).collect();
        dates.sort();
        assert_eq!(dates, vec![5, 7, 9]);
    }

    #[test]
    fn a_feed_gets_five_article_notifications_and_a_summary() {
        let newest: Vec<NewArticle> = (0..8)
            .map(|i| new_article(&i.to_string(), 100 - i))
            .collect();
        let plan = plan_feed_notifications(30, newest, |_| false);
        let ids: Vec<&str> = plan
            .articles
            .iter()
            .map(|a| a.article_id.as_str())
            .collect();
        assert_eq!(ids, vec!["0", "1", "2", "3", "4"]);
        assert_eq!(plan.rest, 25);
    }

    #[test]
    fn articles_that_arrived_read_get_no_notification() {
        let newest: Vec<NewArticle> = (0..3)
            .map(|i| new_article(&i.to_string(), 100 - i))
            .collect();
        let plan = plan_feed_notifications(3, newest, |id| id == "1");
        let ids: Vec<&str> = plan
            .articles
            .iter()
            .map(|a| a.article_id.as_str())
            .collect();
        assert_eq!(ids, vec!["0", "2"]);
        assert_eq!(plan.rest, 0);
    }

    #[test]
    fn a_sync_feed_without_articles_gets_one_summary() {
        let plan = plan_feed_notifications(4, Vec::new(), |_| false);
        assert!(plan.articles.is_empty());
        assert_eq!(plan.rest, 4);
    }

    #[test]
    fn notification_ids_name_the_article_or_the_feed() {
        assert_eq!(article_notification_id("abc"), "viaduct.article.abc");
        assert_eq!(feed_notification_id("f"), "viaduct.refresh.f");
    }

    #[test]
    fn refresh_tally_total_sums_per_feed_new() {
        let mut t = RefreshTally::default();
        assert_eq!(t.total_new_articles(), 0);
        t.feeds_attempted = 3;
        t.per_feed_new.insert("feed-a".to_string(), 2);
        t.per_feed_new.insert("feed-b".to_string(), 5);
        assert_eq!(t.total_new_articles(), 7);
    }

    #[test]
    fn opml_tree_signature_is_order_independent() {
        let tree = |folder_feeds: Vec<Feed>, standalone: Vec<Feed>| OpmlFile {
            folders: vec![Folder {
                name: "Tech".to_string(),
                external_id: None,
                feeds: folder_feeds,
            }],
            standalone_feeds: standalone,
        };
        let a = tree(
            vec![
                test_feed("f1", Some("One"), None),
                test_feed("f2", None, None),
            ],
            vec![test_feed("f3", None, Some("Three"))],
        );
        let b = tree(
            vec![
                test_feed("f2", None, None),
                test_feed("f1", Some("One"), None),
            ],
            vec![test_feed("f3", None, Some("Three"))],
        );
        assert_eq!(opml_tree_signature(&a), opml_tree_signature(&b));
    }

    #[test]
    fn opml_tree_signature_flips_on_sidebar_visible_changes() {
        let tree = |folders: Vec<Folder>, standalone: Vec<Feed>| OpmlFile {
            folders,
            standalone_feeds: standalone,
        };
        let base = tree(
            vec![Folder {
                name: "Tech".to_string(),
                external_id: None,
                feeds: vec![test_feed("f1", Some("One"), None)],
            }],
            vec![test_feed("f2", None, None)],
        );
        let base_sig = opml_tree_signature(&base);

        // An untouched rebuild of the same tree is unchanged.
        let same = tree(
            vec![Folder {
                name: "Tech".to_string(),
                external_id: None,
                feeds: vec![test_feed("f1", Some("One"), None)],
            }],
            vec![test_feed("f2", None, None)],
        );
        assert_eq!(base_sig, opml_tree_signature(&same));

        // Display-name change (server set a title for a feed). Note the
        // base resolves edited_name.or(name) to "One", so the rename
        // must produce a different resolved display name to flip.
        let renamed = tree(
            vec![Folder {
                name: "Tech".to_string(),
                external_id: None,
                feeds: vec![test_feed("f1", None, Some("One Renamed"))],
            }],
            vec![test_feed("f2", None, None)],
        );
        assert_ne!(base_sig, opml_tree_signature(&renamed));

        // Feed moved out of its folder.
        let moved = tree(
            Vec::new(),
            vec![
                test_feed("f1", Some("One"), None),
                test_feed("f2", None, None),
            ],
        );
        assert_ne!(base_sig, opml_tree_signature(&moved));

        // New subscription added.
        let added = tree(
            vec![Folder {
                name: "Tech".to_string(),
                external_id: None,
                feeds: vec![test_feed("f1", Some("One"), None)],
            }],
            vec![test_feed("f2", None, None), test_feed("f3", None, None)],
        );
        assert_ne!(base_sig, opml_tree_signature(&added));

        // Subscription removed (the empty tree also differs from base).
        assert_ne!(base_sig, opml_tree_signature(&tree(Vec::new(), Vec::new())));
    }

    #[test]
    fn refresh_progress_starts_zero_and_clones_share_atomics() {
        use std::sync::atomic::Ordering;
        let p = RefreshProgress::new();
        assert_eq!(p.total.load(Ordering::Relaxed), 0);
        assert_eq!(p.completed.load(Ordering::Relaxed), 0);
        // Clones share the same atomics (the runtime side increments a clone
        // while the GTK poll loop reads the original).
        let p2 = p.clone();
        p2.completed.fetch_add(4, Ordering::Relaxed);
        p2.total.store(10, Ordering::Relaxed);
        assert_eq!(p.completed.load(Ordering::Relaxed), 4);
        assert_eq!(p.total.load(Ordering::Relaxed), 10);
    }
}
