pub mod bridge;
pub mod reader;
pub mod watch;
pub mod workspace;

pub use bridge::{CoordBridge, DecideRequest, HandoffRequest, ReleaseRequest};
pub use reader::{read_global_status, read_task_status, sanitize_line};
pub use watch::compute_signature;
pub use workspace::{
    build_pickup_prompt, is_protected_path, resolve_stage_file, resolve_workspace,
};
