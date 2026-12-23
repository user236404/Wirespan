// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

use std::cell::RefCell;
use std::collections::HashMap;

use gtk::prelude::*;
use gtk::{gio, glib};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager, ToastNotifier};
use windows::core::{HSTRING, Result};

use super::Notification;

thread_local! {
    /// The ones sent, by their id. Windows tells of a click only while
    /// they exist, and takes one back by them.
    static SENT: RefCell<HashMap<String, ToastNotification>> = RefCell::default();
}

pub fn send(_app: &gtk::Application, notification: &Notification) {
    if let Err(error) = show(notification) {
        tracing::warn!(%error, "Windows took no notification");
    }
}

/// Take a notification back. One that is gone already does no harm.
pub fn withdraw(_app: &gtk::Application, id: &str) {
    if let Some(toast) = SENT.with_borrow_mut(|sent| sent.remove(id)) {
        let _ = notifier().and_then(|notifier| notifier.Hide(&toast));
    }
}

fn notifier() -> Result<ToastNotifier> {
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(crate::preferences::APP_ID))
}

fn show(notification: &Notification) -> Result<()> {
    crate::win32::register_app()?;
    let content = XmlDocument::new()?;
    content.LoadXml(&HSTRING::from(markup(notification)))?;
    let toast = ToastNotification::CreateToastNotification(&content)?;
    toast.SetTag(&HSTRING::from(tag(notification.id)))?;

    let target = (
        notification.feed_url.to_owned(),
        notification.article_id.to_owned(),
    );
    // Windows calls from a thread of its own.
    toast.Activated(&TypedEventHandler::new(move |_, _| {
        let target = target.clone();
        glib::idle_add_once(move || {
            if let Some(app) = gio::Application::default() {
                app.activate_action("open-article", Some(&target.to_variant()));
            }
        });
        Ok(())
    }))?;
    notifier()?.Show(&toast)?;
    SENT.with_borrow_mut(|sent| sent.insert(notification.id.to_owned(), toast));
    Ok(())
}

fn markup(notification: &Notification) -> String {
    format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text>\
         </binding></visual></toast>",
        text(notification.title),
        text(notification.body),
    )
}

/// `plain` in XML, which has no place for most control characters.
fn text(plain: &str) -> glib::GString {
    let plain: String = plain.chars().filter(|c| !c.is_control()).collect();
    glib::markup_escape_text(&plain)
}

/// Windows' name for a notification, which can't be as long as an id.
fn tag(id: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    id.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_title_makes_a_valid_notification() {
        let notification = Notification {
            id: "article-1",
            title: "Tom & <b>Jerry</b>",
            body: "\"It's\" \u{1}here",
            feed_url: "https://example.com/feed?a=1&b=2",
            article_id: "1",
        };
        let content = XmlDocument::new().unwrap();
        content
            .LoadXml(&HSTRING::from(markup(&notification)))
            .expect("well-formed");
        assert_eq!(tag(notification.id).len(), 16);
    }
}
