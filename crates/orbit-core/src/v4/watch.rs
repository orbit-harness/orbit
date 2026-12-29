//! v4 watch signature helper.
//!
//! Moved to `crate::common` in RFC 0006 PR 2 and re-exported here so every existing
//! `orbit_core::v4::watch::compute_signature` caller path keeps compiling unchanged.

pub use crate::common::compute_signature;
