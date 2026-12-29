//! Pure OSC 7501 rev 0.4 / OSC 7577 / OSC 133;A wire telemetry types and parser
//! (moved to `orbit-protocol` in RFC 0006 PR 5; re-exported by `orbitd`).

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, STANDARD_NO_PAD};
use serde::{Deserialize, Serialize};

pub const OSC_7501_MAX_SEQ_BYTES: usize = 4096;
pub const OSC_7501_MAX_RECORDS: usize = 256;
pub const OSC_7501_CAPABILITY_REPLY: &str =
    "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Osc7501State {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
    Clear,
}

impl Osc7501State {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "idle" => Some(Self::Idle),
            "working" => Some(Self::Working),
            "done" => Some(Self::Done),
            "blocked" => Some(Self::Blocked),
            "error" => Some(Self::Error),
            "clear" => Some(Self::Clear),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Osc7501BlockedKind {
    Permission,
    Question,
    Auth,
}

impl Osc7501BlockedKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "permission" => Some(Self::Permission),
            "question" => Some(Self::Question),
            "auth" => Some(Self::Auth),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Osc7501Record {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Osc7501State>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Osc7501BlockedKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OscPromptState {
    pub ready: bool,
    pub saw_ready_signal: bool,
    pub draft_non_empty: bool,
    #[serde(default)]
    pub saw_explicit_draft_signal: bool,
    pub last_osc_code: Option<u16>,
    pub raw_markers: Vec<String>,
    #[serde(default)]
    pub capability_query_seen: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub records: BTreeMap<String, Osc7501Record>,
}

impl OscPromptState {
    /// Returns true when an explicit protocol signal (e.g. OSC 7577 `draft=0`) declared
    /// that the input draft is empty — allowing transports to skip text-heuristic draft checks.
    ///
    /// Requires `last_osc_code == Some(7577)` so an older OSC 7577 line higher in scrollback
    /// cannot mask a newer OSC 7501 turn or newly typed draft.
    pub fn has_explicit_empty_draft(&self) -> bool {
        self.saw_explicit_draft_signal && !self.draft_non_empty && self.last_osc_code == Some(7577)
    }

    /// Returns true if any active OSC 7501 rev 0.4 record reports `working` or `blocked`,
    /// or a legacy/OSC 7577 signal explicitly marked the prompt busy.
    pub fn is_busy_or_blocked(&self) -> bool {
        let rev04_busy = self.records.values().any(|rec| {
            matches!(
                rec.state,
                Some(Osc7501State::Working | Osc7501State::Blocked)
            )
        });
        rev04_busy || (self.saw_ready_signal && !self.ready)
    }

    /// Return the highest-priority active OSC 7501 rev 0.4 record (`blocked > working > error > done > idle`).
    pub fn primary_status(&self) -> Option<&Osc7501Record> {
        let rank = |s: Option<Osc7501State>| match s {
            Some(Osc7501State::Blocked) => 5,
            Some(Osc7501State::Working) => 4,
            Some(Osc7501State::Error) => 3,
            Some(Osc7501State::Done) => 2,
            Some(Osc7501State::Idle) => 1,
            _ => 0,
        };
        self.records
            .values()
            .max_by_key(|rec| (rank(rec.state), rec.id.as_str()))
    }

    /// Mandatory OSC 7501 rev 0.4 capability query response to write back to PTY stdin
    /// whenever a harness (e.g. Pi 1.1+ or Claude Code 2.1.295+) probes `OSC 7501 ; ? ST`.
    pub fn capability_reply() -> &'static str {
        OSC_7501_CAPABILITY_REPLY
    }

    fn sync_ready_from_records(&mut self) {
        if self.records.is_empty() {
            return;
        }
        let any_busy = self
            .records
            .values()
            .any(|r| matches!(r.state, Some(Osc7501State::Working | Osc7501State::Blocked)));
        let any_settled = self.records.values().any(|r| {
            matches!(
                r.state,
                Some(Osc7501State::Idle | Osc7501State::Done | Osc7501State::Error)
            )
        });
        if any_busy {
            self.saw_ready_signal = true;
            self.ready = false;
        } else if any_settled {
            self.saw_ready_signal = true;
            self.ready = true;
        }
    }
}

fn contains_disallowed_control_chars(s: &str) -> bool {
    s.chars()
        .any(|c| c <= '\u{001F}' || c == '\u{007F}' || ('\u{0080}'..='\u{009F}').contains(&c))
}

fn decode_osc7501_base64(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > OSC_7501_MAX_SEQ_BYTES {
        return None;
    }
    let bytes = BASE64_STANDARD
        .decode(trimmed)
        .or_else(|_| STANDARD_NO_PAD.decode(trimmed))
        .ok()?;
    let decoded = String::from_utf8(bytes).ok()?;
    if contains_disallowed_control_chars(&decoded) {
        return None;
    }
    Some(decoded)
}

fn is_osc7501_rev04_payload(rest: &str) -> bool {
    let trimmed = rest.trim();
    if trimmed == "?" {
        return true;
    }
    trimmed.split(':').any(|pair| {
        if let Some((k, _)) = pair.split_once('=') {
            matches!(
                k.trim().to_ascii_lowercase().as_str(),
                "state" | "app" | "id" | "kind" | "progress" | "msg" | "title"
            )
        } else {
            false
        }
    })
}

fn apply_osc7501_rev04(state: &mut OscPromptState, rest: &str) {
    let trimmed = rest.trim();
    if trimmed == "?" {
        state.capability_query_seen = true;
        return;
    }

    let mut parsed_state: Option<Osc7501State> = None;
    let mut app: Option<String> = None;
    let mut id: Option<String> = None;
    let mut kind: Option<Osc7501BlockedKind> = None;
    let mut progress: Option<u8> = None;
    let mut msg: Option<String> = None;
    let mut title: Option<String> = None;

    for part in trimmed.split(':') {
        let Some((raw_k, raw_v)) = part.split_once('=') else {
            continue;
        };
        let key = raw_k.trim().to_ascii_lowercase();
        let val = raw_v.trim();
        match key.as_str() {
            "state" => {
                parsed_state = Osc7501State::parse(val);
            }
            "app" if !val.is_empty() => {
                app = Some(val.to_string());
            }
            "id" if !val.is_empty() => {
                id = Some(val.to_string());
            }
            "kind" => {
                kind = Osc7501BlockedKind::parse(val);
            }
            "progress" => {
                if let Ok(p) = val.parse::<u8>()
                    && p <= 100
                {
                    progress = Some(p);
                }
            }
            "msg" => match decode_osc7501_base64(val) {
                Some(decoded) => msg = Some(decoded),
                None => return,
            },
            "title" => match decode_osc7501_base64(val) {
                Some(decoded) => title = Some(decoded),
                None => return,
            },
            _ => {}
        }
    }

    let Some(st) = parsed_state else {
        return;
    };

    if st == Osc7501State::Clear {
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
            state.sync_ready_from_records();
        }
        return;
    }

    let rec_key = id
        .clone()
        .or_else(|| app.clone())
        .unwrap_or_else(|| "default".to_string());

    if !state.records.contains_key(&rec_key) && state.records.len() >= OSC_7501_MAX_RECORDS {
        return;
    }

    let entry = state
        .records
        .entry(rec_key.clone())
        .or_insert_with(|| Osc7501Record {
            id: rec_key,
            ..Osc7501Record::default()
        });
    entry.state = Some(st);
    if let Some(a) = app {
        entry.app = Some(a);
    }
    entry.kind = if st == Osc7501State::Blocked {
        kind
    } else {
        None
    };
    entry.progress = if st == Osc7501State::Working {
        progress
    } else {
        None
    };
    if msg.is_some() {
        entry.msg = msg;
    }
    if title.is_some() {
        entry.title = title;
    }
    state.sync_ready_from_records();
}

/// Parse **OSC 7501 Program Status Protocol rev 0.4**, legacy `v0.3.3` OSC 7501 tokens,
/// `OSC 7577` prompt/draft telemetry markers, and `OSC 133;A` shell-prompt resets from a stream.
pub fn parse_osc_prompt_state(stream: &str) -> OscPromptState {
    let mut state = OscPromptState::default();
    let bytes = stream.as_bytes();
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        if bytes[i] == 0x1b && bytes[i + 1] == b']' {
            let start = i + 2;
            let mut end = start;
            let mut next_i = bytes.len();
            let mut terminated = false;
            while end < bytes.len() {
                if bytes[end] == 0x07 {
                    next_i = end + 1;
                    terminated = true;
                    break;
                }
                if bytes[end] == 0x1b && end + 1 < bytes.len() && bytes[end + 1] == b'\\' {
                    next_i = end + 2;
                    terminated = true;
                    break;
                }
                end += 1;
            }
            if terminated && end > start && (end - start) <= OSC_7501_MAX_SEQ_BYTES {
                let body = &stream[start..end];
                if let Some((code_str, rest)) = body.split_once(';')
                    && let Ok(code) = code_str.parse::<u16>()
                {
                    match code {
                        7501 => {
                            state.last_osc_code = Some(7501);
                            state.raw_markers.push(format!("7501;{rest}"));
                            if is_osc7501_rev04_payload(rest) {
                                apply_osc7501_rev04(&mut state, rest);
                            } else {
                                parse_legacy_osc_tokens(&mut state, rest);
                            }
                        }
                        7577 => {
                            state.last_osc_code = Some(7577);
                            state.raw_markers.push(format!("7577;{rest}"));
                            parse_legacy_osc_tokens(&mut state, rest);
                        }
                        133 => {
                            let trimmed = rest.trim();
                            if trimmed == "A" || trimmed.starts_with("A;") {
                                state.saw_explicit_draft_signal = false;
                                state.records.retain(|_, r| {
                                    matches!(
                                        r.state,
                                        Some(Osc7501State::Done | Osc7501State::Error)
                                    )
                                });
                                if state.records.is_empty() {
                                    state.saw_ready_signal = true;
                                    state.ready = true;
                                } else {
                                    state.sync_ready_from_records();
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            i = next_i;
            continue;
        }
        i += 1;
    }
    state
}

fn parse_legacy_osc_tokens(state: &mut OscPromptState, rest: &str) {
    for token in rest.split([';', ',', ' ']) {
        let tok = token.trim();
        if tok.is_empty() {
            continue;
        }
        let lower = tok.to_ascii_lowercase();
        match lower.as_str() {
            "idle" | "ready" | "prompt" | "settled" => {
                state.ready = true;
                state.saw_ready_signal = true;
            }
            "busy" | "running" | "streaming" => {
                state.ready = false;
                state.saw_ready_signal = true;
            }
            "draft=0" | "draft=false" | "draft=empty" | "draft=" => {
                state.draft_non_empty = false;
                state.saw_explicit_draft_signal = true;
            }
            "draft=1" | "draft=true" | "draft=dirty" => {
                state.draft_non_empty = true;
                state.saw_explicit_draft_signal = true;
            }
            _ if lower.starts_with("draft=") => {
                let val = &tok[6..];
                state.draft_non_empty = !val.trim().is_empty();
                state.saw_explicit_draft_signal = true;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;

    #[test]
    fn osc_7501_rev04_conformance_records_base64_bounds_and_query() {
        let msg_b64 = BASE64_STANDARD.encode("运行 cargo test 中 (CJK)");
        let title_b64 = BASE64_STANDARD.encode("Pi Agent");
        let stream = format!(
            "\x1b]7501;?\x1b\\\
             \x1b]7501;state=working:app=pi:id=task/sub:title={title_b64}:msg={msg_b64}\x1b\\\
             \x1b]7501;state=blocked:app=claude:id=perm1:kind=permission:msg={}\x07",
            BASE64_STANDARD.encode("Approve git push?")
        );
        let st = parse_osc_prompt_state(&stream);
        assert!(st.capability_query_seen);
        assert!(OscPromptState::capability_reply().starts_with("\x1b]7501;?:"));
        assert!(st.is_busy_or_blocked());
        assert!(!st.ready);
        assert_eq!(st.records.len(), 2);

        let pi_rec = st.records.get("task/sub").expect("pi record");
        assert_eq!(pi_rec.state, Some(Osc7501State::Working));
        assert_eq!(pi_rec.app.as_deref(), Some("pi"));
        assert_eq!(pi_rec.title.as_deref(), Some("Pi Agent"));
        assert_eq!(pi_rec.msg.as_deref(), Some("运行 cargo test 中 (CJK)"));

        let claude_rec = st.records.get("perm1").expect("claude record");
        assert_eq!(claude_rec.state, Some(Osc7501State::Blocked));
        assert_eq!(claude_rec.kind, Some(Osc7501BlockedKind::Permission));
        assert_eq!(claude_rec.msg.as_deref(), Some("Approve git push?"));
        assert_eq!(st.primary_status().map(|r| r.id.as_str()), Some("perm1"));

        let cleared = format!(
            "{stream}\x1b]7501;state=clear:id=perm1\x1b\\\x1b]7501;state=done:app=pi:id=task/sub\x1b\\"
        );
        let st2 = parse_osc_prompt_state(&cleared);
        assert_eq!(st2.records.len(), 1);
        assert!(!st2.is_busy_or_blocked());
        assert!(st2.ready);

        let with_prompt = "\x1b]7501;state=working:app=pi:id=w1\x1b\\\
             \x1b]7501;state=done:app=pi:id=d1\x1b\\\
             \x1b]133;A\x1b\\";
        let st3 = parse_osc_prompt_state(with_prompt);
        assert!(!st3.records.contains_key("w1"));
        assert!(st3.records.contains_key("d1"));
        assert!(!st3.is_busy_or_blocked());

        let huge = format!("\x1b]7501;state=working:id={}\x1b\\", "a".repeat(4100));
        let st_huge = parse_osc_prompt_state(&huge);
        assert!(st_huge.records.is_empty());
        assert!(!st_huge.is_busy_or_blocked());

        let mut many = String::new();
        for idx in 0..270 {
            many.push_str(&format!("\x1b]7501;state=idle:id=rec_{idx}\x1b\\"));
        }
        let st_many = parse_osc_prompt_state(&many);
        assert_eq!(st_many.records.len(), OSC_7501_MAX_RECORDS);
    }

    #[test]
    fn osc7501_rev04_progress_hierarchical_clear_and_control_char_rejection() {
        let stream = "\x1b]7501;state=working:app=rex:id=task/1:progress=42\x1b\\\
                      \x1b]7501;state=working:app=rex:id=task/2:progress=150\x1b\\\
                      \x1b]7501;state=working:app=rex:id=other\x1b\\";
        let st = parse_osc_prompt_state(stream);
        assert_eq!(st.records.get("task/1").and_then(|r| r.progress), Some(42));
        assert_eq!(st.records.get("task/2").and_then(|r| r.progress), None);

        let cleared = format!("{stream}\x1b]7501;state=clear:id=task\x1b\\");
        let st2 = parse_osc_prompt_state(&cleared);
        assert!(!st2.records.contains_key("task/1"));
        assert!(!st2.records.contains_key("task/2"));
        assert!(st2.records.contains_key("other"));

        let bad_msg = BASE64_STANDARD.encode("bad\x1b[31mtext");
        let bad_stream = format!("\x1b]7501;state=working:id=bad:msg={bad_msg}\x1b\\");
        let st3 = parse_osc_prompt_state(&bad_stream);
        assert!(st3.records.is_empty());
    }

    #[test]
    fn osc_7501_and_7577_pure_prompt_state_parsing() {
        let dirty = "output\n\x1b]7501;ready;draft=1\x07> half typed";
        let st = parse_osc_prompt_state(dirty);
        assert!(st.ready);
        assert!(st.draft_non_empty);
        assert_eq!(st.last_osc_code, Some(7501));

        let clean = "\x1b]7577;idle;draft=0\x1b\\\n> ";
        let st2 = parse_osc_prompt_state(clean);
        assert!(st2.ready);
        assert!(!st2.draft_non_empty);
        assert_eq!(st2.last_osc_code, Some(7577));
    }
}
