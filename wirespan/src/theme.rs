// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Whether the app is dark or light. The look itself is `nnw/style.rs`.

#[cfg(not(windows))]
mod portal;
mod scheme;
#[cfg(windows)]
mod windows;

#[cfg(test)]
pub(crate) use scheme::tell_gtk;
pub use scheme::{connect_dark_changed, init, is_dark, system_is_dark};
