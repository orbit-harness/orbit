use super::*;

impl AppState {
    pub(super) fn reduce_modal_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        let Some(modal) = self.modal.take() else {
            return Vec::new();
        };
        match modal {
            ModalState::Help { mut scroll } => {
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') => {}
                    KeyCode::Char('j') | KeyCode::Down => {
                        scroll = scroll.saturating_add(1);
                        self.modal = Some(ModalState::Help { scroll });
                    }
                    KeyCode::Char('k') | KeyCode::Up => {
                        scroll = scroll.saturating_sub(1);
                        self.modal = Some(ModalState::Help { scroll });
                    }
                    _ => self.modal = Some(ModalState::Help { scroll }),
                }
                Vec::new()
            }
            ModalState::ConfirmRelease { claim } => match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => Vec::new(),
                KeyCode::Char('y') | KeyCode::Enter => {
                    vec![AppAction::RunRelease(ReleaseRequest {
                        task: claim.task,
                        session: claim.session,
                        claim: claim.claim,
                    })]
                }
                _ => {
                    self.modal = Some(ModalState::ConfirmRelease { claim });
                    Vec::new()
                }
            },
            ModalState::CommandPalette {
                mut query,
                mut selected,
            } => match key.code {
                KeyCode::Esc => Vec::new(),
                KeyCode::Up => {
                    selected = selected.saturating_sub(1);
                    self.modal = Some(ModalState::CommandPalette { query, selected });
                    Vec::new()
                }
                KeyCode::Down => {
                    let count = self.palette_items(&query).len();
                    if count > 0 {
                        selected = (selected + 1).min(count - 1);
                    }
                    self.modal = Some(ModalState::CommandPalette { query, selected });
                    Vec::new()
                }
                KeyCode::Backspace => {
                    query.pop();
                    selected = 0;
                    self.modal = Some(ModalState::CommandPalette { query, selected });
                    Vec::new()
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    query.push(c);
                    selected = 0;
                    self.modal = Some(ModalState::CommandPalette { query, selected });
                    Vec::new()
                }
                KeyCode::Enter => {
                    let items = self.palette_items(&query);
                    let chosen = items.get(selected).cloned();
                    if let Some(item) = chosen {
                        return self.execute_palette_item(&item.id);
                    }
                    Vec::new()
                }
                _ => {
                    self.modal = Some(ModalState::CommandPalette { query, selected });
                    Vec::new()
                }
            },
            ModalState::FuzzyFiles {
                mut query,
                mut selected,
            } => match key.code {
                KeyCode::Esc => Vec::new(),
                KeyCode::Up => {
                    selected = selected.saturating_sub(1);
                    self.modal = Some(ModalState::FuzzyFiles { query, selected });
                    Vec::new()
                }
                KeyCode::Down => {
                    let count = fuzzy_filter_files(&self.files.entries, &query).len();
                    if count > 0 {
                        selected = (selected + 1).min(count - 1);
                    }
                    self.modal = Some(ModalState::FuzzyFiles { query, selected });
                    Vec::new()
                }
                KeyCode::Backspace => {
                    query.pop();
                    selected = 0;
                    self.modal = Some(ModalState::FuzzyFiles { query, selected });
                    Vec::new()
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    query.push(c);
                    selected = 0;
                    self.modal = Some(ModalState::FuzzyFiles { query, selected });
                    Vec::new()
                }
                KeyCode::Enter => {
                    let matches = fuzzy_filter_files(&self.files.entries, &query);
                    if let Some(rel) = matches.get(selected).cloned() {
                        self.active_mode = ViewMode::Files;
                        self.focus = FocusPane::Main;
                        self.files.open_file(&rel, 0);
                        self.files.focus_code = true;
                    }
                    Vec::new()
                }
                _ => {
                    self.modal = Some(ModalState::FuzzyFiles { query, selected });
                    Vec::new()
                }
            },
            ModalState::LiveGrep {
                mut query,
                mut hits,
                mut selected,
                mut executed,
            } => match key.code {
                KeyCode::Esc => Vec::new(),
                KeyCode::Up => {
                    selected = selected.saturating_sub(1);
                    self.modal = Some(ModalState::LiveGrep {
                        query,
                        hits,
                        selected,
                        executed,
                    });
                    Vec::new()
                }
                KeyCode::Down => {
                    if !hits.is_empty() {
                        selected = (selected + 1).min(hits.len() - 1);
                    }
                    self.modal = Some(ModalState::LiveGrep {
                        query,
                        hits,
                        selected,
                        executed,
                    });
                    Vec::new()
                }
                KeyCode::Backspace => {
                    query.pop();
                    executed = false;
                    hits.clear();
                    selected = 0;
                    self.modal = Some(ModalState::LiveGrep {
                        query,
                        hits,
                        selected,
                        executed,
                    });
                    Vec::new()
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    query.push(c);
                    executed = false;
                    hits.clear();
                    selected = 0;
                    self.modal = Some(ModalState::LiveGrep {
                        query,
                        hits,
                        selected,
                        executed,
                    });
                    Vec::new()
                }
                KeyCode::Enter => {
                    if !executed {
                        let ws = self.active_workspace_dir();
                        hits = grep_workspace(&ws, &query);
                        executed = true;
                        selected = 0;
                        self.modal = Some(ModalState::LiveGrep {
                            query,
                            hits,
                            selected,
                            executed,
                        });
                    } else if let Some(hit) = hits.get(selected).cloned() {
                        self.active_mode = ViewMode::Files;
                        self.focus = FocusPane::Main;
                        self.files
                            .open_file(&hit.rel_path, hit.line_num.saturating_sub(1));
                        self.files.focus_code = true;
                    }
                    Vec::new()
                }
                _ => {
                    self.modal = Some(ModalState::LiveGrep {
                        query,
                        hits,
                        selected,
                        executed,
                    });
                    Vec::new()
                }
            },
            ModalState::Handoff {
                task,
                expected_rev,
                mut state_idx,
                mut next_input,
                mut msg,
                mut active_field,
                mut error,
            } => {
                if key.code == KeyCode::Esc {
                    return Vec::new();
                }
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
                    match msg.normalized_single_line() {
                        Ok(text) => {
                            let state = if state_idx == 0 {
                                None
                            } else {
                                Some(HANDOFF_STATES[state_idx].to_string())
                            };
                            let next = if next_input.trim().is_empty() {
                                None
                            } else {
                                Some(next_input.trim().to_string())
                            };
                            let req = HandoffRequest {
                                task: task.clone(),
                                by: "user/orbit-tui".to_string(),
                                msg: text,
                                state,
                                stage: None,
                                next,
                                blocker: None,
                                expected: (!expected_rev.is_empty())
                                    .then_some(expected_rev.clone()),
                                op_id: None,
                                decisions: Vec::new(),
                                print_prompt: false,
                            };
                            self.modal = Some(ModalState::Handoff {
                                task,
                                expected_rev,
                                state_idx,
                                next_input,
                                msg,
                                active_field,
                                error: None,
                            });
                            return vec![AppAction::RunHandoff(req)];
                        }
                        Err(e) => error = Some(e),
                    }
                } else if key.code == KeyCode::Tab {
                    active_field = match active_field {
                        ComposerField::StateOrKind => ComposerField::Next,
                        ComposerField::Next => ComposerField::Message,
                        ComposerField::Message => ComposerField::StateOrKind,
                    };
                } else {
                    error = None;
                    match active_field {
                        ComposerField::StateOrKind => match key.code {
                            KeyCode::Left => {
                                state_idx =
                                    (state_idx + HANDOFF_STATES.len() - 1) % HANDOFF_STATES.len();
                            }
                            KeyCode::Right | KeyCode::Char(' ') => {
                                state_idx = (state_idx + 1) % HANDOFF_STATES.len();
                            }
                            _ => {}
                        },
                        ComposerField::Next => match key.code {
                            KeyCode::Backspace => {
                                next_input.pop();
                            }
                            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                                next_input.push(c);
                            }
                            _ => {}
                        },
                        ComposerField::Message => msg.handle_key(key),
                    }
                }
                self.modal = Some(ModalState::Handoff {
                    task,
                    expected_rev,
                    state_idx,
                    next_input,
                    msg,
                    active_field,
                    error,
                });
                Vec::new()
            }
            ModalState::Decide {
                task,
                expected_rev,
                mut kind_idx,
                mut msg,
                mut active_field,
                mut error,
            } => {
                if key.code == KeyCode::Esc {
                    return Vec::new();
                }
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
                    match msg.normalized_single_line() {
                        Ok(text) => {
                            let req = DecideRequest {
                                task: task.clone(),
                                by: "user/orbit-tui".to_string(),
                                msg: text,
                                kind: Some(DECIDE_KINDS[kind_idx].to_string()),
                                expected: (!expected_rev.is_empty())
                                    .then_some(expected_rev.clone()),
                                op_id: None,
                            };
                            self.modal = Some(ModalState::Decide {
                                task,
                                expected_rev,
                                kind_idx,
                                msg,
                                active_field,
                                error: None,
                            });
                            return vec![AppAction::RunDecide(req)];
                        }
                        Err(e) => error = Some(e),
                    }
                } else if key.code == KeyCode::Tab {
                    active_field = match active_field {
                        ComposerField::StateOrKind => ComposerField::Message,
                        _ => ComposerField::StateOrKind,
                    };
                } else {
                    error = None;
                    match active_field {
                        ComposerField::StateOrKind => {
                            if matches!(
                                key.code,
                                KeyCode::Left | KeyCode::Right | KeyCode::Char(' ')
                            ) {
                                kind_idx = (kind_idx + 1) % DECIDE_KINDS.len();
                            }
                        }
                        _ => msg.handle_key(key),
                    }
                }
                self.modal = Some(ModalState::Decide {
                    task,
                    expected_rev,
                    kind_idx,
                    msg,
                    active_field,
                    error,
                });
                Vec::new()
            }
            ModalState::SetState {
                task,
                expected_rev,
                mut state_idx,
                mut next_input,
                mut msg,
                mut active_field,
                mut error,
            } => {
                if key.code == KeyCode::Esc {
                    return Vec::new();
                }
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
                    let chosen_state = SET_STATES[state_idx].to_string();
                    let note = match msg.normalized_single_line() {
                        Ok(t) => t,
                        Err(_) => format!("set state to {chosen_state} via orbit-tui"),
                    };
                    let next = if next_input.trim().is_empty() {
                        None
                    } else {
                        Some(next_input.trim().to_string())
                    };
                    let req = HandoffRequest {
                        task: task.clone(),
                        by: "user/orbit-tui".to_string(),
                        msg: note,
                        state: Some(chosen_state),
                        stage: None,
                        next,
                        blocker: None,
                        expected: (!expected_rev.is_empty()).then_some(expected_rev.clone()),
                        op_id: None,
                        decisions: Vec::new(),
                        print_prompt: false,
                    };
                    self.modal = Some(ModalState::SetState {
                        task,
                        expected_rev,
                        state_idx,
                        next_input,
                        msg,
                        active_field,
                        error: None,
                    });
                    return vec![AppAction::RunHandoff(req)];
                } else if key.code == KeyCode::Tab {
                    active_field = match active_field {
                        ComposerField::StateOrKind => ComposerField::Next,
                        ComposerField::Next => ComposerField::Message,
                        ComposerField::Message => ComposerField::StateOrKind,
                    };
                } else {
                    error = None;
                    match active_field {
                        ComposerField::StateOrKind => match key.code {
                            KeyCode::Left => {
                                state_idx = (state_idx + SET_STATES.len() - 1) % SET_STATES.len();
                            }
                            KeyCode::Right | KeyCode::Char(' ') => {
                                state_idx = (state_idx + 1) % SET_STATES.len();
                            }
                            _ => {}
                        },
                        ComposerField::Next => match key.code {
                            KeyCode::Backspace => {
                                next_input.pop();
                            }
                            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                                next_input.push(c);
                            }
                            _ => {}
                        },
                        ComposerField::Message => msg.handle_key(key),
                    }
                }
                self.modal = Some(ModalState::SetState {
                    task,
                    expected_rev,
                    state_idx,
                    next_input,
                    msg,
                    active_field,
                    error,
                });
                Vec::new()
            }
            ModalState::AnswerCard(mut cm) => {
                if key.code == KeyCode::Esc {
                    return Vec::new();
                }
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('d') {
                    let action = CardAnswerAction {
                        task_id: cm.task_id.clone(),
                        card_id: cm.card.id.clone(),
                        actor: "solo/orbit-tui".to_string(),
                        status: CardStatus::Dismissed,
                        value: Value::Null,
                        note: Some("dismissed via orbit-tui".to_string()),
                    };
                    self.modal = Some(ModalState::AnswerCard(cm));
                    return vec![AppAction::RunAnswerCard(action)];
                }

                let ctrl_s =
                    key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s');

                match &cm.card.kind {
                    DecisionCardKind::Select { options, multi, .. } => {
                        let opt_len = options.len();
                        let is_multi = *multi;
                        if ctrl_s || key.code == KeyCode::Enter {
                            if is_multi {
                                if cm.multi_selected.is_empty() {
                                    if let Some(opt) = options.get(cm.selected_idx) {
                                        cm.multi_selected.push(opt.id.clone());
                                    } else {
                                        cm.error = Some("select at least one option".to_string());
                                        self.modal = Some(ModalState::AnswerCard(cm));
                                        return Vec::new();
                                    }
                                }
                                let val = Value::Array(
                                    cm.multi_selected
                                        .iter()
                                        .cloned()
                                        .map(Value::String)
                                        .collect(),
                                );
                                let action = CardAnswerAction {
                                    task_id: cm.task_id.clone(),
                                    card_id: cm.card.id.clone(),
                                    actor: "solo/orbit-tui".to_string(),
                                    status: CardStatus::Answered,
                                    value: val,
                                    note: None,
                                };
                                self.modal = Some(ModalState::AnswerCard(cm));
                                return vec![AppAction::RunAnswerCard(action)];
                            } else if let Some(opt) = options.get(cm.selected_idx) {
                                let action = CardAnswerAction {
                                    task_id: cm.task_id.clone(),
                                    card_id: cm.card.id.clone(),
                                    actor: "solo/orbit-tui".to_string(),
                                    status: CardStatus::Answered,
                                    value: Value::String(opt.id.clone()),
                                    note: None,
                                };
                                self.modal = Some(ModalState::AnswerCard(cm));
                                return vec![AppAction::RunAnswerCard(action)];
                            }
                        } else {
                            cm.error = None;
                            match key.code {
                                KeyCode::Char('j') | KeyCode::Down if opt_len > 0 => {
                                    cm.selected_idx = (cm.selected_idx + 1).min(opt_len - 1);
                                }
                                KeyCode::Char('k') | KeyCode::Up => {
                                    cm.selected_idx = cm.selected_idx.saturating_sub(1);
                                }
                                KeyCode::Char(' ') if is_multi => {
                                    if let Some(opt) = options.get(cm.selected_idx) {
                                        if let Some(pos) =
                                            cm.multi_selected.iter().position(|id| id == &opt.id)
                                        {
                                            cm.multi_selected.remove(pos);
                                        } else {
                                            cm.multi_selected.push(opt.id.clone());
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    DecisionCardKind::Confirm { .. } => {
                        if ctrl_s || key.code == KeyCode::Enter {
                            let action = CardAnswerAction {
                                task_id: cm.task_id.clone(),
                                card_id: cm.card.id.clone(),
                                actor: "solo/orbit-tui".to_string(),
                                status: CardStatus::Answered,
                                value: Value::Bool(cm.confirm_value),
                                note: None,
                            };
                            self.modal = Some(ModalState::AnswerCard(cm));
                            return vec![AppAction::RunAnswerCard(action)];
                        }
                        cm.error = None;
                        match key.code {
                            KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::Char(' ') => {
                                cm.confirm_value = !cm.confirm_value;
                            }
                            KeyCode::Char('y') | KeyCode::Char('Y') => cm.confirm_value = true,
                            KeyCode::Char('n') | KeyCode::Char('N') => cm.confirm_value = false,
                            _ => {}
                        }
                    }
                    DecisionCardKind::Input { max_len, .. } => {
                        let limit = *max_len;
                        if ctrl_s || key.code == KeyCode::Enter {
                            let len = cm.input_text.chars().count();
                            if let Some(max) = limit
                                && len > max
                            {
                                cm.error =
                                    Some(format!("input exceeds max_len {max} ({len}/{max})"));
                            } else {
                                let action = CardAnswerAction {
                                    task_id: cm.task_id.clone(),
                                    card_id: cm.card.id.clone(),
                                    actor: "solo/orbit-tui".to_string(),
                                    status: CardStatus::Answered,
                                    value: Value::String(cm.input_text.clone()),
                                    note: None,
                                };
                                self.modal = Some(ModalState::AnswerCard(cm));
                                return vec![AppAction::RunAnswerCard(action)];
                            }
                        } else {
                            cm.error = None;
                            match key.code {
                                KeyCode::Backspace => {
                                    cm.input_text.pop();
                                }
                                KeyCode::Char(c)
                                    if !key.modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    cm.input_text.push(c);
                                }
                                _ => {}
                            }
                        }
                    }
                    DecisionCardKind::Editor { .. } => {
                        if ctrl_s {
                            let action = CardAnswerAction {
                                task_id: cm.task_id.clone(),
                                card_id: cm.card.id.clone(),
                                actor: "solo/orbit-tui".to_string(),
                                status: CardStatus::Answered,
                                value: Value::String(cm.editor.lines.join("\n")),
                                note: None,
                            };
                            self.modal = Some(ModalState::AnswerCard(cm));
                            return vec![AppAction::RunAnswerCard(action)];
                        }
                        cm.error = None;
                        cm.editor.handle_key(key);
                    }
                }
                self.modal = Some(ModalState::AnswerCard(cm));
                Vec::new()
            }
            ModalState::ConfirmWake {
                task_id,
                roles,
                mut selected_idx,
                mut summary,
            } => {
                if key.code == KeyCode::Esc {
                    return Vec::new();
                }
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        selected_idx = selected_idx.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                        if !roles.is_empty() {
                            selected_idx = (selected_idx + 1) % roles.len();
                        }
                    }
                    KeyCode::Backspace => {
                        summary.pop();
                    }
                    KeyCode::Enter => {
                        let role = roles
                            .get(selected_idx)
                            .cloned()
                            .unwrap_or_else(|| "executor".to_string());
                        let msg = if summary.trim().is_empty() {
                            format!("wake {role} from orbit-tui")
                        } else {
                            summary.trim().to_string()
                        };
                        return vec![AppAction::RunWakeRole(WakeRoleAction {
                            task_id,
                            role,
                            summary: msg,
                        })];
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        summary.push(c);
                    }
                    _ => {}
                }
                self.modal = Some(ModalState::ConfirmWake {
                    task_id,
                    roles,
                    selected_idx,
                    summary,
                });
                Vec::new()
            }
            ModalState::ConfirmUnbind {
                task_id,
                seats,
                mut selected_idx,
            } => {
                if key.code == KeyCode::Esc || key.code == KeyCode::Char('n') {
                    return Vec::new();
                }
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        selected_idx = selected_idx.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                        if !seats.is_empty() {
                            selected_idx = (selected_idx + 1) % seats.len();
                        }
                    }
                    KeyCode::Enter | KeyCode::Char('y') => {
                        if let Some(seat) = seats.get(selected_idx) {
                            let mut actions = Vec::new();
                            if seat.transport
                                == orbit_core::v5::sessions::TransportKind::NativeTermd
                                && let Some(term_id) = seat
                                    .handle
                                    .as_deref()
                                    .and_then(crate::termd_client::parse_termd_handle)
                            {
                                if self.attached_term_id.as_deref() == Some(term_id.as_str()) {
                                    self.attached_term_id = None;
                                    self.term_input.exit_to_navigation();
                                    actions.push(AppAction::TermdDetach {
                                        term_id: term_id.clone(),
                                    });
                                }
                                self.term_mirrors.remove(&term_id);
                            }
                            actions.push(AppAction::RunUnbindSeat(UnbindSeatAction {
                                task_id,
                                role: seat.seat_key(),
                                session_id: seat.session_id.clone(),
                                expected_binding: Some(
                                    orbit_actions::SeatBindingExpectation::from_record(seat),
                                ),
                            }));
                            return actions;
                        }
                        return Vec::new();
                    }
                    _ => {}
                }
                self.modal = Some(ModalState::ConfirmUnbind {
                    task_id,
                    seats,
                    selected_idx,
                });
                Vec::new()
            }
            ModalState::WorkspaceInit {
                target_dir,
                is_git_repo,
                mut selected_idx,
            } => {
                match key.code {
                    KeyCode::Esc
                    | KeyCode::Char('2')
                    | KeyCode::Char('n')
                    | KeyCode::Char('N')
                    | KeyCode::Char('q')
                    | KeyCode::Char('Q') => {
                        return self.apply_workspace_init_choice(1);
                    }
                    KeyCode::Char('1')
                    | KeyCode::Char('y')
                    | KeyCode::Char('Y')
                    | KeyCode::Char('i')
                    | KeyCode::Char('I') => {
                        return self.apply_workspace_init_choice(0);
                    }
                    KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::Char('k')
                    | KeyCode::Char('j')
                    | KeyCode::Tab
                    | KeyCode::BackTab => {
                        selected_idx = (selected_idx + 1) % 2;
                    }
                    KeyCode::Enter => {
                        return self.apply_workspace_init_choice(selected_idx);
                    }
                    _ => {}
                }
                self.modal = Some(ModalState::WorkspaceInit {
                    target_dir,
                    is_git_repo,
                    selected_idx,
                });
                Vec::new()
            }
            ModalState::CreateTask {
                mut goal,
                mut task_id,
                mut task_id_edited,
                mut mode_idx,
                mut exec_idx,
                mut active_field,
                mut error,
            } => {
                match key.code {
                    KeyCode::Esc => return Vec::new(),
                    KeyCode::Tab | KeyCode::Down => {
                        active_field = (active_field + 1) % 4;
                    }
                    KeyCode::BackTab | KeyCode::Up => {
                        active_field = (active_field + 3) % 4;
                    }
                    KeyCode::Left | KeyCode::Right if active_field == 2 => {
                        mode_idx = (mode_idx + 1) % 2;
                    }
                    KeyCode::Left | KeyCode::Right if active_field == 3 => {
                        exec_idx = (exec_idx + 1) % 2;
                    }
                    KeyCode::Char(' ') if active_field == 2 => {
                        mode_idx = (mode_idx + 1) % 2;
                    }
                    KeyCode::Char(' ') if active_field == 3 => {
                        exec_idx = (exec_idx + 1) % 2;
                    }
                    KeyCode::Backspace => {
                        error = None;
                        if active_field == 0 {
                            goal.pop();
                            if !task_id_edited {
                                task_id = self.slugify_tui_task_id(&goal);
                            }
                        } else if active_field == 1 {
                            task_id.pop();
                            task_id_edited = !task_id.is_empty();
                            if !task_id_edited {
                                task_id = self.slugify_tui_task_id(&goal);
                            }
                        }
                    }
                    KeyCode::Char(c)
                        if !key.modifiers.contains(KeyModifiers::CONTROL)
                            && !key.modifiers.contains(KeyModifiers::ALT) =>
                    {
                        error = None;
                        if active_field == 0 {
                            if goal.chars().count() < 200 {
                                goal.push(c);
                                if !task_id_edited {
                                    task_id = self.slugify_tui_task_id(&goal);
                                }
                            }
                        } else if active_field == 1
                            && (c.is_ascii_alphanumeric() || c == '_')
                            && task_id.len() < 48
                        {
                            task_id.push(c.to_ascii_lowercase());
                            task_id_edited = true;
                        }
                    }
                    KeyCode::Enter
                        if active_field == 0
                            && !goal.trim().is_empty()
                            && task_id.trim().is_empty() =>
                    {
                        task_id = self.slugify_tui_task_id(&goal);
                        if task_id.is_empty() {
                            task_id = "new_task".to_string();
                        }
                        active_field = 1;
                    }
                    KeyCode::Enter => {
                        let g = goal.trim().to_string();
                        let tid = if task_id.trim().is_empty() {
                            let auto = self.slugify_tui_task_id(&g);
                            if auto.is_empty() {
                                "new_task".to_string()
                            } else {
                                auto
                            }
                        } else {
                            task_id.trim().to_string()
                        };
                        if g.is_empty() {
                            error = Some("Enter a short task goal first".to_string());
                        } else if !orbit_core::v4::reader::is_valid_task_id(&tid) {
                            error = Some(
                                "Task ID must be snake_case (lowercase letters, digits, _)"
                                    .to_string(),
                            );
                        } else {
                            let mode = if mode_idx == 1 { "solo" } else { "cowork" }.to_string();
                            let execution_mode =
                                if exec_idx == 1 { "manual" } else { "auto-wake" }.to_string();
                            self.set_toast(ToastLevel::Info, format!("Creating task '{tid}'..."));
                            return vec![AppAction::CreateTask(crate::app::CreateTaskAction {
                                task_id: tid,
                                goal: g,
                                mode,
                                execution_mode,
                            })];
                        }
                    }
                    _ => {}
                }
                self.modal = Some(ModalState::CreateTask {
                    goal,
                    task_id,
                    task_id_edited,
                    mode_idx,
                    exec_idx,
                    active_field,
                    error,
                });
                Vec::new()
            }
            ModalState::DaemonHealthCheck {
                orbitd_running,
                stale_pid,
                termd_running,
                offer_termd,
                always_on_tasks,
                queued_wakes,
                deferred_wakes,
                mut selected_idx,
            } => {
                let start_both = !orbitd_running && offer_termd && !termd_running;
                let opt_count = if start_both { 4 } else { 3 };
                let always_idx = if start_both { 2 } else { 1 };
                let never_idx = if start_both { 3 } else { 2 };
                match key.code {
                    KeyCode::Esc => {
                        return Vec::new();
                    }
                    KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        self.open_create_task_modal();
                        return Vec::new();
                    }
                    KeyCode::Char('1')
                    | KeyCode::Char('s')
                    | KeyCode::Char('S')
                    | KeyCode::Char('y')
                    | KeyCode::Char('Y') => {
                        return self.apply_daemon_health_choice(
                            0,
                            orbitd_running,
                            termd_running,
                            offer_termd,
                        );
                    }
                    KeyCode::Char('2') => {
                        return self.apply_daemon_health_choice(
                            1,
                            orbitd_running,
                            termd_running,
                            offer_termd,
                        );
                    }
                    KeyCode::Char('3') => {
                        return self.apply_daemon_health_choice(
                            2,
                            orbitd_running,
                            termd_running,
                            offer_termd,
                        );
                    }
                    KeyCode::Char('4') if start_both => {
                        return self.apply_daemon_health_choice(
                            3,
                            orbitd_running,
                            termd_running,
                            offer_termd,
                        );
                    }
                    KeyCode::Char('a') | KeyCode::Char('A') => {
                        return self.apply_daemon_health_choice(
                            always_idx,
                            orbitd_running,
                            termd_running,
                            offer_termd,
                        );
                    }
                    KeyCode::Char('d')
                    | KeyCode::Char('D')
                    | KeyCode::Char('n')
                    | KeyCode::Char('N') => {
                        return self.apply_daemon_health_choice(
                            never_idx,
                            orbitd_running,
                            termd_running,
                            offer_termd,
                        );
                    }
                    KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                        selected_idx = (selected_idx + opt_count - 1) % opt_count;
                    }
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                        selected_idx = (selected_idx + 1) % opt_count;
                    }
                    KeyCode::Enter => {
                        return self.apply_daemon_health_choice(
                            selected_idx,
                            orbitd_running,
                            termd_running,
                            offer_termd,
                        );
                    }
                    _ => {}
                }
                self.modal = Some(ModalState::DaemonHealthCheck {
                    orbitd_running,
                    stale_pid,
                    termd_running,
                    offer_termd,
                    always_on_tasks,
                    queued_wakes,
                    deferred_wakes,
                    selected_idx,
                });
                Vec::new()
            }
            ModalState::SpawnAgent {
                tasks,
                mut task_idx,
                mut roles,
                mut role_idx,
                mut slot,
                mut slot_edited,
                mut role_occupied,
                harnesses,
                mut harness_idx,
                mut replace,
                mut active_field,
                mut error,
            } => {
                let refresh_slot = |app: &AppState,
                                    t_idx: usize,
                                    r_list: &[String],
                                    r_idx: usize,
                                    rep: bool,
                                    edited: bool,
                                    slot_ref: &mut String,
                                    occ_ref: &mut bool| {
                    if let (Some(t), Some(r)) = (tasks.get(t_idx), r_list.get(r_idx)) {
                        let (occ, suggested) = app.suggest_spawn_slot(t, r);
                        *occ_ref = occ;
                        if !edited {
                            *slot_ref = if rep { String::new() } else { suggested };
                        }
                    }
                };
                match key.code {
                    KeyCode::Esc => {
                        return Vec::new();
                    }
                    KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        self.open_create_task_modal();
                        return Vec::new();
                    }
                    KeyCode::Tab | KeyCode::Down => {
                        active_field = (active_field + 1) % 5;
                    }
                    KeyCode::Char('j') if active_field != 2 => {
                        active_field = (active_field + 1) % 5;
                    }
                    KeyCode::BackTab | KeyCode::Up => {
                        active_field = (active_field + 4) % 5;
                    }
                    KeyCode::Char('k') if active_field != 2 => {
                        active_field = (active_field + 4) % 5;
                    }
                    KeyCode::Backspace if active_field == 2 => {
                        slot.pop();
                        slot_edited = true;
                        error = None;
                    }
                    KeyCode::Char(c)
                        if active_field == 2
                            && !key.modifiers.contains(KeyModifiers::CONTROL)
                            && (c.is_ascii_alphanumeric() || c == '_' || c == '-') =>
                    {
                        if slot.len() < 24 {
                            slot.push(c.to_ascii_lowercase());
                            slot_edited = true;
                            error = None;
                        }
                    }
                    KeyCode::Right | KeyCode::Char(' ') => {
                        error = None;
                        match active_field {
                            0 if !tasks.is_empty() => {
                                task_idx = (task_idx + 1) % tasks.len();
                                roles = self.spawn_roles_for_task(&tasks[task_idx]);
                                role_idx = role_idx.min(roles.len().saturating_sub(1));
                                slot_edited = false;
                                refresh_slot(
                                    self,
                                    task_idx,
                                    &roles,
                                    role_idx,
                                    replace,
                                    slot_edited,
                                    &mut slot,
                                    &mut role_occupied,
                                );
                            }
                            1 if !roles.is_empty() => {
                                role_idx = (role_idx + 1) % roles.len();
                                slot_edited = false;
                                refresh_slot(
                                    self,
                                    task_idx,
                                    &roles,
                                    role_idx,
                                    replace,
                                    slot_edited,
                                    &mut slot,
                                    &mut role_occupied,
                                );
                            }
                            3 if !harnesses.is_empty() => {
                                harness_idx = (harness_idx + 1) % harnesses.len();
                            }
                            4 => {
                                replace = !replace;
                                refresh_slot(
                                    self,
                                    task_idx,
                                    &roles,
                                    role_idx,
                                    replace,
                                    slot_edited,
                                    &mut slot,
                                    &mut role_occupied,
                                );
                            }
                            _ => {}
                        }
                    }
                    KeyCode::Char('l') if active_field != 2 => {
                        error = None;
                        match active_field {
                            0 if !tasks.is_empty() => {
                                task_idx = (task_idx + 1) % tasks.len();
                                roles = self.spawn_roles_for_task(&tasks[task_idx]);
                                role_idx = role_idx.min(roles.len().saturating_sub(1));
                                slot_edited = false;
                                refresh_slot(
                                    self,
                                    task_idx,
                                    &roles,
                                    role_idx,
                                    replace,
                                    slot_edited,
                                    &mut slot,
                                    &mut role_occupied,
                                );
                            }
                            1 if !roles.is_empty() => {
                                role_idx = (role_idx + 1) % roles.len();
                                slot_edited = false;
                                refresh_slot(
                                    self,
                                    task_idx,
                                    &roles,
                                    role_idx,
                                    replace,
                                    slot_edited,
                                    &mut slot,
                                    &mut role_occupied,
                                );
                            }
                            3 if !harnesses.is_empty() => {
                                harness_idx = (harness_idx + 1) % harnesses.len();
                            }
                            4 => {
                                replace = !replace;
                                refresh_slot(
                                    self,
                                    task_idx,
                                    &roles,
                                    role_idx,
                                    replace,
                                    slot_edited,
                                    &mut slot,
                                    &mut role_occupied,
                                );
                            }
                            _ => {}
                        }
                    }
                    KeyCode::Left => {
                        error = None;
                        match active_field {
                            0 if !tasks.is_empty() => {
                                task_idx = (task_idx + tasks.len() - 1) % tasks.len();
                                roles = self.spawn_roles_for_task(&tasks[task_idx]);
                                role_idx = role_idx.min(roles.len().saturating_sub(1));
                                slot_edited = false;
                                refresh_slot(
                                    self,
                                    task_idx,
                                    &roles,
                                    role_idx,
                                    replace,
                                    slot_edited,
                                    &mut slot,
                                    &mut role_occupied,
                                );
                            }
                            1 if !roles.is_empty() => {
                                role_idx = (role_idx + roles.len() - 1) % roles.len();
                                slot_edited = false;
                                refresh_slot(
                                    self,
                                    task_idx,
                                    &roles,
                                    role_idx,
                                    replace,
                                    slot_edited,
                                    &mut slot,
                                    &mut role_occupied,
                                );
                            }
                            3 if !harnesses.is_empty() => {
                                harness_idx = (harness_idx + harnesses.len() - 1) % harnesses.len();
                            }
                            4 => {
                                replace = !replace;
                                refresh_slot(
                                    self,
                                    task_idx,
                                    &roles,
                                    role_idx,
                                    replace,
                                    slot_edited,
                                    &mut slot,
                                    &mut role_occupied,
                                );
                            }
                            _ => {}
                        }
                    }
                    KeyCode::Char('h') if active_field != 2 => {
                        error = None;
                        match active_field {
                            0 if !tasks.is_empty() => {
                                task_idx = (task_idx + tasks.len() - 1) % tasks.len();
                                roles = self.spawn_roles_for_task(&tasks[task_idx]);
                                role_idx = role_idx.min(roles.len().saturating_sub(1));
                                slot_edited = false;
                                refresh_slot(
                                    self,
                                    task_idx,
                                    &roles,
                                    role_idx,
                                    replace,
                                    slot_edited,
                                    &mut slot,
                                    &mut role_occupied,
                                );
                            }
                            1 if !roles.is_empty() => {
                                role_idx = (role_idx + roles.len() - 1) % roles.len();
                                slot_edited = false;
                                refresh_slot(
                                    self,
                                    task_idx,
                                    &roles,
                                    role_idx,
                                    replace,
                                    slot_edited,
                                    &mut slot,
                                    &mut role_occupied,
                                );
                            }
                            3 if !harnesses.is_empty() => {
                                harness_idx = (harness_idx + harnesses.len() - 1) % harnesses.len();
                            }
                            4 => {
                                replace = !replace;
                                refresh_slot(
                                    self,
                                    task_idx,
                                    &roles,
                                    role_idx,
                                    replace,
                                    slot_edited,
                                    &mut slot,
                                    &mut role_occupied,
                                );
                            }
                            _ => {}
                        }
                    }
                    KeyCode::Enter => {
                        let trimmed_slot = slot.trim().to_ascii_lowercase();
                        if !trimmed_slot.is_empty()
                            && !orbit_core::v5::roles::is_valid_slot_name(&trimmed_slot)
                        {
                            error = Some(
                                "Slot must start with a-z/0-9 and use only a-z, 0-9, _, -"
                                    .to_string(),
                            );
                        } else if let (Some(task_id), Some(base_role), Some(harness)) = (
                            tasks.get(task_idx).cloned(),
                            roles.get(role_idx).cloned(),
                            harnesses.get(harness_idx).cloned(),
                        ) {
                            let seat_role = if trimmed_slot.is_empty() {
                                base_role
                            } else {
                                format!("{base_role}:{trimmed_slot}")
                            };
                            self.set_toast(
                                ToastLevel::Info,
                                format!("Spawning {harness} for {task_id}/{seat_role}..."),
                            );
                            // Keep modal open until MutationDone succeeds (closes modal) or fails
                            // (surfaces exact bind/spawn error inline in the modal).
                            self.modal = Some(ModalState::SpawnAgent {
                                tasks,
                                task_idx,
                                roles,
                                role_idx,
                                slot: trimmed_slot,
                                slot_edited,
                                role_occupied,
                                harnesses,
                                harness_idx,
                                replace,
                                active_field,
                                error: Some(format!("Spawning {harness} for {seat_role}...")),
                            });
                            return vec![AppAction::SpawnNativeAgent(SpawnAgentAction {
                                task_id,
                                role: seat_role,
                                harness,
                                replace,
                            })];
                        } else {
                            error = Some("Select a task, role, and harness".to_string());
                        }
                    }
                    _ => {}
                }
                self.modal = Some(ModalState::SpawnAgent {
                    tasks,
                    task_idx,
                    roles,
                    role_idx,
                    slot,
                    slot_edited,
                    role_occupied,
                    harnesses,
                    harness_idx,
                    replace,
                    active_field,
                    error,
                });
                Vec::new()
            }
            ModalState::SeatDetail {
                task_id,
                role,
                seat_id,
                harness,
                transport,
                handle,
                liveness,
                dimensions,
                generation,
                pid,
                cwd,
                size_leader,
                osc_summary,
            } => {
                if !matches!(
                    key.code,
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('i') | KeyCode::Enter
                ) {
                    self.modal = Some(ModalState::SeatDetail {
                        task_id,
                        role,
                        seat_id,
                        harness,
                        transport,
                        handle,
                        liveness,
                        dimensions,
                        generation,
                        pid,
                        cwd,
                        size_leader,
                        osc_summary,
                    });
                }
                Vec::new()
            }
        }
    }
}
