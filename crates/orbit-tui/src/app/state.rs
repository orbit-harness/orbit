use super::*;

pub const MAX_MSG_CHARS: usize = 1024;
pub const MAX_OPEN_TABS: usize = 6;
pub const HANDOFF_STATES: &[&str] = &["(keep)", "ready", "running", "blocked", "review"];
pub const SET_STATES: &[&str] = &["ready", "running", "blocked", "review"];
pub const DECIDE_KINDS: &[&str] = &["decision", "correction"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Board,
    Files,
    Diff,
    Live,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    Rail,
    Main,
    Logs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarPane {
    Rail,
    Board,
    FilesTree,
    FilesCode,
    Diff,
    DiffFiles,
    LiveTranscript,
    Logs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchPane {
    Board,
    Files,
    Diff,
    Live,
    Logs,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneSearch {
    pub open: bool,
    pub pane: Option<SearchPane>,
    pub query: String,
    pub confirmed: bool,
    pub matches: Vec<usize>,
    pub match_idx: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardDocKind {
    State,
    Stage(PathBuf),
    Readme,
    History,
    File(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailRow {
    Spacer,
    SectionHeader(String),
    Task {
        task_id: String,
        needs_attention: bool,
        closed: bool,
    },
    TaskDoc {
        task_id: String,
        label: String,
        doc: BoardDocKind,
    },
    StagesToggle {
        task_id: String,
        count: usize,
    },
    TaskDirToggle {
        task_id: String,
        dir_key: String,
        label: String,
        count: usize,
        depth: usize,
    },
    TaskSubFile {
        task_id: String,
        path: PathBuf,
        label: String,
        depth: usize,
        is_active_stage: bool,
    },
    ClosedToggle,
    WorktreesToggle,
    WorktreeRow(usize),
    WorktreeTaskRow {
        wt_idx: usize,
        task_id: String,
    },
    ClaimsToggle,
    ClaimRow(usize),
}

/// Strictly read-only summary of a Git worktree and the non-terminal tasks mapped to it.
/// Derived live from `git worktree list --porcelain` + `TaskSummary.workspace` (never stored in `claims.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeSummary {
    pub path: String,
    pub display_name: String,
    pub branch: Option<String>,
    pub detached: bool,
    pub is_main: bool,
    pub active_tasks: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub level: ToastLevel,
    pub text: String,
    pub remaining_ticks: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CasBadge {
    Ok,
    Busy,
    Stale,
    ReadOnly,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogTailState {
    pub visible: bool,
    pub path: Option<PathBuf>,
    pub offset: u64,
    pub lines: Vec<String>,
    pub scroll: usize,
    pub follow: bool,
}

impl Default for LogTailState {
    fn default() -> Self {
        Self {
            visible: false,
            path: None,
            offset: 0,
            lines: Vec::new(),
            scroll: 0,
            follow: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MutationOutcome {
    pub ok: bool,
    pub exit_code: i32,
    pub label: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    Key(KeyEvent),
    Mouse(MouseEvent),
    Paste(String),
    Resize(u16, u16),
    FocusGained,
    FocusLost,
    TickWatch,
    TickLog,
    TickAnim,
    RefreshDone(Result<GlobalStatus, String>),
    MutationDone(MutationOutcome),
    Termd(crate::termd_client::TermdClientEvent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateTaskAction {
    pub task_id: String,
    pub goal: String,
    pub mode: String,
    pub execution_mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnAgentAction {
    pub task_id: String,
    pub role: String,
    pub harness: String,
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppAction {
    FetchStatus,
    RunHandoff(HandoffRequest),
    RunDecide(DecideRequest),
    RunRelease(ReleaseRequest),
    RunAnswerCard(CardAnswerAction),
    RunToggleMode(ToggleModeAction),
    RunWakeRole(WakeRoleAction),
    RunUnbindSeat(UnbindSeatAction),
    InitWorkspace,
    CreateTask(CreateTaskAction),
    SpawnNativeAgent(SpawnAgentAction),
    TermdAttach {
        term_id: String,
        size_leader_eligible: bool,
    },
    TermdDetach {
        term_id: String,
    },
    TermdDataIn {
        term_id: String,
        bytes: Vec<u8>,
    },
    TermdResize {
        term_id: String,
        cols: u16,
        rows: u16,
    },
    TermdClaimSizeLeader {
        term_id: String,
        cols: u16,
        rows: u16,
    },
    TermdFocus {
        term_id: String,
        focused: bool,
    },
    TermdReadScreen {
        term_id: String,
        start_abs_line: u64,
        rows: u16,
    },
    TermdAckBytes {
        term_id: String,
        bytes: u32,
    },
    StartDaemon,
    StopDaemon,
    StartTermd,
    StopTermd,
    CopyOsc52(String),
    OpenExternalEditor(PathBuf),
    SetMouseCapture(bool),
    Quit,
}

#[derive(Debug, Clone)]
pub struct PaletteItem {
    pub id: String,
    pub label: String,
    pub hint: String,
}
