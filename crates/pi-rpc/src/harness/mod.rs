//! The contained Gentle AI harness: the instructions, skills and agents the
//! app gives `claude` and `agy`, generated with the gentle-ai that Gentle Shell
//! bundles. It is here because the app and `gentle-shell-server` both need it.

pub mod binaries;
mod build;
mod engram;
#[cfg(test)]
mod fixture;
pub mod generate;
mod ready;
mod versions;

pub use ready::{Harness, ready, restore_previous};
