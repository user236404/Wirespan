// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Sign in to FreshRSS, BazQux or The Old Reader (port of NNW's
//! `AccountsReaderAPIWindowController`). Fields: the server URL, for
//! FreshRSS only, then the username and password. Sign In checks the
//! login with the service's ClientLogin first and stores it in the
//! Secret Service only when the service accepts it, so a typo can't
//! replace a working login. Built like the Miniflux dialog, which the
//! NetNewsWire look restyles as it does every account window.

use gtk::glib;
use gtk::prelude::*;

use crate::database::accounts::{RemoteLogin, stored_remote_login};
use crate::network::inoreader::{ReaderAPICaller, ReaderAPIVariant};
use crate::ui::rows;
use crate::ui::window::ViaductWindow;

/// What the sign-in leg found, handed from the tokio side back to the
/// main loop. The network check and the keyring both need the tokio
/// runtime (issue #1), so they run there.
enum SignInOutcome {
    /// Stored. `active` is the login the next start activates, and
    /// `server_changed` says a FreshRSS address replaced another one.
    Stored {
        active: Option<RemoteLogin>,
        server_changed: bool,
    },
    StoreFailed(String),
    Rejected(String),
}

/// The help text over the fields.
fn description(variant: ReaderAPIVariant) -> String {
    match variant {
        ReaderAPIVariant::FreshRSS => "Your FreshRSS server (for example https://rss.example.com) and your username with its API password, which is set in FreshRSS under Settings \u{2192} Profile \u{2192} API management and is not your web password. Signing in checks the login with your server first.".to_string(),
        other => format!(
            "The username or email and password of your {} account. Signing in checks the login with {} first.",
            other.display_name(),
            other.display_name()
        ),
    }
}

/// Why a sign-in failed, in words for the dialog.
fn rejection_message(variant: ReaderAPIVariant, error: &crate::error::ViaductError) -> String {
    use crate::error::{NetworkError, ViaductError};
    let name = variant.display_name();
    match error {
        ViaductError::Network(NetworkError::Auth(detail)) if detail.contains("HTTP 404") => {
            format!(
                "{name} wasn’t found at that address. Check the server URL; its Reader API is at /api/greader.php."
            )
        }
        ViaductError::Network(NetworkError::Auth(detail))
            if detail.contains("HTTP 401") || detail.contains("HTTP 403") =>
        {
            format!("{name} didn’t accept this username and password.")
        }
        ViaductError::Network(NetworkError::Http(e)) if e.is_connect() || e.is_timeout() => {
            format!("Couldn’t reach {name}: {e}")
        }
        other => format!("Couldn’t sign in to {name}: {other}"),
    }
}

/// Build and present the sign-in window for `variant` (not Inoreader,
/// which has its own credentials window).
pub fn present(parent: &ViaductWindow, variant: ReaderAPIVariant) {
    let name = variant.display_name();
    let description = description(variant);
    let group = rows::group(Some(&format!("{name} account")), Some(&description));

    let (endpoint_row, endpoint_entry) = rows::entry_row(
        Some("Server URL"),
        None,
        None,
        Some("https://rss.example.com"),
    );
    endpoint_entry.set_input_purpose(gtk::InputPurpose::Url);
    let (user_row, user_entry) = rows::entry_row(Some("Username"), None, None, None);
    let (password_row, password_entry) = rows::entry_row(Some("Password"), None, None, None);
    password_entry.set_visibility(false);
    password_entry.set_input_purpose(gtk::InputPurpose::Password);
    if variant.needs_endpoint() {
        group.add(&endpoint_row);
    }
    group.add(&user_row);
    group.add(&password_row);

    let status = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .wrap(true)
        .visible(false)
        .build();

    // Pre-fill an existing login for this service (best-effort: a locked
    // or empty keyring leaves the fields blank).
    let (prefill_tx, prefill_rx) = tokio::sync::oneshot::channel();
    crate::spawn_on_runtime(async move {
        let id = variant.keyring_id();
        let creds = crate::network::credentials::fetch_credentials(id)
            .await
            .ok()
            .flatten();
        let endpoint = crate::network::credentials::fetch_endpoint(id)
            .await
            .ok()
            .flatten();
        let _ = prefill_tx.send((creds, endpoint));
    });
    {
        let endpoint_entry = endpoint_entry.clone();
        let user_entry = user_entry.clone();
        let password_entry = password_entry.clone();
        glib::spawn_future_local(async move {
            if let Ok((creds, endpoint)) = prefill_rx.await {
                if let Some(url) = endpoint {
                    endpoint_entry.set_text(&url);
                }
                if let Some(creds) = creds {
                    user_entry.set_text(&creds.username);
                    password_entry.set_text(creds.password.as_deref().unwrap_or_default());
                }
            }
        });
    }

    let buttons = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .halign(gtk::Align::End)
        .spacing(12)
        .build();
    let cancel = gtk::Button::builder().label("Cancel").build();
    let sign_in = gtk::Button::builder()
        .label("Sign In")
        .css_classes(["suggested-action"])
        .build();
    buttons.append(&cancel);
    buttons.append(&sign_in);

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(24)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .build();
    content.append(group.widget());
    content.append(&status);
    content.append(&buttons);

    let window = gtk::Window::builder()
        .title(format!("Add {name} Account"))
        .transient_for(parent)
        .modal(true)
        .default_width(480)
        .child(&content)
        .build();
    window.set_titlebar(Some(&gtk::HeaderBar::new()));
    window.set_default_widget(Some(&sign_in));
    crate::ui::close_on_escape(&window);
    // Return in any field signs in. Not through the window's default
    // widget: the NetNewsWire look moves the buttons into its own footer,
    // which clears the default.
    for entry in [&endpoint_entry, &user_entry, &password_entry] {
        let sign_in = sign_in.downgrade();
        entry.connect_activate(move |_| {
            if let Some(button) = sign_in.upgrade()
                && button.is_sensitive()
            {
                button.emit_clicked();
            }
        });
    }

    {
        let window = window.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        });
    }

    let account = parent.account();
    let window_for_sign_in = window.downgrade();
    sign_in.connect_clicked(move |button| {
        let endpoint_text = endpoint_entry.text().trim().to_string();
        let username = user_entry.text().trim().to_string();
        let password = password_entry.text().to_string();
        let show = |text: &str| {
            status.set_text(text);
            status.set_visible(true);
        };

        let api_url = if variant.needs_endpoint() {
            match variant.api_base_url(Some(&endpoint_text)) {
                Some(url) => Some(url.to_string()),
                None => {
                    show("Enter your server’s address, for example https://rss.example.com.");
                    return;
                }
            }
        } else {
            None
        };
        if username.is_empty() || password.is_empty() {
            show("Enter your username and password.");
            return;
        }

        button.set_sensitive(false);
        show(&format!("Signing in to {}…", variant.display_name()));
        let (outcome_tx, outcome_rx) = tokio::sync::oneshot::channel();
        crate::spawn_on_runtime(async move {
            let _ = outcome_tx.send(sign_in_and_store(variant, api_url, username, password).await);
        });

        let button = button.clone();
        let status = status.clone();
        let window = window_for_sign_in.clone();
        let account = account.clone();
        glib::spawn_future_local(async move {
            let outcome = outcome_rx.await;
            let Some(window) = window.upgrade() else {
                return;
            };
            let show = |text: &str| {
                status.set_text(text);
                status.set_visible(true);
            };
            match outcome {
                Ok(SignInOutcome::Stored {
                    active,
                    server_changed,
                }) => {
                    if server_changed {
                        forget_server_state(&account, variant).await;
                    }
                    let parent = window
                        .transient_for()
                        .and_then(|p| p.downcast::<ViaductWindow>().ok());
                    window.close();
                    if let Some(parent) = parent {
                        parent.show_toast_public(&signed_in_message(
                            variant,
                            account.reader_api_variant() == Some(variant),
                            active.as_ref(),
                        ));
                    }
                }
                Ok(SignInOutcome::StoreFailed(e)) => {
                    button.set_sensitive(true);
                    show(&format!("Signed in, but the login couldn’t be saved: {e}"));
                }
                Ok(SignInOutcome::Rejected(message)) => {
                    button.set_sensitive(true);
                    show(&message);
                }
                Err(_) => {
                    button.set_sensitive(true);
                    show("Signing in didn’t finish; try again.");
                }
            }
        });
    });

    window.present();
}

/// Check the login with the service, then store it (and FreshRSS's
/// server address) in the keyring. Runs on the tokio runtime.
async fn sign_in_and_store(
    variant: ReaderAPIVariant,
    api_url: Option<String>,
    username: String,
    password: String,
) -> SignInOutcome {
    use crate::network::credentials::{
        Credentials, fetch_endpoint, store_credentials, store_endpoint,
    };
    let caller = ReaderAPICaller::with_endpoint(variant, api_url.as_deref());
    if let Err(e) = caller.validate_credentials(&username, &password).await {
        return SignInOutcome::Rejected(rejection_message(variant, &e));
    }
    let id = variant.keyring_id();
    let mut server_changed = false;
    if let Some(url) = &api_url {
        let previous = fetch_endpoint(id).await.ok().flatten();
        server_changed = previous.is_some_and(|p| p != *url);
        if let Err(e) = store_endpoint(id, url).await {
            return SignInOutcome::StoreFailed(e.to_string());
        }
    }
    let creds = Credentials {
        username,
        password: Some(password),
    };
    if let Err(e) = store_credentials(id, &creds).await {
        return SignInOutcome::StoreFailed(e.to_string());
    }
    SignInOutcome::Stored {
        active: stored_remote_login().await,
        server_changed,
    }
}

/// A different FreshRSS server: its item ids and fetch history aren't
/// the old server's, so its sync markers start over.
async fn forget_server_state(
    account: &crate::database::accounts::Account,
    variant: ReaderAPIVariant,
) {
    use crate::database::delegate::{ReaderAPIMarker, reader_api_key};
    for marker in [
        ReaderAPIMarker::SubscriptionsCget,
        ReaderAPIMarker::TagsCget,
        ReaderAPIMarker::LastArticleFetch,
    ] {
        let key = reader_api_key(variant, marker);
        for key in [format!("{key}-etag"), format!("{key}-last-modified"), key] {
            if let Err(e) = account.db_info_set(&key, "").await {
                tracing::warn!(?e, key, "couldn't reset a sync marker");
            }
        }
    }
}

/// The toast after a sign-in: the backend is chosen when Viaduct starts,
/// so a new service takes over at the next start, unless a login that
/// comes first is still stored.
fn signed_in_message(
    variant: ReaderAPIVariant,
    already_active: bool,
    active: Option<&RemoteLogin>,
) -> String {
    let name = variant.display_name();
    if already_active {
        return format!("{name} login updated.");
    }
    match active {
        Some(RemoteLogin::ReaderAPI { variant: v, .. }) if *v == variant => {
            format!("Signed in to {name}. Restart viaduct to switch to it, then refresh.")
        }
        Some(other) => {
            let other = match other {
                RemoteLogin::Miniflux => "Miniflux",
                RemoteLogin::ReaderAPI { variant, .. } => variant.display_name(),
            };
            format!(
                "Signed in to {name}, but {other} is signed in too and stays active. Sign out of {other} in Settings \u{2192} Accounts, then restart viaduct."
            )
        }
        None => format!("Signed in to {name}, but the login couldn’t be read back."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_say_which_account_becomes_active() {
        let fresh = ReaderAPIVariant::FreshRSS;
        assert_eq!(
            signed_in_message(fresh, true, None),
            "FreshRSS login updated."
        );
        let own = RemoteLogin::ReaderAPI {
            variant: fresh,
            endpoint: Some("https://rss.example.com/api/greader.php".into()),
        };
        assert!(signed_in_message(fresh, false, Some(&own)).contains("Restart viaduct"));
        let other = signed_in_message(fresh, false, Some(&RemoteLogin::Miniflux));
        assert!(other.contains("Miniflux is signed in too"), "{other}");
    }

    #[test]
    fn descriptions_name_the_service() {
        assert!(description(ReaderAPIVariant::FreshRSS).contains("API password"));
        assert!(description(ReaderAPIVariant::BazQux).contains("BazQux"));
        assert!(description(ReaderAPIVariant::TheOldReader).contains("The Old Reader"));
    }
}
