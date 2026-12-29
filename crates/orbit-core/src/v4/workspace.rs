//! v4 workspace helpers.
//!
//! Moved to `crate::common` in RFC 0006 PR 2 and re-exported here so every existing
//! `orbit_core::v4::workspace::*` caller path keeps compiling unchanged.

pub use crate::common::{
    StageFileResolution, build_pickup_prompt, is_protected_path, resolve_stage_file,
    resolve_workspace,
};
