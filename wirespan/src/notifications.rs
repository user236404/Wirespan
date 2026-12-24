// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! New-article notifications: through GLib on Linux, and as Windows'
//! "toasts" there, for which GLib has nothing.

#[cfg(windows)]
#[path = "notifications/toasts.rs"]
mod desktop;
#[cfg(not(windows))]
#[path = "notifications/gio.rs"]
mod desktop;

pub use desktop::{send, withdraw};

/// One notification. Another with the same `id` replaces it.
pub struct Notification<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    /// What a click opens, as the `app.open-article` action takes it: a
    /// feed's address and an article's id. Without an article, the feed.
    pub feed_url: &'a str,
    pub article_id: &'a str,
}
