//! Headless read-model, transcript-probe, and mutation adapter for Orbit v5
//! (UI-agnostic: zero terminal-UI imports; ready to share with future desktop/mobile clients).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use orbit_actions::{
    AnswerCardAction as SharedAnswerCardAction, DecideAction, HandoffAction, ModeAction,
    ReleaseAction, WakeRoleAction as SharedWakeRoleAction, WakeRoleOutcome, WakeTriggerPolicy,
};
use orbit_core::OrbitError;
use orbit_core::effects::{EffectJournal, EffectStatus, infer_defer_reason};
use orbit_core::model::GlobalStatus;
use orbit_core::root::STATE_DIR;
use orbit_core::storage::{JsonlDirStorage, OpenMode, Storage};
use orbit_core::v4::reader::{is_valid_session, is_valid_task_id, sha256_hex};
use orbit_core::v4::{
    CoordBridge, DecideRequest, HandoffRequest, ReleaseRequest, read_global_status,
};
use orbit_core::v5::evaluate_pid_liveness;
use orbit_core::v5::schema::{
    CardStatus, ExecutionMode, LivenessState, TaskStateV5, V5_CLAIMS_REL, V5_SESSIONS_REL,
    V5_STATE_FILE, WorkState,
};
use orbit_core::v5::sessions::{SessionRecord, UnbindRoleRequest, list_sessions};
use serde_json::Value;

use crate::app::MutationOutcome;

mod daemon;
mod live;
mod mutate;
mod probe;
mod read;

pub use daemon::*;
pub use live::*;
pub use mutate::*;
pub use probe::*;
pub use read::*;
