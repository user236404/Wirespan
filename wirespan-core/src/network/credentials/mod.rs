// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Logins in the system's store for them: the desktop's keyring on Linux,
//! the Credential Manager on Windows.

#[cfg(not(windows))]
mod secret_service;
#[cfg(not(windows))]
use secret_service as store;

#[cfg(windows)]
mod credential_manager;
#[cfg(windows)]
use credential_manager as store;

use crate::error::Result;

#[cfg(not(windows))]
pub use store::copy_logins_from;
pub use store::{delete_credentials, fetch_credentials, store_credentials, stored_account_ids};

pub struct Credentials {
    pub username: String,
    pub password: Option<String>,
}

/// The id a self-hosted account's server address is kept under,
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

/// Remove an account's login and its server address: signing out.
pub async fn delete_account(account_id: &str) -> Result<()> {
    delete_credentials(account_id).await?;
    delete_credentials(&endpoint_account_id(account_id)).await
}
