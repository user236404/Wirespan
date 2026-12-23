// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

use crate::error::Result;

#[cfg(not(windows))]
pub async fn request_background_permission() -> Result<bool> {
    let response = ashpd::desktop::background::Background::request()
        .reason("Wirespan needs to refresh feeds in the background to keep your news up to date.")
        .auto_start(true)
        .send()
        .await?
        .response()?;

    Ok(response.run_in_background())
}

/// Windows lets every program run without a window.
#[cfg(windows)]
pub async fn request_background_permission() -> Result<bool> {
    Ok(true)
}
