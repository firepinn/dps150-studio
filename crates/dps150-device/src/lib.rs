// SPDX-License-Identifier: GPL-3.0-only
//! The FNIRSI DPS-150 over its serial port, and the control endpoint through
//! which other programs drive it.
//!
//! [`Device`] owns the serial link and everything the device reports; its
//! owner calls [`Device::tick`] regularly. DPS150 Studio owns one in its
//! window. Other programs, such as the MCP server (`dps150-studio mcp`), send
//! [`control::Request`]s: to DPS150 Studio over its [`endpoint`] while the
//! window is open, so the person at the bench sees every change, or to a
//! [`Headless`] device of their own when it is not. Both answer them with
//! [`control::handle`], so a command means the same either way.

pub mod client;
pub mod control;
mod device;
pub mod endpoint;
mod headless;
mod serial;

#[cfg(all(unix, any(test, feature = "testing")))]
pub mod testing;

#[cfg(test)]
mod tests;

use std::sync::Arc;

pub use device::*;
pub use headless::Headless;

/// Called when something arrives for the owner of a [`Device`], from another
/// thread: to wake a window, for example.
pub type Waker = Arc<dyn Fn() + Send + Sync>;
