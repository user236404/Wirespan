// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Whether the app is dark or light. The look itself is `nnw/style.rs`.

mod portal;

#[cfg(test)]
pub(crate) use portal::tell_gtk;
pub use portal::{connect_dark_changed, init, is_dark, system_is_dark};
