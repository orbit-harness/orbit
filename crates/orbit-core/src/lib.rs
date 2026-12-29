//! Synchronous local-first coordination core for Orbit.
//!
//! Design guardrails (RFC 0002 §2.1):
//! - 100% synchronous (`std::fs`, `std::io`, Rust 1.89+ `std::fs::File::lock()`)
//! - Zero `tokio`, zero UI crates, zero C dependencies
//! - Native read-only v4 reader with differential parity against `coord.py`,
//!   paired with a thin `CoordBridge` for CAS-safe v4 mutations.

pub mod bundle;
pub mod common;
pub mod effects;
pub mod error;
pub mod lock;
pub mod model;
pub mod root;
pub mod settings;
pub mod storage;
pub mod v4;
pub mod v5;

pub use error::OrbitError;
pub use lock::AdvisoryLock;
pub use root::{resolve_root, validate_canonical_root};
pub use settings as install;
pub use storage::{InMemoryStorage, JsonlDirStorage, OpenMode, Storage};
