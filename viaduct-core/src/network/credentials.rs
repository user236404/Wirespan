// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

use crate::error::Result;
use oo7::dbus::Service;

pub struct Credentials {
    pub username: String,
    pub password: Option<String>,
}

pub async fn store_credentials(account_id: &str, creds: &Credentials) -> Result<()> {
    let service = Service::new()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to connect to Secret Service: {}", e))?;
    let collection = service
        .default_collection()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to open default collection: {}", e))?;

    let mut attributes = std::collections::HashMap::new();
    attributes.insert("account-id", account_id);
    attributes.insert("application", "viaduct");

    if let Some(password) = &creds.password {
        collection
            .create_item(
                &format!("viaduct: {}", creds.username),
                &attributes,
                password.as_bytes(),
                true,
                None,
            )
            .await
            .map_err(|e| anyhow::anyhow!("Failed to store secret: {}", e))?;
    }

    Ok(())
}

/// Remove every stored secret for `account_id`. Used when a login of
/// another kind replaces it, so the two can't both be on file.
pub async fn delete_credentials(account_id: &str) -> Result<()> {
    let service = Service::new()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to connect to Secret Service: {}", e))?;
    let collection = service
        .default_collection()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to open default collection: {}", e))?;

    let mut attributes = std::collections::HashMap::new();
    attributes.insert("account-id", account_id);
    attributes.insert("application", "viaduct");

    let items = collection
        .search_items(&attributes)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to search secrets: {}", e))?;
    for item in items {
        item.delete(None)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to delete secret: {}", e))?;
    }
    Ok(())
}

/// The account ids Viaduct has a login stored under, from one search of
/// the keyring. Each `fetch_credentials` opens its own Secret Service
/// session; checking six possible logins that way at launch meant six
/// sessions, one after another, before the window could appear.
pub async fn stored_account_ids() -> Result<std::collections::HashSet<String>> {
    let service = Service::new()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to connect to Secret Service: {}", e))?;
    let collection = service
        .default_collection()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to open default collection: {}", e))?;
    let mut attributes = std::collections::HashMap::new();
    attributes.insert("application", "viaduct");
    let items = collection
        .search_items(&attributes)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to search secrets: {}", e))?;
    let mut ids = std::collections::HashSet::new();
    for item in items {
        let attributes = item
            .attributes()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to read secret attributes: {}", e))?;
        if let Some(id) = attributes.get("account-id") {
            ids.insert(id.clone());
        }
    }
    Ok(ids)
}

pub async fn fetch_credentials(account_id: &str) -> Result<Option<Credentials>> {
    let service = Service::new()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to connect to Secret Service: {}", e))?;
    let collection = service
        .default_collection()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to open default collection: {}", e))?;

    let mut attributes = std::collections::HashMap::new();
    attributes.insert("account-id", account_id);
    attributes.insert("application", "viaduct");

    let items = collection
        .search_items(&attributes)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to search secrets: {}", e))?;
    if let Some(item) = items.first() {
        let secret = item
            .secret()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to fetch secret: {}", e))?;
        let password = String::from_utf8(secret.to_vec()).ok();
        let label = item
            .label()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to fetch label: {}", e))?;
        let username = label
            .strip_prefix("viaduct: ")
            .unwrap_or(&label)
            .to_string();

        return Ok(Some(Credentials { username, password }));
    }

    Ok(None)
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

/// Remove an account's login and its server address: signing out.
pub async fn delete_account(account_id: &str) -> Result<()> {
    delete_credentials(account_id).await?;
    delete_credentials(&endpoint_account_id(account_id)).await
}
