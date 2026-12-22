// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The Settings window's Accounts pane (NetNewsWire's
//! `AccountsPreferencesViewController`). Wirespan shows one account at a
//! time, so the pane shows that one: its name, and for a service its
//! username and server, with Sign Out. Under it are buttons that open
//! the sign-in window of each service Wirespan syncs with.
//!
//! The backend is chosen when Wirespan starts (`Account::new`), so a
//! sign-out takes effect at the next start, as a sign-in does. Signing
//! out removes the login from the keyring at once, and an alert offers
//! to quit now so the switch happens on the next open.

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use vir_gtk::widgets::{Alert, Appearance};

use super::settings::Pane;
use crate::database::accounts::{Account, RemoteLogin, stored_remote_login};
use crate::database::delegate::MINIFLUX_ENDPOINT_KEY;
use crate::network::inoreader::ReaderAPIVariant;
use crate::paths::AccountKind;
use crate::ui::window::WirespanWindow;

/// Which backend the running account is, as far as signing out goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Local,
    Miniflux,
    ReaderAPI(ReaderAPIVariant),
}

impl Kind {
    fn of(account: &Account) -> Self {
        if account.is_local_account() {
            Self::Local
        } else if account.is_miniflux_account() {
            Self::Miniflux
        } else {
            Self::ReaderAPI(
                account
                    .reader_api_variant()
                    .unwrap_or(ReaderAPIVariant::Inoreader),
            )
        }
    }

    /// The keyring ids that hold this account's login.
    fn keyring_ids(self) -> &'static [&'static str] {
        match self {
            Self::Local => &[],
            Self::Miniflux => &["miniflux", "miniflux-basic"],
            Self::ReaderAPI(ReaderAPIVariant::Inoreader) => &["inoreader"],
            Self::ReaderAPI(ReaderAPIVariant::FreshRSS) => &["freshrss"],
            Self::ReaderAPI(ReaderAPIVariant::BazQux) => &["bazqux"],
            Self::ReaderAPI(ReaderAPIVariant::TheOldReader) => &["theoldreader"],
        }
    }
}

/// The name an account goes by, as the sidebar heads it.
fn login_name(login: Option<&RemoteLogin>) -> &'static str {
    match login {
        None => "On My Computer",
        Some(RemoteLogin::Miniflux) => "Miniflux",
        Some(RemoteLogin::ReaderAPI { variant, .. }) => variant.display_name(),
    }
}

/// The server to show: a fixed host's address without the scheme, or
/// the address a self-hosted account was set up with.
fn server_text(kind: Kind, stored: Option<&str>) -> Option<String> {
    let fixed = match kind {
        Kind::ReaderAPI(variant) => variant.host(),
        Kind::Local | Kind::Miniflux => None,
    };
    let url = fixed.or(stored)?;
    let shown = url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/');
    (!shown.is_empty()).then(|| shown.to_string())
}

/// What the pane shows under the account's name, read from the keyring
/// and the account's `db_info` on the runtime.
struct Details {
    username: Option<String>,
    server: Option<String>,
}

async fn details(kind: Kind, account: std::sync::Arc<Account>) -> Details {
    use crate::network::credentials::{fetch_credentials, fetch_endpoint};
    let mut username = None;
    for id in kind.keyring_ids() {
        if let Ok(Some(creds)) = fetch_credentials(id).await {
            username = Some(creds.username).filter(|u| !u.is_empty());
            break;
        }
    }
    let stored = match kind {
        Kind::Miniflux => account
            .db_info_get_for(AccountKind::Miniflux, MINIFLUX_ENDPOINT_KEY)
            .await
            .ok()
            .flatten(),
        Kind::ReaderAPI(variant) if variant.needs_endpoint() => {
            fetch_endpoint(variant.keyring_id()).await.ok().flatten()
        }
        _ => None,
    };
    Details {
        username,
        server: server_text(kind, stored.as_deref()),
    }
}

/// Remove the account's login (and a self-hosted account's address),
/// then report the login the next start will use.
async fn sign_out(kind: Kind) -> Result<Option<RemoteLogin>, String> {
    use crate::network::credentials::{delete_account, delete_credentials};
    match kind {
        Kind::Local => {}
        Kind::Miniflux => {
            for id in kind.keyring_ids() {
                delete_credentials(id).await.map_err(|e| e.to_string())?;
            }
        }
        Kind::ReaderAPI(variant) => {
            delete_account(variant.keyring_id())
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(stored_remote_login().await)
}

/// Opens one service's sign-in window over the main window.
type OpenSignIn = fn(&WirespanWindow);

/// A value label in the pane's controls column.
fn value_label(text: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .selectable(true)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .max_width_chars(40)
        .build();
    label.add_css_class("nnw-settings-value");
    label
}

pub(crate) fn pane(_settings: &gio::Settings, parent: &WirespanWindow) -> gtk::Widget {
    let account = parent.account();
    let kind = Kind::of(&account);
    let pane = Pane::new();

    let name = super::sidebar::account_name(&account);
    let name_label = value_label(name);
    name_label.add_css_class("heading");
    pane.row("Account:", &name_label);

    if kind != Kind::Local {
        let username = value_label("…");
        pane.row("Username:", &username);
        let server = value_label("…");
        pane.row("Server:", &server);
        {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let account = account.clone();
            crate::spawn_on_runtime(async move {
                let _ = tx.send(details(kind, account).await);
            });
            let username = username.downgrade();
            let server = server.downgrade();
            glib::spawn_future_local(async move {
                let Ok(details) = rx.await else {
                    return;
                };
                if let Some(label) = username.upgrade() {
                    label.set_text(details.username.as_deref().unwrap_or("Not signed in"));
                }
                if let Some(label) = server.upgrade() {
                    label.set_text(details.server.as_deref().unwrap_or("—"));
                }
            });
        }

        let sign_out_button = gtk::Button::with_label("Sign Out…");
        pane.more(&sign_out_button);
        let status = pane.help(&format!(
            "Signing out removes the {name} login from this computer. Your subscriptions stay on the server."
        ));
        let parent = parent.downgrade();
        sign_out_button.connect_clicked(move |button| {
            confirm_sign_out(button, &status, kind, name, parent.clone());
        });
    } else {
        pane.help("Subscriptions are kept on this computer.");
    }

    pane.group();
    let add = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let services: [(&str, OpenSignIn); 5] = [
        ("Inoreader…", crate::ui::update_credentials_dialog::present),
        ("Miniflux…", crate::ui::miniflux_account_dialog::present),
        ("FreshRSS…", |w| {
            crate::ui::reader_api_account_dialog::present(w, ReaderAPIVariant::FreshRSS)
        }),
        ("BazQux…", |w| {
            crate::ui::reader_api_account_dialog::present(w, ReaderAPIVariant::BazQux)
        }),
        ("The Old Reader…", |w| {
            crate::ui::reader_api_account_dialog::present(w, ReaderAPIVariant::TheOldReader)
        }),
    ];
    for (label, open) in services {
        let button = gtk::Button::with_label(label);
        button.set_halign(gtk::Align::Start);
        let parent = parent.downgrade();
        button.connect_clicked(move |_| {
            if let Some(parent) = parent.upgrade() {
                open(&parent);
            }
        });
        add.append(&button);
    }
    pane.row("Add Account:", &add);
    pane.help(
        "Wirespan shows one account at a time. A new account takes over the next time Wirespan opens, once you’ve signed out of the one before it.",
    );
    pane.widget()
}

/// Ask before signing out, then sign out and offer to quit, which is
/// when the switch happens.
fn confirm_sign_out(
    button: &gtk::Button,
    status: &gtk::Label,
    kind: Kind,
    name: &'static str,
    parent: glib::WeakRef<WirespanWindow>,
) {
    let settings_window = button.root().and_downcast::<gtk::Window>();
    let alert = Alert::new(
        Some(&format!("Sign out of {name}?")),
        Some(&format!(
            "Wirespan forgets this account’s login. Your subscriptions and articles stay on {name}; Wirespan stops syncing with it the next time it opens."
        )),
    );
    alert.add_response("cancel", "Cancel");
    alert.add_response("sign-out", "Sign Out");
    alert.set_response_appearance("sign-out", Appearance::Destructive);
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");

    let button = button.downgrade();
    let status = status.downgrade();
    let anchor = settings_window.as_ref().map(|w| w.downgrade());
    alert.connect_response(move |response| {
        if response != "sign-out" {
            return;
        }
        if let Some(button) = button.upgrade() {
            button.set_sensitive(false);
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        crate::spawn_on_runtime(async move {
            let _ = tx.send(sign_out(kind).await);
        });
        let button = button.clone();
        let status = status.clone();
        let parent = parent.clone();
        let anchor = anchor.clone();
        glib::spawn_future_local(async move {
            let outcome = rx
                .await
                .unwrap_or_else(|_| Err("it didn’t finish".to_string()));
            match outcome {
                Ok(next) => {
                    if let Some(status) = status.upgrade() {
                        status.set_text(&format!(
                            "Signed out of {name}. Wirespan opens with {} next time.",
                            login_name(next.as_ref())
                        ));
                    }
                    offer_quit(name, next.as_ref(), parent, anchor);
                }
                Err(e) => {
                    if let Some(button) = button.upgrade() {
                        button.set_sensitive(true);
                    }
                    if let Some(status) = status.upgrade() {
                        status.set_text(&format!("Couldn’t sign out: {e}"));
                    }
                }
            }
        });
    });
    alert.present(settings_window.as_ref());
}

/// After a sign-out: the switch needs a fresh start, so offer to quit.
fn offer_quit(
    name: &str,
    next: Option<&RemoteLogin>,
    parent: glib::WeakRef<WirespanWindow>,
    anchor: Option<glib::WeakRef<gtk::Window>>,
) {
    let alert = Alert::new(
        Some(&format!("Signed out of {name}")),
        Some(&format!(
            "Wirespan will open with {} next time. Quit now to switch?",
            login_name(next)
        )),
    );
    alert.add_response("later", "Later");
    alert.add_response("quit", "Quit Now");
    alert.set_response_appearance("quit", Appearance::Suggested);
    alert.set_default_response(Some("quit"));
    alert.set_close_response("later");
    alert.connect_response(move |response| {
        if response == "quit"
            && let Some(parent) = parent.upgrade()
        {
            parent.act_quit();
        }
    });
    let anchor = anchor.and_then(|w| w.upgrade());
    alert.present(anchor.as_ref());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_show_without_the_scheme() {
        assert_eq!(
            server_text(Kind::ReaderAPI(ReaderAPIVariant::BazQux), None).as_deref(),
            Some("bazqux.com")
        );
        assert_eq!(
            server_text(
                Kind::ReaderAPI(ReaderAPIVariant::FreshRSS),
                Some("https://rss.example.com/api/greader.php")
            )
            .as_deref(),
            Some("rss.example.com/api/greader.php")
        );
        assert_eq!(
            server_text(Kind::Miniflux, Some("http://10.0.0.2:8080/")).as_deref(),
            Some("10.0.0.2:8080")
        );
        assert_eq!(server_text(Kind::Miniflux, None), None);
        assert_eq!(server_text(Kind::Local, None), None);
    }

    #[test]
    fn every_service_signs_out_of_its_own_logins() {
        assert!(Kind::Local.keyring_ids().is_empty());
        assert_eq!(
            Kind::Miniflux.keyring_ids(),
            &["miniflux", "miniflux-basic"]
        );
        for variant in ReaderAPIVariant::ALL {
            assert_eq!(
                Kind::ReaderAPI(variant).keyring_ids(),
                &[variant.keyring_id()]
            );
        }
    }

    #[test]
    fn next_account_is_named_as_the_sidebar_names_it() {
        assert_eq!(login_name(None), "On My Computer");
        assert_eq!(login_name(Some(&RemoteLogin::Miniflux)), "Miniflux");
        assert_eq!(
            login_name(Some(&RemoteLogin::ReaderAPI {
                variant: ReaderAPIVariant::TheOldReader,
                endpoint: None,
            })),
            "The Old Reader"
        );
    }
}
