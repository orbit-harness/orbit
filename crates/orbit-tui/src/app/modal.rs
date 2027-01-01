use super::*;

/// Self-contained UTF-8 multiline composer normalizing to a single <=1024-char line on submit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextComposer {
    pub lines: Vec<String>,
    pub row: usize,
    pub col: usize, // char index within current line
}

impl TextComposer {
    pub fn new(initial: &str) -> Self {
        let mut lines: Vec<String> = if initial.is_empty() {
            vec![String::new()]
        } else {
            initial.lines().map(str::to_string).collect()
        };
        if lines.is_empty() {
            lines.push(String::new());
        }
        let row = lines.len() - 1;
        let col = lines[row].chars().count();
        Self { lines, row, col }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let byte_idx = char_to_byte_idx(&self.lines[self.row], self.col);
                self.lines[self.row].insert(byte_idx, c);
                self.col += 1;
            }
            KeyCode::Enter => {
                let byte_idx = char_to_byte_idx(&self.lines[self.row], self.col);
                let tail = self.lines[self.row].split_off(byte_idx);
                self.row += 1;
                self.lines.insert(self.row, tail);
                self.col = 0;
            }
            KeyCode::Backspace => {
                if self.col > 0 {
                    let prev = char_to_byte_idx(&self.lines[self.row], self.col - 1);
                    let cur = char_to_byte_idx(&self.lines[self.row], self.col);
                    self.lines[self.row].drain(prev..cur);
                    self.col -= 1;
                } else if self.row > 0 {
                    let cur_line = self.lines.remove(self.row);
                    self.row -= 1;
                    self.col = self.lines[self.row].chars().count();
                    self.lines[self.row].push_str(&cur_line);
                }
            }
            KeyCode::Delete => {
                let len = self.lines[self.row].chars().count();
                if self.col < len {
                    let cur = char_to_byte_idx(&self.lines[self.row], self.col);
                    let next = char_to_byte_idx(&self.lines[self.row], self.col + 1);
                    self.lines[self.row].drain(cur..next);
                } else if self.row + 1 < self.lines.len() {
                    let next_line = self.lines.remove(self.row + 1);
                    self.lines[self.row].push_str(&next_line);
                }
            }
            KeyCode::Left => {
                if self.col > 0 {
                    self.col -= 1;
                } else if self.row > 0 {
                    self.row -= 1;
                    self.col = self.lines[self.row].chars().count();
                }
            }
            KeyCode::Right => {
                let len = self.lines[self.row].chars().count();
                if self.col < len {
                    self.col += 1;
                } else if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = 0;
                }
            }
            KeyCode::Up => {
                if self.row > 0 {
                    self.row -= 1;
                    self.col = self.col.min(self.lines[self.row].chars().count());
                }
            }
            KeyCode::Down => {
                if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = self.col.min(self.lines[self.row].chars().count());
                }
            }
            KeyCode::Home => self.col = 0,
            KeyCode::End => self.col = self.lines[self.row].chars().count(),
            _ => {}
        }
    }

    pub fn normalized_single_line(&self) -> Result<String, String> {
        let joined = self
            .lines
            .iter()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if joined.is_empty() {
            return Err("message cannot be empty".to_string());
        }
        let count = joined.chars().count();
        if count > MAX_MSG_CHARS {
            return Err(format!(
                "message exceeds {MAX_MSG_CHARS} characters ({count}/{MAX_MSG_CHARS})"
            ));
        }
        Ok(joined)
    }

    pub fn normalized_char_count(&self) -> usize {
        self.lines
            .iter()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .count()
    }
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerField {
    StateOrKind,
    Next,
    Message,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerCardModal {
    pub task_id: String,
    pub card: DecisionCard,
    pub selected_idx: usize,
    pub multi_selected: Vec<String>,
    pub confirm_value: bool,
    pub input_text: String,
    pub editor: TextComposer,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalState {
    Handoff {
        task: String,
        expected_rev: String,
        state_idx: usize,
        next_input: String,
        msg: TextComposer,
        active_field: ComposerField,
        error: Option<String>,
    },
    Decide {
        task: String,
        expected_rev: String,
        kind_idx: usize,
        msg: TextComposer,
        active_field: ComposerField,
        error: Option<String>,
    },
    SetState {
        task: String,
        expected_rev: String,
        state_idx: usize,
        next_input: String,
        msg: TextComposer,
        active_field: ComposerField,
        error: Option<String>,
    },
    ConfirmRelease {
        claim: ClaimItem,
    },
    CommandPalette {
        query: String,
        selected: usize,
    },
    FuzzyFiles {
        query: String,
        selected: usize,
    },
    LiveGrep {
        query: String,
        hits: Vec<GrepHit>,
        selected: usize,
        executed: bool,
    },
    Help {
        scroll: u16,
    },
    AnswerCard(Box<AnswerCardModal>),
    ConfirmWake {
        task_id: String,
        roles: Vec<String>,
        selected_idx: usize,
        summary: String,
    },
    ConfirmUnbind {
        task_id: String,
        seats: Vec<SessionRecord>,
        selected_idx: usize,
    },
    WorkspaceInit {
        target_dir: String,
        is_git_repo: bool,
        /// `0` = Initialize Orbit here, `1` = Quit without initializing.
        selected_idx: usize,
    },
    CreateTask {
        goal: String,
        task_id: String,
        task_id_edited: bool,
        /// `0` = cowork, `1` = solo.
        mode_idx: usize,
        /// `0` = auto-wake, `1` = manual.
        exec_idx: usize,
        /// `0` = Goal, `1` = Task ID, `2` = Mode, `3` = Wake mode.
        active_field: usize,
        error: Option<String>,
    },
    DaemonHealthCheck {
        stale_pid: Option<u32>,
        always_on_tasks: usize,
        queued_wakes: usize,
        deferred_wakes: usize,
        /// `0` = Start orbitd now, `1` = Always start automatically, `2` = Don't ask again for this project.
        selected_idx: usize,
    },
    SpawnAgent {
        tasks: Vec<String>,
        task_idx: usize,
        roles: Vec<String>,
        role_idx: usize,
        slot: String,
        slot_edited: bool,
        role_occupied: bool,
        harnesses: Vec<String>,
        harness_idx: usize,
        replace: bool,
        /// `0` = Task, `1` = Role, `2` = Slot, `3` = Harness, `4` = Replace.
        active_field: usize,
        error: Option<String>,
    },
    SeatDetail {
        task_id: String,
        role: String,
        seat_id: String,
        harness: String,
        transport: String,
        handle: String,
        liveness: String,
        dimensions: String,
        generation: String,
        pid: String,
        cwd: String,
        size_leader: String,
        osc_summary: String,
    },
}
