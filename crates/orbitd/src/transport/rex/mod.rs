//! Tier 2A: Rex terminal multiplexer wake transport (`rex_block`).
//!
//! API boundary & empirically verified protocol contract are documented in
//! `crates/orbitd/src/transport/rex/README.md` (baseline: Rex `1.0.1`, `api_revision: 31`).
//!
//! Core invariants:
//! - Every `rex` CLI invocation passes `--autostart=false` so read-only probes and
//!   readiness checks never silently launch a background Rex server.
//! - Multi-layer readiness gate:
//!   1. `block call -b <block> process` → dead (`last_exit != null`) fail-closed (`seat_offline`)
//!      + bare-shell fail-closed (`seat_agent_exited`) when a known agent harness exits to shell.
//!   2. `block call -b <block> input_mode` → defer (`rex_no_echo_prompt`) on hidden password prompts.
//!   3. `block call -b <block> program_status` → native server-side OSC 7501 rev 0.4 status.
//!   4. `capture -b <block> --trim --unwrap` (bounded trailing tail) → `draft_wait` & TUI busy heuristics.
//!   5. 2-sample screen stability check when no explicit settled OSC status is present.
//! - Reliable delivery: single-line `rex send -b <block> -- <prompt>`, settle delay,
//!   `rex send-key -b <block> enter`, plus post-submit verification with at most ONE retry `enter`.

use std::collections::HashSet;
use std::time::Duration;

use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::process::Command;

use crate::transport::osc::{
    has_tui_busy_indicator, has_unsent_draft, normalize_screen_for_stability,
    parse_osc_prompt_state, prompt_contains_unsent_text,
};
use crate::transport::tmux::{is_bare_shell_command, is_known_agent_harness};
use crate::transport::{
    BackendProbe, BoxFuture, DeliveryReceipt, DeliveryStatus, ReadinessReport, ReadinessState,
    SeatCandidate, SeatModel, TransportConfig, WakeContext, WakeTransport, WatchTarget,
    truncate_single_line,
};

pub const REX_MIN_API_REVISION: u32 = 31;
const REX_CAPTURE_TAIL_LINES: usize = 64;

/// Parsed Rex seat handle (`rex://<block_id>[@<server>]` or raw `<block_id>[@<server>]`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexBlockTarget {
    pub block_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
}

/// Parse a Rex seat handle into a canonical block ID and optional remote `-S <server>`.
pub fn parse_rex_handle(raw: &str) -> Option<RexBlockTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let body = trimmed.strip_prefix("rex://").unwrap_or(trimmed).trim();
    if body.is_empty() {
        return None;
    }
    let (block_part, server_part) = match body.split_once('@') {
        Some((b, s)) => (
            b.trim(),
            Some(s.trim()).filter(|v| !v.is_empty()).map(str::to_string),
        ),
        None => (body, None),
    };
    if block_part.is_empty() || block_part.chars().any(char::is_whitespace) {
        return None;
    }
    Some(RexBlockTarget {
        block_id: block_part.to_string(),
        server: server_part,
    })
}

/// Format a canonical Orbit seat handle for Rex (`rex://<block_id>[@<server>]`).
pub fn format_rex_handle(block_id: &str, server: Option<&str>) -> String {
    let clean_block = block_id
        .trim()
        .strip_prefix("rex://")
        .unwrap_or(block_id.trim());
    match server.map(str::trim).filter(|s| !s.is_empty()) {
        Some(srv) => format!("rex://{clean_block}@{srv}"),
        None => format!("rex://{clean_block}"),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexProcessEntry {
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub argv0: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub script: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexProcessInfo {
    #[serde(default)]
    pub last_exit: Option<Value>,
    #[serde(default)]
    pub child: Option<RexProcessEntry>,
    #[serde(default)]
    pub foreground: Option<RexProcessEntry>,
    #[serde(default)]
    pub ancestors: Vec<RexProcessEntry>,
    #[serde(default)]
    pub home: Option<String>,
}

impl RexProcessInfo {
    pub fn primary_pid(&self) -> Option<u32> {
        self.foreground
            .as_ref()
            .and_then(|f| f.pid)
            .or_else(|| self.child.as_ref().and_then(|c| c.pid))
    }

    pub fn primary_cwd(&self) -> Option<String> {
        self.foreground
            .as_ref()
            .and_then(|f| f.cwd.as_deref())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.child
                    .as_ref()
                    .and_then(|c| c.cwd.as_deref())
                    .filter(|s| !s.trim().is_empty())
            })
            .map(str::to_string)
    }

    pub fn foreground_command(&self) -> Option<&str> {
        self.foreground
            .as_ref()
            .and_then(|f| {
                f.name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| f.argv0.as_deref().filter(|s| !s.trim().is_empty()))
            })
            .or_else(|| {
                self.child
                    .as_ref()
                    .and_then(|c| c.name.as_deref().filter(|s| !s.trim().is_empty()))
            })
    }

    pub fn live_pids(&self) -> HashSet<u32> {
        let mut pids = HashSet::new();
        if let Some(pid) = self.foreground.as_ref().and_then(|p| p.pid) {
            pids.insert(pid);
        }
        if let Some(pid) = self.child.as_ref().and_then(|p| p.pid) {
            pids.insert(pid);
        }
        for anc in &self.ancestors {
            if let Some(pid) = anc.pid {
                pids.insert(pid);
            }
        }
        pids
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexInputMode {
    #[serde(default)]
    pub echo: Option<bool>,
    #[serde(default)]
    pub canonical: Option<bool>,
    #[serde(default)]
    pub signals: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexProgramStatusOwner {
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexProgramStatusRecord {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub progress: Option<u8>,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub effective_app: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub msg: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub owner: Option<RexProgramStatusOwner>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexProgramStatusResponse {
    #[serde(default)]
    pub records: Vec<RexProgramStatusRecord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexBlockMeta {
    pub block_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_command: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RexWhoamiResponse {
    #[serde(default)]
    rex_version: Option<String>,
    #[serde(default)]
    api_revision: Option<u32>,
    #[serde(default)]
    session_count: Option<u64>,
    #[serde(default)]
    block_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RexBlockInspectPayload {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    block_id: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    window_id: Option<String>,
    #[serde(default)]
    creator_name: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    placement: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RexBlockInspectEnvelope {
    #[serde(default)]
    block: Option<RexBlockInspectPayload>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    window_id: Option<String>,
    #[serde(default)]
    creator_name: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    placement: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RexSessionEntry {
    #[serde(default, alias = "id")]
    session_id: String,
    #[serde(default)]
    label: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RexSessionListEnvelope {
    #[serde(default)]
    sessions: Vec<RexSessionEntry>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RexBlockListEnvelope {
    #[serde(default)]
    blocks: Vec<RexBlockInspectPayload>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RexClientInfo {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    app_name: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RexClientEntry {
    #[serde(default, alias = "id")]
    client_id: String,
    #[serde(default)]
    connection_state: Option<String>,
    #[serde(default)]
    info: Option<RexClientInfo>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RexClientListEnvelope {
    #[serde(default)]
    clients: Vec<RexClientEntry>,
}

fn resolve_rex_bin(cfg: Option<&TransportConfig>) -> String {
    if let Ok(env_bin) = std::env::var("ORBIT_REX_BIN")
        && !env_bin.trim().is_empty()
    {
        return env_bin;
    }
    if let Some(c) = cfg
        && let Some(bin) = c.rex_bin.as_deref().filter(|s| !s.trim().is_empty())
    {
        return bin.to_string();
    }
    "rex".to_string()
}

fn env_ms(var: &str, default_ms: u64, max_ms: u64) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default_ms)
        .min(max_ms)
}

fn format_rex_timeout(timeout: Duration) -> String {
    let ms = timeout.as_millis().clamp(250, 30_000);
    format!("{ms}ms")
}

fn build_rex_args(server: Option<&str>, timeout: Duration, tail: &[&str]) -> Vec<String> {
    let mut args = vec![
        "--autostart=false".to_string(),
        "--timeout".to_string(),
        format_rex_timeout(timeout),
    ];
    if let Some(srv) = server.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("-S".to_string());
        args.push(srv.to_string());
    }
    args.extend(tail.iter().map(|s| (*s).to_string()));
    args
}

async fn run_rex_with_timeout(
    rex_bin: &str,
    server: Option<&str>,
    tail: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let args = build_rex_args(server, timeout, tail);
    let mut cmd = Command::new(rex_bin);
    cmd.args(&args).kill_on_drop(true);
    let wall_timeout = timeout.saturating_add(Duration::from_millis(500));
    match tokio::time::timeout(wall_timeout, cmd.output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) => Err(format!("failed to run '{rex_bin}': {e}")),
        Err(_) => Err(format!(
            "rex {} timed out after {:.1}s",
            tail.first().copied().unwrap_or(""),
            timeout.as_secs_f64()
        )),
    }
}

fn run_rex_sync(
    rex_bin: &str,
    server: Option<&str>,
    tail: &[&str],
    timeout: Duration,
) -> Option<std::process::Output> {
    let args = build_rex_args(server, timeout, tail);
    std::process::Command::new(rex_bin)
        .args(&args)
        .output()
        .ok()
}

/// Extract the trailing `max_lines` of `rex capture` output without allocating a full clone
/// of up to 64 MiB scrollback.
pub fn tail_capture_lines(raw: &str, max_lines: usize) -> &str {
    if max_lines == 0 || raw.is_empty() {
        return "";
    }
    let bytes = raw.as_bytes();
    let mut end = bytes.len();
    while end > 0 && (bytes[end - 1] == b'\n' || bytes[end - 1] == b'\r') {
        end -= 1;
    }
    let mut newlines = 0usize;
    let mut idx = end;
    while idx > 0 {
        idx -= 1;
        if bytes[idx] == b'\n' {
            newlines += 1;
            if newlines >= max_lines {
                return &raw[idx + 1..];
            }
        }
    }
    raw
}

fn parse_block_inspect_meta(block_id: &str, raw: &[u8]) -> Option<RexBlockMeta> {
    let env: RexBlockInspectEnvelope = serde_json::from_slice(raw).ok()?;
    let inner = env.block;
    Some(RexBlockMeta {
        block_id: inner
            .as_ref()
            .and_then(|b| b.id.clone().or_else(|| b.block_id.clone()))
            .or(env.id)
            .unwrap_or_else(|| block_id.to_string()),
        session_id: inner
            .as_ref()
            .and_then(|b| b.session_id.clone())
            .or(env.session_id),
        window_id: inner
            .as_ref()
            .and_then(|b| b.window_id.clone())
            .or(env.window_id),
        creator_name: inner
            .as_ref()
            .and_then(|b| b.creator_name.clone())
            .or(env.creator_name),
        label: inner.as_ref().and_then(|b| b.label.clone()).or(env.label),
        placement: inner
            .as_ref()
            .and_then(|b| b.placement.clone())
            .or(env.placement),
        pid: None,
        cwd: None,
        foreground_command: None,
    })
}

/// Synchronous Rex block metadata query helper for CLI (`orbit bind` auto-detect & `orbit watch`).
///
/// Always passes `--autostart=false` so read-only CLI inspection never starts a Rex server.
pub fn query_rex_block_meta_sync(
    handle: &str,
    rex_bin_override: Option<&str>,
) -> Option<RexBlockMeta> {
    let target = parse_rex_handle(handle)?;
    let rex_bin = rex_bin_override
        .map(str::to_string)
        .or_else(|| {
            std::env::var("ORBIT_REX_BIN")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "rex".to_string());
    let timeout = Duration::from_secs(2);

    // Note: `rex block inspect -s <BLOCK> <BLOCK> --json` takes `<BLOCK>` positionally
    // AND requires `-s <SESSION|BLOCK>` so it resolves blocks outside the ambient session.
    let mut meta = run_rex_sync(
        &rex_bin,
        target.server.as_deref(),
        &[
            "block",
            "inspect",
            "-s",
            &target.block_id,
            &target.block_id,
            "--json",
        ],
        timeout,
    )
    .filter(|o| o.status.success())
    .and_then(|o| parse_block_inspect_meta(&target.block_id, &o.stdout))
    .unwrap_or_else(|| RexBlockMeta {
        block_id: target.block_id.clone(),
        ..RexBlockMeta::default()
    });

    if let Some(proc_out) = run_rex_sync(
        &rex_bin,
        target.server.as_deref(),
        &[
            "block",
            "call",
            "-s",
            &target.block_id,
            "-b",
            &target.block_id,
            "process",
        ],
        timeout,
    ) && proc_out.status.success()
        && let Ok(proc_info) = serde_json::from_slice::<RexProcessInfo>(&proc_out.stdout)
    {
        meta.pid = proc_info.primary_pid();
        meta.cwd = proc_info.primary_cwd();
        meta.foreground_command = proc_info.foreground_command().map(str::to_string);
    }

    if meta.session_id.is_none()
        && meta.window_id.is_none()
        && meta.pid.is_none()
        && meta.cwd.is_none()
    {
        return None;
    }
    Some(meta)
}

fn find_connected_rex_app_client_sync(
    rex_bin: &str,
    server: Option<&str>,
) -> Option<(String, String)> {
    let out = run_rex_sync(
        rex_bin,
        server,
        &["client", "ls", "--json"],
        Duration::from_secs(2),
    )?;
    if !out.status.success() {
        return None;
    }
    let list: RexClientListEnvelope = serde_json::from_slice(&out.stdout).ok()?;
    for client in list.clients {
        let is_app = client
            .info
            .as_ref()
            .and_then(|i| i.kind.as_deref())
            .is_some_and(|k| k.eq_ignore_ascii_case("app"));
        let connected = client
            .connection_state
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("connected"));
        if is_app && connected && !client.client_id.trim().is_empty() {
            let app_label = client
                .info
                .as_ref()
                .and_then(|i| i.app_name.as_deref().or(i.name.as_deref()))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Rex")
                .to_string();
            return Some((client.client_id, app_label));
        }
    }
    None
}

fn find_busy_program_status<'a>(
    records: &'a [RexProgramStatusRecord],
    proc_info: Option<&RexProcessInfo>,
) -> Option<&'a RexProgramStatusRecord> {
    let live_pids = proc_info.map(RexProcessInfo::live_pids);
    records.iter().find(|rec| {
        let st = rec.state.trim().to_ascii_lowercase();
        if st != "working" && st != "blocked" {
            return false;
        }
        // If `owner.pid` is reported and we have a non-empty pane process tree, ensure the
        // owner is still live in the pane (avoids stale records from exited subcommands).
        if let (Some(owner_pid), Some(pids)) =
            (rec.owner.as_ref().and_then(|o| o.pid), live_pids.as_ref())
            && !pids.is_empty()
            && !pids.contains(&owner_pid)
        {
            return false;
        }
        true
    })
}

/// Tier 2A: Rex terminal multiplexer wake transport (`rex_block`).
pub struct RexBlockTransport;

impl WakeTransport for RexBlockTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::RexBlock
    }

    fn probe<'a>(&'a self, cfg: &'a TransportConfig) -> BoxFuture<'a, BackendProbe> {
        Box::pin(async move {
            let rex_bin = resolve_rex_bin(Some(cfg));
            let timeout = Duration::from_secs(2);
            let inside_rex = std::env::var("REX_BLOCK")
                .ok()
                .is_some_and(|v| !v.trim().is_empty());

            match run_rex_with_timeout(&rex_bin, None, &["whoami", "--json"], timeout).await {
                Ok(out) if out.status.success() => {
                    let whoami: RexWhoamiResponse =
                        serde_json::from_slice(&out.stdout).unwrap_or_default();
                    let version = whoami
                        .rex_version
                        .clone()
                        .map(|v| match whoami.api_revision {
                            Some(rev) => format!("rex {v} (api_revision {rev})"),
                            None => format!("rex {v}"),
                        });
                    let rev_ok = whoami
                        .api_revision
                        .is_none_or(|rev| rev >= REX_MIN_API_REVISION);
                    let sessions = whoami.session_count.unwrap_or(0);
                    let detail = if !rev_ok {
                        format!(
                            "Interactive Terminal seat — Rex server running (api_revision {} < recommended {REX_MIN_API_REVISION})",
                            whoami.api_revision.unwrap_or(0)
                        )
                    } else if inside_rex || whoami.block_id.is_some() {
                        format!(
                            "Interactive Terminal seat — active inside Rex session ({sessions} sessions)"
                        )
                    } else {
                        format!("Interactive Terminal seat — Rex server live ({sessions} sessions)")
                    };
                    BackendProbe {
                        transport: TransportKind::RexBlock,
                        seat_model: SeatModel::InteractiveTerminal,
                        available: true,
                        version,
                        detail,
                    }
                }
                Ok(out) => {
                    // Server is not running (or unreachable); check if binary exists via `rex version`
                    // without ever auto-starting the server.
                    let ver_out = run_rex_with_timeout(&rex_bin, None, &["version"], timeout).await;
                    let version = ver_out
                        .ok()
                        .filter(|o| o.status.success())
                        .map(|o| {
                            String::from_utf8_lossy(&o.stdout)
                                .lines()
                                .next()
                                .unwrap_or("")
                                .trim()
                                .to_string()
                        })
                        .filter(|s| !s.is_empty());
                    let err_msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    BackendProbe {
                        transport: TransportKind::RexBlock,
                        seat_model: SeatModel::InteractiveTerminal,
                        available: false,
                        version,
                        detail: if err_msg.is_empty() {
                            "Interactive Terminal seat — Rex CLI installed, server not running"
                                .to_string()
                        } else {
                            format!(
                                "Interactive Terminal seat — Rex server unavailable ({err_msg})"
                            )
                        },
                    }
                }
                Err(e) => BackendProbe {
                    transport: TransportKind::RexBlock,
                    seat_model: SeatModel::InteractiveTerminal,
                    available: false,
                    version: None,
                    detail: e,
                },
            }
        })
    }

    fn discover_seats<'a>(&'a self, cfg: &'a TransportConfig) -> BoxFuture<'a, Vec<SeatCandidate>> {
        Box::pin(async move {
            let rex_bin = resolve_rex_bin(Some(cfg));
            let timeout = Duration::from_secs(2);
            let current_block = std::env::var("REX_BLOCK")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());

            // Real Rex 1.0.1 rejects `block ls -A --json` ("requires one session. Pass -s SESSION"),
            // so enumerate sessions via `rex ls --json` and query `block ls -s <session> --json --short=false`.
            let Ok(ls_out) = run_rex_with_timeout(&rex_bin, None, &["ls", "--json"], timeout).await
            else {
                return Vec::new();
            };
            if !ls_out.status.success() {
                return Vec::new();
            }
            let Ok(session_list) = serde_json::from_slice::<RexSessionListEnvelope>(&ls_out.stdout)
            else {
                return Vec::new();
            };

            let mut candidates = Vec::new();
            for sess in session_list.sessions {
                let sid = sess.session_id.trim();
                if sid.is_empty() {
                    continue;
                }
                let Ok(out) = run_rex_with_timeout(
                    &rex_bin,
                    None,
                    &["block", "ls", "-s", sid, "--json", "--short=false"],
                    timeout,
                )
                .await
                else {
                    continue;
                };
                if !out.status.success() {
                    continue;
                }
                let Ok(list) = serde_json::from_slice::<RexBlockListEnvelope>(&out.stdout) else {
                    continue;
                };
                let sess_label = sess
                    .label
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(sid);

                for block in list.blocks {
                    let is_terminal = block
                        .creator_name
                        .as_deref()
                        .is_some_and(|c| c == "com.superlogical.terminal");
                    let is_closed = block
                        .placement
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case("closed"));
                    if !is_terminal || is_closed {
                        continue;
                    }
                    let Some(block_id) =
                        block.id.or(block.block_id).filter(|s| !s.trim().is_empty())
                    else {
                        continue;
                    };
                    let is_current = current_block.as_deref() == Some(block_id.as_str());
                    let (mut pid, mut cwd, mut fg_cmd) = (None, None, None);
                    if let Ok(proc_out) = run_rex_with_timeout(
                        &rex_bin,
                        None,
                        &["block", "call", "-s", sid, "-b", &block_id, "process"],
                        timeout,
                    )
                    .await
                        && proc_out.status.success()
                        && let Ok(proc_info) =
                            serde_json::from_slice::<RexProcessInfo>(&proc_out.stdout)
                    {
                        pid = proc_info.primary_pid();
                        cwd = proc_info.primary_cwd();
                        fg_cmd = proc_info.foreground_command().map(str::to_string);
                    }

                    let block_label = block
                        .label
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&block_id);
                    let cmd_tag = fg_cmd.as_deref().unwrap_or("terminal");
                    candidates.push(SeatCandidate {
                        transport: TransportKind::RexBlock,
                        handle: format_rex_handle(&block_id, None),
                        pid,
                        cwd,
                        label: format!("{sess_label} / {block_label} ({block_id}, {cmd_tag})"),
                        is_current,
                    });
                }
            }
            candidates
        })
    }

    fn check_readiness<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, ReadinessReport> {
        Box::pin(async move {
            let Some(raw_handle) = ctx
                .session
                .handle
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            else {
                return ReadinessReport {
                    state: ReadinessState::FailedClosed {
                        reason: "rex_block_missing".to_string(),
                    },
                    detail: "rex_block seat has no block handle (e.g. rex://block:<uuid>)"
                        .to_string(),
                    payload: None,
                };
            };
            let Some(target) = parse_rex_handle(raw_handle) else {
                return ReadinessReport {
                    state: ReadinessState::FailedClosed {
                        reason: "rex_block_missing".to_string(),
                    },
                    detail: format!("invalid rex_block handle '{raw_handle}'"),
                    payload: None,
                };
            };

            let cfg = TransportConfig::for_root(Some(&ctx.root));
            let rex_bin = resolve_rex_bin(Some(&cfg));
            let rex_timeout = Duration::from_secs_f64(ctx.timeout_secs.clamp(0.5, 15.0));
            let server = target.server.as_deref();
            let block_id = target.block_id.as_str();

            // Layer 1: Process liveness & bare-shell fail-closed guard
            // Passing `-s <block_id>` resolves the owning session even when REX_BLOCK is unset or differs.
            let proc_out = match run_rex_with_timeout(
                &rex_bin,
                server,
                &["block", "call", "-s", block_id, "-b", block_id, "process"],
                rex_timeout,
            )
            .await
            {
                Ok(out) => out,
                Err(e) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "rex_unavailable".to_string(),
                        },
                        detail: e,
                        payload: Some(json!({ "block_id": block_id, "server": server })),
                    };
                }
            };
            if !proc_out.status.success() {
                return ReadinessReport {
                    state: ReadinessState::FailedClosed {
                        reason: "rex_block_unreachable".to_string(),
                    },
                    detail: format!(
                        "rex process probe failed for {block_id}: {}",
                        String::from_utf8_lossy(&proc_out.stderr).trim()
                    ),
                    payload: Some(json!({ "block_id": block_id, "server": server })),
                };
            }
            let proc_info: RexProcessInfo = match serde_json::from_slice(&proc_out.stdout) {
                Ok(p) => p,
                Err(e) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "rex_protocol_error".to_string(),
                        },
                        detail: format!("invalid JSON from rex process probe for {block_id}: {e}"),
                        payload: Some(json!({ "block_id": block_id, "server": server })),
                    };
                }
            };

            if proc_info.last_exit.is_some() {
                return ReadinessReport {
                    state: ReadinessState::FailedClosed {
                        reason: "seat_offline".to_string(),
                    },
                    detail: format!(
                        "rex block {block_id} process exited (last_exit={}); restart or rebind seat",
                        proc_info
                            .last_exit
                            .as_ref()
                            .map(Value::to_string)
                            .unwrap_or_default()
                    ),
                    payload: Some(json!({
                        "block_id": block_id,
                        "server": server,
                        "process": proc_info,
                    })),
                };
            }

            if is_known_agent_harness(ctx.session.harness.as_deref())
                && proc_info
                    .foreground_command()
                    .is_some_and(is_bare_shell_command)
            {
                return ReadinessReport {
                    state: ReadinessState::FailedClosed {
                        reason: "seat_agent_exited".to_string(),
                    },
                    detail: format!(
                        "rex block {block_id} returned to bare shell '{}' (expected harness '{}'); refusing to inject wake prompt into shell",
                        proc_info.foreground_command().unwrap_or("shell"),
                        ctx.session.harness.as_deref().unwrap_or("agent")
                    ),
                    payload: Some(json!({
                        "block_id": block_id,
                        "server": server,
                        "process": proc_info,
                    })),
                };
            }

            // Layer 2: Input mode guard (Unix no-echo canonical password prompt → defer)
            let mut input_mode: Option<RexInputMode> = None;
            if let Ok(im_out) = run_rex_with_timeout(
                &rex_bin,
                server,
                &[
                    "block",
                    "call",
                    "-s",
                    block_id,
                    "-b",
                    block_id,
                    "input_mode",
                ],
                rex_timeout,
            )
            .await
                && im_out.status.success()
                && let Ok(im) = serde_json::from_slice::<RexInputMode>(&im_out.stdout)
            {
                if im.echo == Some(false) && im.canonical == Some(true) {
                    return ReadinessReport {
                        state: ReadinessState::Deferred,
                        detail: format!(
                            "draft_wait deferred rex injection on block {block_id} (rex_no_echo_prompt=true)"
                        ),
                        payload: Some(json!({
                            "block_id": block_id,
                            "server": server,
                            "rex_no_echo_prompt": true,
                            "input_mode": im,
                            "process": proc_info,
                        })),
                    };
                }
                input_mode = Some(im);
            }

            // Layer 3: Native server-side OSC 7501 rev 0.4 program_status
            let mut program_status = RexProgramStatusResponse::default();
            if let Ok(ps_out) = run_rex_with_timeout(
                &rex_bin,
                server,
                &[
                    "block",
                    "call",
                    "-s",
                    block_id,
                    "-b",
                    block_id,
                    "program_status",
                ],
                rex_timeout,
            )
            .await
                && ps_out.status.success()
                && let Ok(ps) = serde_json::from_slice::<RexProgramStatusResponse>(&ps_out.stdout)
            {
                program_status = ps;
            }

            if let Some(busy_rec) =
                find_busy_program_status(&program_status.records, Some(&proc_info))
            {
                return ReadinessReport {
                    state: ReadinessState::Deferred,
                    detail: format!(
                        "draft_wait deferred rex injection on block {block_id} (rex_program_status_busy=true, state={}, kind={}, msg={})",
                        busy_rec.state,
                        busy_rec.kind.as_deref().unwrap_or("none"),
                        busy_rec.msg.as_deref().unwrap_or("")
                    ),
                    payload: Some(json!({
                        "block_id": block_id,
                        "server": server,
                        "rex_program_status_busy": true,
                        "busy_record": busy_rec,
                        "program_status": program_status,
                        "input_mode": input_mode,
                        "process": proc_info,
                    })),
                };
            }
            let has_settled_osc_status = program_status.records.iter().any(|r| {
                matches!(
                    r.state.trim().to_ascii_lowercase().as_str(),
                    "idle" | "done" | "error"
                )
            });

            // Layer 4: Screen capture tail (`--trim --unwrap`) + draft_wait & TUI busy heuristics
            let capture_raw = match run_rex_with_timeout(
                &rex_bin,
                server,
                &[
                    "capture", "-s", block_id, "-b", block_id, "--trim", "--unwrap",
                ],
                rex_timeout,
            )
            .await
            {
                Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).to_string(),
                Ok(out) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "rex_block_unreachable".to_string(),
                        },
                        detail: format!(
                            "rex capture failed for {block_id}: {}",
                            String::from_utf8_lossy(&out.stderr).trim()
                        ),
                        payload: Some(json!({ "block_id": block_id, "server": server })),
                    };
                }
                Err(e) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "rex_unavailable".to_string(),
                        },
                        detail: e,
                        payload: Some(json!({ "block_id": block_id, "server": server })),
                    };
                }
            };
            let tail = tail_capture_lines(&capture_raw, REX_CAPTURE_TAIL_LINES);
            let osc = parse_osc_prompt_state(tail);
            let draft_detected = osc.draft_non_empty || has_unsent_draft(tail);
            let busy_detected = osc.is_busy_or_blocked() || has_tui_busy_indicator(tail);
            if draft_detected || busy_detected {
                return ReadinessReport {
                    state: ReadinessState::Deferred,
                    detail: format!(
                        "draft_wait deferred rex injection on block {block_id} (draft_non_empty={draft_detected}, busy={busy_detected})"
                    ),
                    payload: Some(json!({
                        "block_id": block_id,
                        "server": server,
                        "draft_non_empty": draft_detected,
                        "busy": busy_detected,
                        "program_status": program_status,
                        "input_mode": input_mode,
                        "process": proc_info,
                        "osc": osc,
                    })),
                };
            }

            // Layer 5: 2-sample screen stability check when no settled OSC signal is present
            let stability_ms = env_ms("ORBIT_REX_STABILITY_MS", 250, 2000);
            if !has_settled_osc_status && !osc.saw_ready_signal && stability_ms > 0 {
                let first_norm = normalize_screen_for_stability(tail);
                tokio::time::sleep(Duration::from_millis(stability_ms)).await;
                if let Ok(out2) = run_rex_with_timeout(
                    &rex_bin,
                    server,
                    &[
                        "capture", "-s", block_id, "-b", block_id, "--trim", "--unwrap",
                    ],
                    rex_timeout,
                )
                .await
                    && out2.status.success()
                {
                    let capture2 = String::from_utf8_lossy(&out2.stdout).to_string();
                    let tail2 = tail_capture_lines(&capture2, REX_CAPTURE_TAIL_LINES);
                    let osc2 = parse_osc_prompt_state(tail2);
                    let draft2 = osc2.draft_non_empty || has_unsent_draft(tail2);
                    let busy2 = osc2.is_busy_or_blocked() || has_tui_busy_indicator(tail2);
                    let second_norm = normalize_screen_for_stability(tail2);
                    if draft2 || busy2 || second_norm != first_norm {
                        let streaming = second_norm != first_norm;
                        return ReadinessReport {
                            state: ReadinessState::Deferred,
                            detail: format!(
                                "draft_wait deferred rex injection on block {block_id} (pane_streaming={streaming}, draft_non_empty={draft2}, busy={busy2})"
                            ),
                            payload: Some(json!({
                                "block_id": block_id,
                                "server": server,
                                "pane_streaming": streaming,
                                "draft_non_empty": draft2,
                                "busy": busy2,
                                "program_status": program_status,
                                "input_mode": input_mode,
                                "process": proc_info,
                                "osc": osc2,
                            })),
                        };
                    }
                }
            }

            ReadinessReport {
                state: ReadinessState::Ready,
                detail: format!("rex block {block_id} ready for wake injection"),
                payload: Some(json!({
                    "block_id": block_id,
                    "server": server,
                    "program_status": program_status,
                    "input_mode": input_mode,
                    "process": proc_info,
                    "osc": osc,
                })),
            }
        })
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            let readiness = self.check_readiness(ctx).await;
            match readiness.state {
                ReadinessState::Ready => self.deliver_verified(ctx, readiness).await,
                ReadinessState::Deferred => DeliveryReceipt {
                    transport: TransportKind::RexBlock,
                    status: DeliveryStatus::DraftWaitDeferred,
                    detail: readiness.detail,
                    response_payload: readiness.payload,
                },
                ReadinessState::FailedClosed { reason } => DeliveryReceipt {
                    transport: TransportKind::RexBlock,
                    status: DeliveryStatus::FailedClosed {
                        reason,
                        detail: readiness.detail.clone(),
                    },
                    detail: readiness.detail,
                    response_payload: readiness.payload,
                },
            }
        })
    }

    fn deliver_verified<'a>(
        &'a self,
        ctx: &'a WakeContext,
        readiness: ReadinessReport,
    ) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            let Some(target) = ctx.session.handle.as_deref().and_then(parse_rex_handle) else {
                return DeliveryReceipt {
                    transport: TransportKind::RexBlock,
                    status: DeliveryStatus::FailedClosed {
                        reason: "rex_block_missing".to_string(),
                        detail: "rex_block seat has no valid block handle".to_string(),
                    },
                    detail: "missing rex block handle".to_string(),
                    response_payload: None,
                };
            };

            let cfg = TransportConfig::for_root(Some(&ctx.root));
            let rex_bin = resolve_rex_bin(Some(&cfg));
            let rex_timeout = Duration::from_secs_f64(ctx.timeout_secs.clamp(0.5, 15.0));
            let submit_delay_ms = env_ms("ORBIT_REX_SUBMIT_DELAY_MS", 150, 2000);
            let verify_delay_ms = env_ms("ORBIT_REX_VERIFY_DELAY_MS", 250, 2000);
            let server = target.server.as_deref();
            let block_id = target.block_id.as_str();

            let safe_prompt = truncate_single_line(&ctx.prompt_text, 280);
            // Pass `-s <block_id>` for session scoping and `--` before the literal text
            // so a leading `-` is never parsed as a flag.
            let send_literal = run_rex_with_timeout(
                &rex_bin,
                server,
                &["send", "-s", block_id, "-b", block_id, "--", &safe_prompt],
                rex_timeout,
            )
            .await;

            let send_enter = match send_literal {
                Ok(out) if out.status.success() => {
                    if submit_delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(submit_delay_ms)).await;
                    }
                    run_rex_with_timeout(
                        &rex_bin,
                        server,
                        &["send-key", "-s", block_id, "-b", block_id, "enter"],
                        rex_timeout,
                    )
                    .await
                }
                Ok(out) => {
                    return DeliveryReceipt {
                        transport: TransportKind::RexBlock,
                        status: DeliveryStatus::TransportError(format!(
                            "rex send literal failed: {}",
                            String::from_utf8_lossy(&out.stderr).trim()
                        )),
                        detail: "rex send literal failed".to_string(),
                        response_payload: None,
                    };
                }
                Err(e) => {
                    return DeliveryReceipt {
                        transport: TransportKind::RexBlock,
                        status: DeliveryStatus::TransportError(e.clone()),
                        detail: e,
                        response_payload: None,
                    };
                }
            };

            match send_enter {
                Ok(out) if out.status.success() => {}
                Ok(out) => {
                    return DeliveryReceipt {
                        transport: TransportKind::RexBlock,
                        status: DeliveryStatus::TransportError(format!(
                            "rex send-key enter failed: {}",
                            String::from_utf8_lossy(&out.stderr).trim()
                        )),
                        detail: "rex send-key enter failed".to_string(),
                        response_payload: None,
                    };
                }
                Err(e) => {
                    return DeliveryReceipt {
                        transport: TransportKind::RexBlock,
                        status: DeliveryStatus::TransportError(e.clone()),
                        detail: e,
                        response_payload: None,
                    };
                }
            }

            // Post-submit verification + single-retry Enter guard (never re-type prompt text!)
            let mut enter_retried = false;
            if verify_delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(verify_delay_ms)).await;
                let wake_prefix = format!("[Orbit wake task={}", ctx.task_id);
                if let Ok(after) = run_rex_with_timeout(
                    &rex_bin,
                    server,
                    &[
                        "capture", "-s", block_id, "-b", block_id, "--trim", "--unwrap",
                    ],
                    rex_timeout,
                )
                .await
                    && after.status.success()
                {
                    let after_text = String::from_utf8_lossy(&after.stdout);
                    let after_tail = tail_capture_lines(&after_text, REX_CAPTURE_TAIL_LINES);
                    if prompt_contains_unsent_text(after_tail, &wake_prefix) {
                        let _ = run_rex_with_timeout(
                            &rex_bin,
                            server,
                            &["send-key", "-s", block_id, "-b", block_id, "enter"],
                            rex_timeout,
                        )
                        .await;
                        enter_retried = true;
                    }
                }
            }

            let mut payload = readiness
                .payload
                .unwrap_or_else(|| json!({ "block_id": block_id, "server": server }));
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("enter_retried".to_string(), json!(enter_retried));
            }
            DeliveryReceipt {
                transport: TransportKind::RexBlock,
                status: DeliveryStatus::Delivered,
                detail: if enter_retried {
                    format!(
                        "rex block {block_id} verified clean draft_wait and injected wake prompt (retried Enter once)"
                    )
                } else {
                    format!(
                        "rex block {block_id} verified clean draft_wait and injected wake prompt"
                    )
                },
                response_payload: Some(payload),
            }
        })
    }

    fn watch_target(&self, seat: &SessionRecord, cfg: &TransportConfig) -> WatchTarget {
        let Some(target) = seat.handle.as_deref().and_then(parse_rex_handle) else {
            return WatchTarget::NotSupported {
                reason: "rex_block seat has no valid block handle (rebind via `orbit bind --transport rex_block`)".to_string(),
            };
        };
        let rex_bin = resolve_rex_bin(Some(cfg));
        let server = target.server.as_deref();
        let meta = query_rex_block_meta_sync(seat.handle.as_deref().unwrap_or(""), Some(&rex_bin));

        let mut prefix_args = Vec::new();
        if let Some(srv) = server {
            prefix_args.push("-S".to_string());
            prefix_args.push(srv.to_string());
        }

        if let Some(ref m) = meta
            && let (Some(sid), Some(wid)) = (m.session_id.as_deref(), m.window_id.as_deref())
            && let Some((client_id, app_label)) =
                find_connected_rex_app_client_sync(&rex_bin, server)
        {
            let mut args = prefix_args;
            args.extend([
                "-C".to_string(),
                client_id,
                "do".to_string(),
                "session.select".to_string(),
                format!("session_id={sid}"),
                format!("window_id={wid}"),
            ]);
            let block_label = m.label.as_deref().unwrap_or(&target.block_id);
            return WatchTarget::ExternalCommand {
                cmd: rex_bin,
                args,
                label: format!(
                    "Switch {app_label} app to {block_label} ({})",
                    target.block_id
                ),
            };
        }

        if let Some(ref m) = meta
            && let Some(sid) = m.session_id.as_deref()
        {
            let mut args = prefix_args;
            args.extend([
                "focus".to_string(),
                "-s".to_string(),
                sid.to_string(),
                target.block_id.clone(),
            ]);
            return WatchTarget::ExternalCommand {
                cmd: rex_bin,
                args,
                label: format!("Focus Rex block {} in session {sid}", target.block_id),
            };
        }

        let mut args = prefix_args;
        args.extend([
            "focus".to_string(),
            "-s".to_string(),
            target.block_id.clone(),
            target.block_id.clone(),
        ]);
        WatchTarget::ExternalCommand {
            cmd: rex_bin,
            args,
            label: format!("Focus Rex block {}", target.block_id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_rex_handles() {
        assert_eq!(
            parse_rex_handle("rex://block:01a2b3"),
            Some(RexBlockTarget {
                block_id: "block:01a2b3".to_string(),
                server: None,
            })
        );
        assert_eq!(
            parse_rex_handle("rex://block:01a2b3@devbox.ts.net"),
            Some(RexBlockTarget {
                block_id: "block:01a2b3".to_string(),
                server: Some("devbox.ts.net".to_string()),
            })
        );
        assert_eq!(
            parse_rex_handle("block:raw-id"),
            Some(RexBlockTarget {
                block_id: "block:raw-id".to_string(),
                server: None,
            })
        );
        assert_eq!(parse_rex_handle("   "), None);
        assert_eq!(parse_rex_handle("rex://"), None);
        assert_eq!(parse_rex_handle("rex://block:bad space"), None);

        assert_eq!(
            format_rex_handle("block:01a2", None),
            "rex://block:01a2".to_string()
        );
        assert_eq!(
            format_rex_handle("rex://block:01a2", Some("prod")),
            "rex://block:01a2@prod".to_string()
        );
    }

    #[test]
    fn tail_capture_lines_slices_bounded_suffix() {
        let big = (1..=200)
            .map(|n| format!("line-{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let tail = tail_capture_lines(&big, 5);
        assert_eq!(tail, "line-196\nline-197\nline-198\nline-199\nline-200");
        assert_eq!(tail_capture_lines("only-one\n", 10), "only-one\n");
    }

    #[test]
    fn program_status_owner_cross_check_filters_stale_pid() {
        let proc_info: RexProcessInfo = serde_json::from_value(json!({
            "last_exit": null,
            "child": { "pid": 100, "name": "login" },
            "foreground": { "pid": 200, "name": "node", "cwd": "/repo" },
            "ancestors": [{ "pid": 150, "name": "zsh" }]
        }))
        .unwrap();

        let live_busy = RexProgramStatusRecord {
            id: "task/1".to_string(),
            state: "working".to_string(),
            owner: Some(RexProgramStatusOwner {
                pid: Some(200),
                name: Some("node".to_string()),
            }),
            ..RexProgramStatusRecord::default()
        };
        assert!(find_busy_program_status(&[live_busy], Some(&proc_info)).is_some());

        let stale_busy = RexProgramStatusRecord {
            id: "task/old".to_string(),
            state: "working".to_string(),
            owner: Some(RexProgramStatusOwner {
                pid: Some(99999),
                name: Some("dead".to_string()),
            }),
            ..RexProgramStatusRecord::default()
        };
        assert!(find_busy_program_status(&[stale_busy], Some(&proc_info)).is_none());
    }

    #[test]
    fn deserializes_real_rex_client_and_session_envelopes() {
        let clients: RexClientListEnvelope = serde_json::from_value(json!({
            "clients": [
                {
                    "client_id": "client:01a2ab61-0b7d-7831-9831-ee1d1649919b",
                    "connection_state": "connected",
                    "info": { "kind": "app", "name": "Rex" }
                }
            ]
        }))
        .unwrap();
        assert_eq!(clients.clients.len(), 1);
        assert_eq!(
            clients.clients[0].client_id,
            "client:01a2ab61-0b7d-7831-9831-ee1d1649919b"
        );

        let sessions: RexSessionListEnvelope = serde_json::from_value(json!({
            "sessions": [
                {
                    "session_id": "session:01a244ae-8412-7274-b409-10b4979e6dbd",
                    "label": "orbit-tui"
                }
            ]
        }))
        .unwrap();
        assert_eq!(sessions.sessions.len(), 1);
        assert_eq!(
            sessions.sessions[0].session_id,
            "session:01a244ae-8412-7274-b409-10b4979e6dbd"
        );
    }
}
