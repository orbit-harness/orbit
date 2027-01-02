//! Streaming OSC telemetry bypass scanner for `orbit-termd`.
//!
//! Scans raw PTY output bytes incrementally for:
//! - OSC 7501 rev 0.4 (including mandatory `OSC 7501;?` capability query detection)
//! - OSC 7577 prompt/draft state
//! - OSC 133;A shell prompt reset
//! - OSC 0 / OSC 2 window title
//! - OSC 7 current working directory (`file://host/path`)
//! - OSC 52 clipboard, OSC 9 / 777 notifications, OSC 8 hyperlinks

use std::collections::BTreeMap;

use orbit_protocol::{
    OSC_7501_CAPABILITY_REPLY, Osc7501BlockedKind, Osc7501Record, Osc7501State,
    Osc7501StatusRecord, OscPromptState, SessionFacts, parse_osc_prompt_state,
};
use serde_json::{Map, Value, json};

const MAX_OSC_BUF_BYTES: usize = 65_536;
const MAX_NOTIFICATION_BYTES: usize = 4_096;
const MAX_HYPERLINK_BYTES: usize = 4_096;

#[derive(Debug, Default)]
pub struct ScanOutcome {
    pub facts_changed: bool,
    pub needs_7501_capability_reply: bool,
}

#[derive(Debug)]
pub struct OscFactScanner {
    in_osc: bool,
    saw_esc: bool,
    osc_buf: Vec<u8>,
    osc_state: OscPromptState,
    osc_7501_updated_at_ms: Option<u64>,
    title: Option<String>,
    cwd: Option<String>,
    last_clipboard: Option<Value>,
    last_notification: Option<Value>,
    last_hyperlink: Option<String>,
}

impl Default for OscFactScanner {
    fn default() -> Self {
        Self::new()
    }
}

impl OscFactScanner {
    pub fn new() -> Self {
        Self {
            in_osc: false,
            saw_esc: false,
            osc_buf: Vec::new(),
            osc_state: OscPromptState::default(),
            osc_7501_updated_at_ms: None,
            title: None,
            cwd: None,
            last_clipboard: None,
            last_notification: None,
            last_hyperlink: None,
        }
    }

    pub fn has_explicit_empty_draft(&self) -> bool {
        self.osc_state.has_explicit_empty_draft()
    }

    pub fn is_osc_busy_or_blocked(&self) -> bool {
        self.osc_state.is_busy_or_blocked()
    }

    pub fn osc_7501_summary(&self) -> Option<String> {
        let rec = self.osc_state.primary_status()?;
        let state_str = rec.state.map(osc7501_state_str).unwrap_or("unknown");
        match (&rec.app, &rec.msg) {
            (Some(app), Some(msg)) => Some(format!("{state_str} ({app}): {msg}")),
            (Some(app), None) => Some(format!("{state_str} ({app})")),
            (None, Some(msg)) => Some(format!("{state_str}: {msg}")),
            (None, None) => Some(state_str.to_string()),
        }
    }

    pub fn osc_7501_updated_at_ms(&self) -> Option<u64> {
        self.osc_7501_updated_at_ms
    }

    pub fn capability_reply_bytes() -> &'static [u8] {
        OSC_7501_CAPABILITY_REPLY.as_bytes()
    }

    /// Feed a raw PTY output chunk and update `facts` if any tracked OSC telemetry changed.
    pub fn feed(&mut self, bytes: &[u8], facts: &mut SessionFacts, now_ms: u64) -> ScanOutcome {
        let mut out = ScanOutcome::default();
        for &b in bytes {
            if !self.in_osc {
                if self.saw_esc {
                    self.saw_esc = false;
                    if b == b']' {
                        self.in_osc = true;
                        self.osc_buf.clear();
                    } else if b == 0x1b {
                        self.saw_esc = true;
                    }
                } else if b == 0x1b {
                    self.saw_esc = true;
                }
                continue;
            }

            if self.saw_esc {
                self.saw_esc = false;
                if b == b'\\' {
                    let seq = std::mem::take(&mut self.osc_buf);
                    self.in_osc = false;
                    self.process_osc(&seq, now_ms, &mut out);
                    continue;
                }
                // Unexpected ESC inside OSC aborts the malformed sequence; if ESC ] starts a new one,
                // transition cleanly into the new OSC body.
                self.osc_buf.clear();
                if b == b']' {
                    self.in_osc = true;
                } else {
                    self.in_osc = false;
                    if b == 0x1b {
                        self.saw_esc = true;
                    }
                }
                continue;
            }

            if b == 0x07 {
                let seq = std::mem::take(&mut self.osc_buf);
                self.in_osc = false;
                self.process_osc(&seq, now_ms, &mut out);
                continue;
            }
            if b == 0x1b {
                self.saw_esc = true;
                continue;
            }
            if self.osc_buf.len() < MAX_OSC_BUF_BYTES {
                self.osc_buf.push(b);
            } else {
                // Drop oversized OSC payloads without unbounded allocation.
                self.osc_buf.clear();
                self.in_osc = false;
            }
        }

        if out.facts_changed {
            self.apply_to_facts(facts, now_ms);
        }
        out
    }

    fn process_osc(&mut self, seq: &[u8], now_ms: u64, out: &mut ScanOutcome) {
        let Ok(body) = std::str::from_utf8(seq) else {
            return;
        };
        let Some((code_str, rest)) = body.split_once(';') else {
            return;
        };
        let Ok(code) = code_str.parse::<u16>() else {
            return;
        };

        match code {
            7501 | 7577 | 133 => {
                let wrapped = format!("\x1b]{body}\x1b\\");
                let parsed = parse_osc_prompt_state(&wrapped);
                if parsed.capability_query_seen {
                    out.needs_7501_capability_reply = true;
                }
                let has_7501_status = code == 7501
                    && !parsed.capability_query_seen
                    && parsed.primary_status().is_some();
                let changed = self.merge_prompt_state(code, rest, parsed);
                if has_7501_status {
                    self.osc_7501_updated_at_ms = Some(now_ms);
                }
                if changed {
                    out.facts_changed = true;
                }
            }
            0 | 2 => {
                let clean = sanitize_single_line(rest, MAX_NOTIFICATION_BYTES);
                let next = (!clean.is_empty()).then_some(clean);
                if self.title != next {
                    self.title = next;
                    out.facts_changed = true;
                }
            }
            7 => {
                if let Some(path) = parse_osc7_cwd(rest)
                    && self.cwd.as_deref() != Some(path.as_str())
                {
                    self.cwd = Some(path);
                    out.facts_changed = true;
                }
            }
            52 => {
                if let Some((target, data)) = rest.split_once(';')
                    && data != "?"
                    && data.len() <= MAX_OSC_BUF_BYTES
                {
                    let next = Some(json!({
                        "target": sanitize_single_line(target, 32),
                        "base64": data,
                    }));
                    if self.last_clipboard != next {
                        self.last_clipboard = next;
                        out.facts_changed = true;
                    }
                }
            }
            9 => {
                let msg = sanitize_single_line(rest, MAX_NOTIFICATION_BYTES);
                if !msg.is_empty() {
                    self.last_notification = Some(json!({ "kind": "osc9", "body": msg }));
                    out.facts_changed = true;
                }
            }
            777 => {
                let msg = sanitize_single_line(rest, MAX_NOTIFICATION_BYTES);
                if !msg.is_empty() {
                    self.last_notification = Some(json!({ "kind": "osc777", "body": msg }));
                    out.facts_changed = true;
                }
            }
            8 => {
                if let Some((_params, uri)) = rest.split_once(';') {
                    let clean = sanitize_single_line(uri, MAX_HYPERLINK_BYTES);
                    let next = (!clean.is_empty()).then_some(clean);
                    if self.last_hyperlink != next {
                        self.last_hyperlink = next;
                        out.facts_changed = true;
                    }
                }
            }
            _ => {}
        }
    }

    fn merge_prompt_state(&mut self, code: u16, rest: &str, parsed: OscPromptState) -> bool {
        let before = self.osc_state.clone();
        match code {
            7501 => {
                self.osc_state.last_osc_code = Some(7501);
                if parsed.capability_query_seen {
                    self.osc_state.capability_query_seen = true;
                }
                if is_clear_7501(rest) {
                    apply_clear_7501(&mut self.osc_state, rest);
                } else if !parsed.records.is_empty() {
                    for (k, rec) in parsed.records {
                        if self.osc_state.records.len() < orbit_protocol::OSC_7501_MAX_RECORDS
                            || self.osc_state.records.contains_key(&k)
                        {
                            self.osc_state.records.insert(k, rec);
                        }
                    }
                    sync_ready_from_records(&mut self.osc_state);
                } else {
                    if parsed.saw_ready_signal {
                        self.osc_state.saw_ready_signal = true;
                        self.osc_state.ready = parsed.ready;
                    }
                    if parsed.saw_explicit_draft_signal {
                        self.osc_state.saw_explicit_draft_signal = true;
                        self.osc_state.draft_non_empty = parsed.draft_non_empty;
                    }
                }
            }
            7577 => {
                self.osc_state.last_osc_code = Some(7577);
                if parsed.saw_ready_signal {
                    self.osc_state.saw_ready_signal = true;
                    self.osc_state.ready = parsed.ready;
                }
                if parsed.saw_explicit_draft_signal {
                    self.osc_state.saw_explicit_draft_signal = true;
                    self.osc_state.draft_non_empty = parsed.draft_non_empty;
                }
            }
            133 => {
                let trimmed = rest.trim();
                if trimmed == "A" || trimmed.starts_with("A;") {
                    self.osc_state.saw_explicit_draft_signal = false;
                    self.osc_state.records.retain(|_, r| {
                        matches!(r.state, Some(Osc7501State::Done | Osc7501State::Error))
                    });
                    if self.osc_state.records.is_empty() {
                        self.osc_state.saw_ready_signal = true;
                        self.osc_state.ready = true;
                    } else {
                        sync_ready_from_records(&mut self.osc_state);
                    }
                }
            }
            _ => {}
        }
        self.osc_state != before
    }

    pub fn apply_to_facts(&self, facts: &mut SessionFacts, now_ms: u64) {
        let mut wire_records: BTreeMap<String, Osc7501StatusRecord> = BTreeMap::new();
        for (id, rec) in &self.osc_state.records {
            wire_records.insert(id.clone(), osc_record_to_wire(rec));
        }
        facts.osc_7501_records = wire_records;
        facts.draft_non_empty = self.osc_state.draft_non_empty;
        facts.draft_wait = self.osc_state.draft_non_empty || self.osc_state.is_busy_or_blocked();
        facts.title = self.title.clone();
        if self.cwd.is_some() {
            facts.cwd = self.cwd.clone();
        }
        facts.updated_at_ms = now_ms;

        let mut extra = facts
            .extra
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(Map::new);
        if let Some(ref clip) = self.last_clipboard {
            extra.insert("clipboard".to_string(), clip.clone());
        }
        if let Some(ref notif) = self.last_notification {
            extra.insert("notification".to_string(), notif.clone());
        }
        if let Some(ref link) = self.last_hyperlink {
            extra.insert("hyperlink".to_string(), Value::String(link.clone()));
        }
        if !extra.is_empty() {
            facts.extra = Some(Value::Object(extra));
        }
    }
}

fn osc7501_state_str(state: Osc7501State) -> &'static str {
    match state {
        Osc7501State::Idle => "idle",
        Osc7501State::Working => "working",
        Osc7501State::Done => "done",
        Osc7501State::Blocked => "blocked",
        Osc7501State::Error => "error",
        Osc7501State::Clear => "clear",
    }
}

fn osc7501_kind_str(kind: Osc7501BlockedKind) -> &'static str {
    match kind {
        Osc7501BlockedKind::Permission => "permission",
        Osc7501BlockedKind::Question => "question",
        Osc7501BlockedKind::Auth => "auth",
    }
}

fn osc_record_to_wire(rec: &Osc7501Record) -> Osc7501StatusRecord {
    Osc7501StatusRecord {
        id: rec.id.clone(),
        state: rec
            .state
            .map(osc7501_state_str)
            .unwrap_or("idle")
            .to_string(),
        app: rec.app.clone(),
        kind: rec.kind.map(|k| osc7501_kind_str(k).to_string()),
        progress: rec.progress,
        msg: rec.msg.clone(),
        title: rec.title.clone(),
    }
}

fn is_clear_7501(rest: &str) -> bool {
    rest.trim().split(':').any(|part| {
        part.split_once('=').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("state") && v.trim().eq_ignore_ascii_case("clear")
        })
    })
}

fn apply_clear_7501(state: &mut OscPromptState, rest: &str) {
    let mut id: Option<String> = None;
    let mut app: Option<String> = None;
    for part in rest.trim().split(':') {
        if let Some((k, v)) = part.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "id" && !val.is_empty() {
                id = Some(val.to_string());
            } else if key == "app" && !val.is_empty() {
                app = Some(val.to_string());
            }
        }
    }
    match (id.as_deref(), app.as_deref()) {
        (Some(k), _) => {
            let prefix = format!("{k}/");
            state
                .records
                .retain(|rec_id, _| rec_id != k && !rec_id.starts_with(&prefix));
        }
        (None, Some(a)) => {
            state.records.remove(a);
            state.records.retain(|_, r| r.app.as_deref() != Some(a));
        }
        (None, None) => {
            state.records.clear();
        }
    }
    if state.records.is_empty() {
        state.saw_ready_signal = false;
        state.ready = false;
    } else {
        sync_ready_from_records(state);
    }
}

fn sync_ready_from_records(state: &mut OscPromptState) {
    if state.records.is_empty() {
        return;
    }
    let any_busy = state
        .records
        .values()
        .any(|r| matches!(r.state, Some(Osc7501State::Working | Osc7501State::Blocked)));
    let any_settled = state.records.values().any(|r| {
        matches!(
            r.state,
            Some(Osc7501State::Idle | Osc7501State::Done | Osc7501State::Error)
        )
    });
    if any_busy {
        state.saw_ready_signal = true;
        state.ready = false;
    } else if any_settled {
        state.saw_ready_signal = true;
        state.ready = true;
    }
}

fn sanitize_single_line(raw: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out.trim().to_string()
}

fn parse_osc7_cwd(rest: &str) -> Option<String> {
    let trimmed = rest.trim();
    let without_scheme = trimmed.strip_prefix("file://")?;
    let slash_idx = without_scheme.find('/')?;
    let raw_path = &without_scheme[slash_idx..];
    let mut decoded = Vec::with_capacity(raw_path.len());
    let bytes = raw_path.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            decoded.push(val);
            i += 3;
            continue;
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    let path = String::from_utf8(decoded).ok()?;
    let clean = sanitize_single_line(&path, MAX_HYPERLINK_BYTES);
    (!clean.is_empty()).then_some(clean)
}
