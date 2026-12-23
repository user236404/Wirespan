// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

use gtk::gio;
use gtk::prelude::*;

use super::Notification;

pub fn send(app: &gtk::Application, notification: &Notification) {
    let shown = gio::Notification::new(notification.title);
    shown.set_body(Some(notification.body));
    shown.set_priority(gio::NotificationPriority::Normal);
    shown.set_default_action_and_target_value(
        "app.open-article",
        Some(&(notification.feed_url, notification.article_id).to_variant()),
    );
    app.send_notification(Some(notification.id), &shown);
}

/// Take a notification back. One that is gone already does no harm.
pub fn withdraw(app: &gtk::Application, id: &str) {
    app.withdraw_notification(id);
}
