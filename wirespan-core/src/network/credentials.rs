// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Logins in the desktop's keyring (the Secret Service).

use crate::error::Result;
use oo7::dbus::{Collection, Service};
use std::collections::HashSet;

pub struct Credentials {
    pub username: String,
    pub password: Option<String>,
}

const APPLICATION: (&str, &str) = ("application", "wirespan");
const ACCOUNT_ID: &str = "account-id";

/// How the desktop lists an entry, and where its user name is kept.
const LABEL_PREFIX: &str = "wirespan: ";

async fn keyring() -> Result<Collection> {
    Ok(Service::new().await?.default_collection().await?)
}

/// The keyring if there is one. `keyring` makes one when it's missing, and
/// the desktop then asks for a password for it: right for storing a login,
/// but only looking for one held up the window at launch until that was
/// answered (a new desktop, or one that logs in by itself).
async fn existing_keyring() -> Result<Option<Collection>> {
    Ok(Service::new()
        .await?
        .with_alias(Service::DEFAULT_COLLECTION)
        .await?)
}

/// The keyring, unlocked. It is locked after an automatic login to the
/// desktop, for one; the desktop then asks for its password.
async fn unlocked_keyring() -> Result<Collection> {
    let keyring = keyring().await?;
    if keyring.is_locked().await? {
        keyring.unlock(None).await?;
    }
    Ok(keyring)
}

/// Store a login, replacing the one there is. Without a password there is
/// nothing to store.
pub async fn store_credentials(account_id: &str, creds: &Credentials) -> Result<()> {
    if let Some(password) = &creds.password {
        unlocked_keyring()
            .await?
            .create_item(
                &format!("{LABEL_PREFIX}{}", creds.username),
                &[(ACCOUNT_ID, account_id), APPLICATION],
                password.as_bytes(),
                true,
                None,
            )
            .await?;
    }
    Ok(())
}

/// Remove every stored secret for `account_id`. Used when a login of
/// another kind replaces it, so the two can't both be on file.
pub async fn delete_credentials(account_id: &str) -> Result<()> {
    let items = unlocked_keyring()
        .await?
        .search_items(&[(ACCOUNT_ID, account_id), APPLICATION])
        .await?;
    for item in items {
        item.delete(None).await?;
    }
    Ok(())
}

/// The account ids Wirespan has a login stored under, from one search of
/// the keyring. Each `fetch_credentials` opens its own Secret Service
/// session; checking six possible logins that way at launch meant six
/// sessions, one after another, before the window could appear. Doesn't
/// need the keyring unlocked, so it never asks for a password.
pub async fn stored_account_ids() -> Result<HashSet<String>> {
    let mut ids = HashSet::new();
    let Some(keyring) = existing_keyring().await? else {
        return Ok(ids);
    };
    for item in keyring.search_items(&[APPLICATION]).await? {
        if let Some(id) = item.attributes().await?.remove(ACCOUNT_ID) {
            ids.insert(id);
        }
    }
    Ok(ids)
}

pub async fn fetch_credentials(account_id: &str) -> Result<Option<Credentials>> {
    let items = unlocked_keyring()
        .await?
        .search_items(&[(ACCOUNT_ID, account_id), APPLICATION])
        .await?;
    let Some(item) = items.first() else {
        return Ok(None);
    };
    let label = item.label().await?;
    Ok(Some(Credentials {
        username: label
            .strip_prefix(LABEL_PREFIX)
            .unwrap_or(&label)
            .to_string(),
        password: String::from_utf8(item.secret().await?.to_vec()).ok(),
    }))
}

/// The keyring id a self-hosted account's server address is kept under,
/// beside its login: `freshrss` → `freshrss-endpoint`.
pub fn endpoint_account_id(account_id: &str) -> String {
    format!("{account_id}-endpoint")
}

/// Store the server address for `account_id` (a FreshRSS account's
/// URL), replacing any earlier one. It sits in the keyring next to the
/// login so the two are added and removed together.
pub async fn store_endpoint(account_id: &str, endpoint: &str) -> Result<()> {
    store_credentials(
        &endpoint_account_id(account_id),
        &Credentials {
            username: format!("{account_id} server"),
            password: Some(endpoint.to_string()),
        },
    )
    .await
}

/// The server address stored for `account_id`, if any.
pub async fn fetch_endpoint(account_id: &str) -> Result<Option<String>> {
    Ok(fetch_credentials(&endpoint_account_id(account_id))
        .await?
        .and_then(|creds| creds.password)
        .filter(|url| !url.is_empty()))
}

/// Copy every login another application stored the way this one does, for
/// the move from Viaduct. Logins that are here already stay.
pub async fn copy_logins_from(application: &str) -> Result<usize> {
    let have = stored_account_ids().await?;
    let prefix = format!("{application}: ");
    let mut copied = 0;
    let Some(keyring) = existing_keyring().await? else {
        return Ok(copied);
    };
    if keyring
        .search_items(&[(APPLICATION.0, application)])
        .await?
        .is_empty()
    {
        return Ok(copied);
    }
    for item in unlocked_keyring()
        .await?
        .search_items(&[(APPLICATION.0, application)])
        .await?
    {
        let Some(id) = item.attributes().await?.remove(ACCOUNT_ID) else {
            continue;
        };
        if have.contains(&id) {
            continue;
        }
        let label = item.label().await?;
        let login = Credentials {
            username: label.strip_prefix(&prefix).unwrap_or(&label).to_string(),
            password: String::from_utf8(item.secret().await?.to_vec()).ok(),
        };
        store_credentials(&id, &login).await?;
        copied += 1;
    }
    Ok(copied)
}

/// Remove an account's login and its server address: signing out.
pub async fn delete_account(account_id: &str) -> Result<()> {
    delete_credentials(account_id).await?;
    delete_credentials(&endpoint_account_id(account_id)).await
}
