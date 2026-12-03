//! Portable data contracts for the MSFS downscaler.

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
