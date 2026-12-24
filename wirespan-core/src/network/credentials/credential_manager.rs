// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Logins in Windows' Credential Manager. They are encrypted for the user
//! who is signed in to Windows, and stay on this computer.

use std::collections::HashSet;

use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW,
    CredFree, CredReadW, CredWriteW,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

use super::Credentials;
use crate::error::Result;

/// What the Credential Manager lists an entry under, before the account id.
const TARGET_PREFIX: &str = "Wirespan:";

fn target(account_id: &str) -> HSTRING {
    HSTRING::from(format!("{TARGET_PREFIX}{account_id}"))
}

/// `Ok(None)` where Windows says that there is no such entry.
fn found<T>(result: windows::core::Result<T>) -> windows::core::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => Ok(None),
        Err(error) => Err(error),
    }
}

/// Store a login, replacing the one there is. Without a password there is
/// nothing to store.
pub async fn store_credentials(account_id: &str, creds: &Credentials) -> Result<()> {
    let Some(password) = &creds.password else {
        return Ok(());
    };
    let target = target(account_id);
    let username = HSTRING::from(&creds.username);
    let entry = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_ptr().cast_mut()),
        UserName: PWSTR(username.as_ptr().cast_mut()),
        CredentialBlobSize: password.len() as u32,
        CredentialBlob: password.as_ptr().cast_mut(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    // SAFETY: Windows only reads the entry, and all it points to is alive.
    unsafe { CredWriteW(&entry, 0) }?;
    Ok(())
}

/// Remove every stored secret for `account_id`. Used when a login of
/// another kind replaces it, so the two can't both be on file.
pub async fn delete_credentials(account_id: &str) -> Result<()> {
    // SAFETY: a plain call with a string that is alive.
    found(unsafe { CredDeleteW(&target(account_id), CRED_TYPE_GENERIC, None) })?;
    Ok(())
}

/// The account ids Wirespan has a login stored under.
pub async fn stored_account_ids() -> Result<HashSet<String>> {
    let filter = HSTRING::from(format!("{TARGET_PREFIX}*"));
    let mut count = 0;
    let mut entries: *mut *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: Windows fills in the list, which is read and then freed.
    unsafe {
        if found(CredEnumerateW(&filter, None, &mut count, &mut entries))?.is_none() {
            return Ok(HashSet::new());
        }
        let ids = std::slice::from_raw_parts(entries, count as usize)
            .iter()
            .filter_map(|entry| {
                let name = (**entry).TargetName.to_string().ok()?;
                Some(name.strip_prefix(TARGET_PREFIX)?.to_string())
            })
            .collect();
        CredFree(entries.cast());
        Ok(ids)
    }
}

pub async fn fetch_credentials(account_id: &str) -> Result<Option<Credentials>> {
    let target = target(account_id);
    let mut entry: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: Windows fills in the entry, which is copied and then freed.
    unsafe {
        let read = CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut entry);
        if found(read)?.is_none() {
            return Ok(None);
        }
        let CREDENTIALW {
            UserName: username,
            CredentialBlob: secret,
            CredentialBlobSize: len,
            ..
        } = *entry;
        let login = Credentials {
            username: if username.is_null() {
                String::new()
            } else {
                username.to_string().unwrap_or_default()
            },
            password: if secret.is_null() {
                None
            } else {
                let secret = std::slice::from_raw_parts(secret, len as usize);
                String::from_utf8(secret.to_vec()).ok()
            },
        };
        CredFree(entry.cast());
        Ok(Some(login))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Through the real Credential Manager, under an id no account has.
    #[tokio::test]
    async fn a_login_is_stored_replaced_listed_and_removed() {
        let id = format!("test-{}", std::process::id());
        let login = |username: &str, password: Option<&str>| Credentials {
            username: username.into(),
            password: password.map(Into::into),
        };
        let read = async || {
            let found = fetch_credentials(&id).await.unwrap();
            found.map(|login| (login.username, login.password))
        };
        assert_eq!(read().await, None);
        delete_credentials(&id).await.expect("nothing to remove");

        store_credentials(&id, &login("a@example.org", Some("pässwörd")))
            .await
            .unwrap();
        assert_eq!(
            read().await,
            Some(("a@example.org".into(), Some("pässwörd".into())))
        );
        assert!(stored_account_ids().await.unwrap().contains(&id));

        // No password: nothing changes.
        store_credentials(&id, &login("c", None)).await.unwrap();
        store_credentials(&id, &login("b", Some("other")))
            .await
            .unwrap();
        assert_eq!(read().await, Some(("b".into(), Some("other".into()))));

        delete_credentials(&id).await.unwrap();
        assert_eq!(read().await, None);
        assert!(!stored_account_ids().await.unwrap().contains(&id));
    }
}
