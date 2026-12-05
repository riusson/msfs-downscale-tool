//! Shared texture-processing engine for the desktop app and CLI.
//!
//! Start with [`workflow::Selection`]. Preview discovers the selected packages,
//! hashes their layout-declared inputs ([`inventory`]), and chooses a mip policy
//! for each texture ([`planning`]). The resulting [`models::Plan`] identifies
//! both the decisions and the source snapshot the user reviewed.
//!
//! [`build`] checks that snapshot again, writes to staging, and publishes a
//! verified, inactive overlay without overwriting an existing pack. [`validation`]
//! can check the published pack against the originals without rebuilding it.
//! Only [`build::replacement`] changes installed files; it requires a separate
//! review and a verified full backup of each affected package.

pub mod build;
mod converter;
pub mod formats;
pub mod models;

pub mod inventory;
pub mod planning;
pub mod validation;
pub mod workflow;

#[cfg(test)]
#[path = "../tests/support/dds.rs"]
mod synthetic_dds;
#[cfg(test)]
#[path = "../tests/support/ktx2.rs"]
mod synthetic_ktx2;
#[cfg(test)]
#[path = "../tests/support/package.rs"]
mod synthetic_package;
