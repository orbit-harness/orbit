//! Tier 2A: Herdr terminal workspace wake transport (`herdr_pane`).
//!
//! API boundary & empirically verified protocol contract are documented in
//! `crates/orbitd/src/transport/herdr/README.md` (baseline: Herdr `0.7.4`, `protocol: 16`).
//!
//! Core invariants:
//! - Read-only probes (`status --json`, `session list --json`) never auto-start a server.
//! - Multi-layer readiness gate:
//!   1. `pane get <pane_id>` + `pane process-info --pane <pane_id>`:
//!      - `pane_not_found` -> `FailedClosed` (`herdr_pane_unreachable`)
//!      - `scroll.offset_from_bottom > 0` -> `Deferred` (`herdr_scrolled_back=true`)
//!      - No foreground process & no `shell_pid` -> `FailedClosed` (`seat_offline`)
//!      - Declared agent harness back on bare shell -> `FailedClosed` (`seat_agent_exited`)
//!   2. Native Herdr `pane.agent_status` (`working` | `blocked` -> `Deferred`; `idle` | `done`
//!      marks settled while still running Layer 3 `draft_wait`).
//!   3. `pane read <pane_id> --source recent-unwrapped --lines 64 --format text` -> shared
//!      OSC + `draft_wait` + TUI busy heuristics.
//!   4. 2-sample screen stability check (`ORBIT_HERDR_STABILITY_MS`, default `250ms`) when no
//!      settled agent status or OSC signal is present (note: `pane.revision` does not increment
//!      on shell output in Herdr 0.7.4, so screen diff is authoritative).
//! - Reliable delivery: `pane send-text <pane_id> <safe_prompt>` (NO `--` separator — Herdr
//!   types `--` literally!), settle delay, `pane send-keys <pane_id> enter`, plus post-submit
//!   verification with at most ONE retry `enter`.

use std::time::Duration;

use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use serde::{Deserialize, Serialize};
use serde_json::json;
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

pub const HERDR_MIN_PROTOCOL: u32 = 16;
const HERDR_READ_LINES: &str = "64";

/// Parsed Herdr seat handle (`herdr://<pane_id>` or `herdr://<session>/<pane_id>`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HerdrPaneTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub pane_id: String,
}

/// Parse a Herdr seat handle (`herdr://w1:p1`, `herdr://demo/w1:p1`, or raw `w1:p1`).
pub fn parse_herdr_handle(raw: &str) -> Option<HerdrPaneTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let body = trimmed.strip_prefix("herdr://").unwrap_or(trimmed).trim();
    if body.is_empty() || body.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some((sess, pane)) = body.split_once('/') {
        let sess = sess.trim();
        let pane = pane.trim();
        if pane.is_empty() {
            return None;
        }
        let session = if sess.is_empty() || sess.eq_ignore_ascii_case("default") {
            None
        } else {
            Some(sess.to_string())
        };
        return Some(HerdrPaneTarget {
            session,
            pane_id: pane.to_string(),
        });
    }
    Some(HerdrPaneTarget {
        session: None,
        pane_id: body.to_string(),
    })
}

/// Format a canonical Orbit seat handle for Herdr (`herdr://[<session>/]<pane_id>`).
pub fn format_herdr_handle(pane_id: &str, session: Option<&str>) -> String {
    let clean_pane = pane_id
        .trim()
        .strip_prefix("herdr://")
        .unwrap_or(pane_id.trim());
    match session
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
    {
        Some(sess) => format!("herdr://{sess}/{clean_pane}"),
        None => format!("herdr://{clean_pane}"),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HerdrScrollInfo {
    #[serde(default)]
    pub offset_from_bottom: u64,
    #[serde(default)]
    pub max_offset_from_bottom: u64,
    #[serde(default)]
    pub viewport_rows: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HerdrPaneInfo {
    #[serde(default)]
    pub pane_id: String,
    #[serde(default)]
    pub terminal_id: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub display_agent: Option<String>,
    #[serde(default)]
    pub agent_status: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub foreground_cwd: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub scroll: Option<HerdrScrollInfo>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HerdrProcessEntry {
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub argv0: Option<String>,
    #[serde(default)]
    pub cmdline: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HerdrProcessInfo {
    #[serde(default)]
    pub pane_id: String,
    #[serde(default)]
    pub shell_pid: Option<u32>,
    #[serde(default)]
    pub foreground_process_group_id: Option<u32>,
    #[serde(default)]
    pub foreground_processes: Vec<HerdrProcessEntry>,
}

impl HerdrProcessInfo {
    pub fn primary_pid(&self) -> Option<u32> {
        self.foreground_processes
            .first()
            .map(|p| p.pid)
            .filter(|&pid| pid > 0)
            .or(self.shell_pid)
    }

    pub fn primary_cwd(&self) -> Option<String> {
        self.foreground_processes
            .iter()
            .find_map(|p| p.cwd.as_deref().filter(|s| !s.trim().is_empty()))
            .map(str::to_string)
    }

    pub fn foreground_commands(&self) -> Vec<&str> {
        self.foreground_processes
            .iter()
            .filter_map(|p| {
                let name = p.name.trim();
                if !name.is_empty() {
                    Some(name)
                } else {
                    p.argv0.as_deref().filter(|s| !s.trim().is_empty())
                }
            })
            .collect()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HerdrPaneMeta {
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_status: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct HerdrCliEnvelope<T> {
    #[serde(default)]
    result: Option<T>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct HerdrPaneGetResult {
    #[serde(default)]
    pane: Option<HerdrPaneInfo>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct HerdrPaneListResult {
    #[serde(default)]
    panes: Vec<HerdrPaneInfo>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct HerdrProcessInfoResult {
    #[serde(default)]
    process_info: Option<HerdrProcessInfo>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct HerdrStatusClient {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    protocol: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct HerdrStatusServer {
    #[serde(default)]
    running: bool,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    protocol: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct HerdrStatusResponse {
    #[serde(default)]
    client: Option<HerdrStatusClient>,
    #[serde(default)]
    server: Option<HerdrStatusServer>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct HerdrSessionEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    default: bool,
    #[serde(default)]
    running: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct HerdrSessionListResponse {
    #[serde(default)]
    sessions: Vec<HerdrSessionEntry>,
}

fn resolve_herdr_bin(cfg: Option<&TransportConfig>) -> String {
    if let Ok(env_bin) = std::env::var("ORBIT_HERDR_BIN")
        && !env_bin.trim().is_empty()
    {
        return env_bin;
    }
    if let Some(c) = cfg
        && let Some(bin) = c.herdr_bin.as_deref().filter(|s| !s.trim().is_empty())
    {
        return bin.to_string();
    }
    "herdr".to_string()
}

fn env_ms(var: &str, default_ms: u64, max_ms: u64) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default_ms)
        .min(max_ms)
}

fn build_herdr_args(session: Option<&str>, tail: &[&str]) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(sess) = session
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
    {
        args.push("--session".to_string());
        args.push(sess.to_string());
    }
    args.extend(tail.iter().map(|s| (*s).to_string()));
    args
}

async fn run_herdr_with_timeout(
    herdr_bin: &str,
    session: Option<&str>,
    tail: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let args = build_herdr_args(session, tail);
    let mut cmd = Command::new(herdr_bin);
    cmd.args(&args).kill_on_drop(true);
    match tokio::time::timeout(timeout, cmd.output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) => Err(format!("failed to run '{herdr_bin}': {e}")),
        Err(_) => Err(format!(
            "herdr {} timed out after {:.1}s",
            tail.first().copied().unwrap_or(""),
            timeout.as_secs_f64()
        )),
    }
}

fn run_herdr_sync(
    herdr_bin: &str,
    session: Option<&str>,
    tail: &[&str],
) -> Option<std::process::Output> {
    let args = build_herdr_args(session, tail);
    std::process::Command::new(herdr_bin)
        .args(&args)
        .output()
        .ok()
}

fn parse_pane_get(raw: &[u8]) -> Option<HerdrPaneInfo> {
    let env: HerdrCliEnvelope<HerdrPaneGetResult> = serde_json::from_slice(raw).ok()?;
    env.result?.pane
}

fn parse_pane_list(raw: &[u8]) -> Option<Vec<HerdrPaneInfo>> {
    let env: HerdrCliEnvelope<HerdrPaneListResult> = serde_json::from_slice(raw).ok()?;
    Some(env.result?.panes)
}

fn parse_process_info(raw: &[u8]) -> Option<HerdrProcessInfo> {
    let env: HerdrCliEnvelope<HerdrProcessInfoResult> = serde_json::from_slice(raw).ok()?;
    env.result?.process_info
}

/// Synchronous Herdr pane metadata query helper for CLI (`orbit bind` auto-detect & `orbit watch`).
pub fn query_herdr_pane_meta_sync(
    handle: &str,
    herdr_bin_override: Option<&str>,
) -> Option<HerdrPaneMeta> {
    let target = parse_herdr_handle(handle)?;
    let herdr_bin = herdr_bin_override
        .map(str::to_string)
        .or_else(|| {
            std::env::var("ORBIT_HERDR_BIN")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "herdr".to_string());

    let mut meta = HerdrPaneMeta {
        pane_id: target.pane_id.clone(),
        session: target.session.clone(),
        ..HerdrPaneMeta::default()
    };
    let mut found = false;

    if let Some(out) = run_herdr_sync(
        &herdr_bin,
        target.session.as_deref(),
        &["pane", "get", &target.pane_id],
    ) && out.status.success()
        && let Some(pane) = parse_pane_get(&out.stdout)
    {
        found = true;
        meta.workspace_id = pane.workspace_id;
        meta.tab_id = pane.tab_id;
        meta.cwd = pane.foreground_cwd.or(pane.cwd);
        meta.agent = pane.agent.or(pane.display_agent);
        meta.agent_status = pane.agent_status;
    }

    if let Some(out) = run_herdr_sync(
        &herdr_bin,
        target.session.as_deref(),
        &["pane", "process-info", "--pane", &target.pane_id],
    ) && out.status.success()
        && let Some(proc_info) = parse_process_info(&out.stdout)
    {
        found = true;
        meta.pid = proc_info.primary_pid();
        if meta.cwd.is_none() {
            meta.cwd = proc_info.primary_cwd();
        }
    }

    found.then_some(meta)
}

/// Tier 2A: Herdr terminal workspace wake transport (`herdr_pane`).
pub struct HerdrPaneTransport;

impl WakeTransport for HerdrPaneTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::HerdrPane
    }

    fn probe<'a>(&'a self, cfg: &'a TransportConfig) -> BoxFuture<'a, BackendProbe> {
        Box::pin(async move {
            let herdr_bin = resolve_herdr_bin(Some(cfg));
            let timeout = Duration::from_secs(2);
            let inside_herdr = std::env::var("HERDR_PANE_ID")
                .ok()
                .is_some_and(|v| !v.trim().is_empty());
            let current_session = std::env::var("HERDR_SESSION")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());

            let status = match run_herdr_with_timeout(
                &herdr_bin,
                current_session.as_deref(),
                &["status", "--json"],
                timeout,
            )
            .await
            {
                Ok(out) if out.status.success() => {
                    serde_json::from_slice::<HerdrStatusResponse>(&out.stdout).ok()
                }
                Ok(out) => {
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    return BackendProbe {
                        transport: TransportKind::HerdrPane,
                        seat_model: SeatModel::InteractiveTerminal,
                        available: false,
                        version: None,
                        detail: if err.is_empty() {
                            "Interactive Terminal seat — herdr status returned error".to_string()
                        } else {
                            format!("Interactive Terminal seat — herdr status error ({err})")
                        },
                    };
                }
                Err(e) => {
                    return BackendProbe {
                        transport: TransportKind::HerdrPane,
                        seat_model: SeatModel::InteractiveTerminal,
                        available: false,
                        version: None,
                        detail: e,
                    };
                }
            };

            let sessions =
                run_herdr_with_timeout(&herdr_bin, None, &["session", "list", "--json"], timeout)
                    .await
                    .ok()
                    .filter(|o| o.status.success())
                    .and_then(|o| {
                        serde_json::from_slice::<HerdrSessionListResponse>(&o.stdout).ok()
                    })
                    .map(|r| r.sessions)
                    .unwrap_or_default();

            let running_sessions: Vec<&HerdrSessionEntry> =
                sessions.iter().filter(|s| s.running).collect();
            let default_running = status
                .as_ref()
                .and_then(|s| s.server.as_ref())
                .is_some_and(|srv| srv.running);
            let any_running = default_running || !running_sessions.is_empty();

            let cli_ver = status
                .as_ref()
                .and_then(|s| s.client.as_ref())
                .and_then(|c| c.version.as_deref())
                .or_else(|| {
                    status
                        .as_ref()
                        .and_then(|s| s.server.as_ref())
                        .and_then(|srv| srv.version.as_deref())
                });
            let proto = status
                .as_ref()
                .and_then(|s| s.server.as_ref())
                .and_then(|srv| srv.protocol)
                .or_else(|| {
                    status
                        .as_ref()
                        .and_then(|s| s.client.as_ref())
                        .and_then(|c| c.protocol)
                });
            let version = cli_ver.map(|v| match proto {
                Some(p) => format!("herdr {v} (protocol {p})"),
                None => format!("herdr {v}"),
            });

            let proto_ok = proto.is_none_or(|p| p >= HERDR_MIN_PROTOCOL);
            let detail = if !any_running {
                "Interactive Terminal seat — Herdr CLI installed, no running session".to_string()
            } else if !proto_ok {
                format!(
                    "Interactive Terminal seat — Herdr server running (protocol {} < recommended {HERDR_MIN_PROTOCOL})",
                    proto.unwrap_or(0)
                )
            } else if inside_herdr {
                format!(
                    "Interactive Terminal seat — active inside Herdr session ({} running)",
                    running_sessions.len().max(1)
                )
            } else {
                format!(
                    "Interactive Terminal seat — Herdr server live ({} running session(s))",
                    running_sessions.len().max(1)
                )
            };

            BackendProbe {
                transport: TransportKind::HerdrPane,
                seat_model: SeatModel::InteractiveTerminal,
                available: any_running,
                version,
                detail,
            }
        })
    }

    fn discover_seats<'a>(&'a self, cfg: &'a TransportConfig) -> BoxFuture<'a, Vec<SeatCandidate>> {
        Box::pin(async move {
            let herdr_bin = resolve_herdr_bin(Some(cfg));
            let timeout = Duration::from_secs(2);
            let current_pane = std::env::var("HERDR_PANE_ID")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            let current_session = std::env::var("HERDR_SESSION")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("default"));

            let Ok(sess_out) =
                run_herdr_with_timeout(&herdr_bin, None, &["session", "list", "--json"], timeout)
                    .await
            else {
                return Vec::new();
            };
            if !sess_out.status.success() {
                return Vec::new();
            }
            let Ok(sess_list) =
                serde_json::from_slice::<HerdrSessionListResponse>(&sess_out.stdout)
            else {
                return Vec::new();
            };

            let mut candidates = Vec::new();
            for sess in sess_list.sessions.into_iter().filter(|s| s.running) {
                let sess_opt = if sess.default || sess.name.eq_ignore_ascii_case("default") {
                    None
                } else {
                    Some(sess.name.as_str())
                };
                let Ok(list_out) =
                    run_herdr_with_timeout(&herdr_bin, sess_opt, &["pane", "list"], timeout).await
                else {
                    continue;
                };
                if !list_out.status.success() {
                    continue;
                }
                let Some(panes) = parse_pane_list(&list_out.stdout) else {
                    continue;
                };

                let sess_label = sess_opt.unwrap_or("default");
                for pane in panes {
                    if pane.pane_id.trim().is_empty() {
                        continue;
                    }
                    let mut pid = None;
                    let mut cwd = pane.foreground_cwd.clone().or_else(|| pane.cwd.clone());
                    let mut cmd_tag = pane
                        .agent
                        .clone()
                        .or_else(|| pane.display_agent.clone())
                        .unwrap_or_else(|| "terminal".to_string());

                    if let Ok(proc_out) = run_herdr_with_timeout(
                        &herdr_bin,
                        sess_opt,
                        &["pane", "process-info", "--pane", &pane.pane_id],
                        timeout,
                    )
                    .await
                        && proc_out.status.success()
                        && let Some(proc_info) = parse_process_info(&proc_out.stdout)
                    {
                        pid = proc_info.primary_pid();
                        if cwd.is_none() {
                            cwd = proc_info.primary_cwd();
                        }
                        if cmd_tag == "terminal"
                            && let Some(first_cmd) = proc_info.foreground_commands().first()
                        {
                            cmd_tag = (*first_cmd).to_string();
                        }
                    }

                    let is_current = current_pane.as_deref() == Some(pane.pane_id.as_str())
                        && current_session.as_deref() == sess_opt;
                    let pane_label = pane
                        .label
                        .as_deref()
                        .or(pane.title.as_deref())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&pane.pane_id);
                    candidates.push(SeatCandidate {
                        transport: TransportKind::HerdrPane,
                        handle: format_herdr_handle(&pane.pane_id, sess_opt),
                        pid,
                        cwd,
                        label: format!("{sess_label} / {pane_label} ({}, {cmd_tag})", pane.pane_id),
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
                        reason: "herdr_pane_missing".to_string(),
                    },
                    detail: "herdr_pane seat has no pane handle (e.g. herdr://w1:p1)".to_string(),
                    payload: None,
                };
            };
            let Some(target) = parse_herdr_handle(raw_handle) else {
                return ReadinessReport {
                    state: ReadinessState::FailedClosed {
                        reason: "herdr_pane_missing".to_string(),
                    },
                    detail: format!("invalid herdr_pane handle '{raw_handle}'"),
                    payload: None,
                };
            };

            let cfg = TransportConfig::for_root(Some(&ctx.root));
            let herdr_bin = resolve_herdr_bin(Some(&cfg));
            let herdr_timeout = Duration::from_secs_f64(ctx.timeout_secs.clamp(0.5, 15.0));
            let session = target.session.as_deref();
            let pane_id = target.pane_id.as_str();

            // Layer 1A: `pane get <pane_id>` (pane existence, scrollback guard, native agent_status)
            let get_out = match run_herdr_with_timeout(
                &herdr_bin,
                session,
                &["pane", "get", pane_id],
                herdr_timeout,
            )
            .await
            {
                Ok(out) => out,
                Err(e) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "herdr_unavailable".to_string(),
                        },
                        detail: e,
                        payload: Some(json!({ "pane_id": pane_id, "session": session })),
                    };
                }
            };
            if !get_out.status.success() {
                return ReadinessReport {
                    state: ReadinessState::FailedClosed {
                        reason: "herdr_pane_unreachable".to_string(),
                    },
                    detail: format!(
                        "herdr pane get failed for {pane_id}: {}",
                        String::from_utf8_lossy(&get_out.stderr).trim()
                    ),
                    payload: Some(json!({ "pane_id": pane_id, "session": session })),
                };
            }
            let Some(pane_info) = parse_pane_get(&get_out.stdout) else {
                return ReadinessReport {
                    state: ReadinessState::FailedClosed {
                        reason: "herdr_protocol_error".to_string(),
                    },
                    detail: format!("invalid JSON from herdr pane get for {pane_id}"),
                    payload: Some(json!({ "pane_id": pane_id, "session": session })),
                };
            };

            if pane_info
                .scroll
                .as_ref()
                .is_some_and(|s| s.offset_from_bottom > 0)
            {
                return ReadinessReport {
                    state: ReadinessState::Deferred,
                    detail: format!(
                        "draft_wait deferred herdr injection on pane {pane_id} (herdr_scrolled_back=true)"
                    ),
                    payload: Some(json!({
                        "pane_id": pane_id,
                        "session": session,
                        "herdr_scrolled_back": true,
                        "pane": pane_info,
                    })),
                };
            }

            // Layer 1B: `pane process-info --pane <pane_id>` (offline & bare-shell guard)
            let mut proc_info: Option<HerdrProcessInfo> = None;
            if let Ok(proc_out) = run_herdr_with_timeout(
                &herdr_bin,
                session,
                &["pane", "process-info", "--pane", pane_id],
                herdr_timeout,
            )
            .await
                && proc_out.status.success()
                && let Some(pi) = parse_process_info(&proc_out.stdout)
            {
                if pi.foreground_processes.is_empty() && pi.shell_pid.is_none() {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "seat_offline".to_string(),
                        },
                        detail: format!(
                            "herdr pane {pane_id} has no live shell or foreground process; restart or rebind seat"
                        ),
                        payload: Some(json!({
                            "pane_id": pane_id,
                            "session": session,
                            "pane": pane_info,
                            "process_info": pi,
                        })),
                    };
                }
                let fg_cmds = pi.foreground_commands();
                if is_known_agent_harness(ctx.session.harness.as_deref())
                    && !fg_cmds.is_empty()
                    && fg_cmds.iter().all(|c| is_bare_shell_command(c))
                {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "seat_agent_exited".to_string(),
                        },
                        detail: format!(
                            "herdr pane {pane_id} returned to bare shell '{}' (expected harness '{}'); refusing to inject wake prompt into shell",
                            fg_cmds[0],
                            ctx.session.harness.as_deref().unwrap_or("agent")
                        ),
                        payload: Some(json!({
                            "pane_id": pane_id,
                            "session": session,
                            "pane": pane_info,
                            "process_info": pi,
                        })),
                    };
                }
                proc_info = Some(pi);
            }

            // Layer 2: Native Herdr agent_status (`working` / `blocked` -> defer; `idle` / `done` -> settled)
            let agent_status_norm = pane_info
                .agent_status
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();
            if matches!(agent_status_norm.as_str(), "working" | "blocked") {
                return ReadinessReport {
                    state: ReadinessState::Deferred,
                    detail: format!(
                        "draft_wait deferred herdr injection on pane {pane_id} (herdr_agent_status_busy=true, agent={}, status={agent_status_norm})",
                        pane_info.agent.as_deref().unwrap_or("unknown")
                    ),
                    payload: Some(json!({
                        "pane_id": pane_id,
                        "session": session,
                        "herdr_agent_status_busy": true,
                        "pane": pane_info,
                        "process_info": proc_info,
                    })),
                };
            }
            let has_settled_agent_status = matches!(agent_status_norm.as_str(), "idle" | "done");

            // Layer 3: Screen read (`recent-unwrapped --lines 64 --format text`) + draft_wait / busy heuristics
            let read_text = match run_herdr_with_timeout(
                &herdr_bin,
                session,
                &[
                    "pane",
                    "read",
                    pane_id,
                    "--source",
                    "recent-unwrapped",
                    "--lines",
                    HERDR_READ_LINES,
                    "--format",
                    "text",
                ],
                herdr_timeout,
            )
            .await
            {
                Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).to_string(),
                Ok(out) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "herdr_pane_unreachable".to_string(),
                        },
                        detail: format!(
                            "herdr pane read failed for {pane_id}: {}",
                            String::from_utf8_lossy(&out.stderr).trim()
                        ),
                        payload: Some(json!({ "pane_id": pane_id, "session": session })),
                    };
                }
                Err(e) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "herdr_unavailable".to_string(),
                        },
                        detail: e,
                        payload: Some(json!({ "pane_id": pane_id, "session": session })),
                    };
                }
            };

            let osc = parse_osc_prompt_state(&read_text);
            let draft_detected = osc.draft_non_empty || has_unsent_draft(&read_text);
            let busy_detected = osc.is_busy_or_blocked() || has_tui_busy_indicator(&read_text);
            if draft_detected || busy_detected {
                return ReadinessReport {
                    state: ReadinessState::Deferred,
                    detail: format!(
                        "draft_wait deferred herdr injection on pane {pane_id} (draft_non_empty={draft_detected}, busy={busy_detected})"
                    ),
                    payload: Some(json!({
                        "pane_id": pane_id,
                        "session": session,
                        "draft_non_empty": draft_detected,
                        "busy": busy_detected,
                        "pane": pane_info,
                        "process_info": proc_info,
                        "osc": osc,
                    })),
                };
            }

            // Layer 4: 2-sample screen stability check when no settled agent_status / OSC signal
            let stability_ms = env_ms("ORBIT_HERDR_STABILITY_MS", 250, 2000);
            if !has_settled_agent_status && !osc.saw_ready_signal && stability_ms > 0 {
                let first_norm = normalize_screen_for_stability(&read_text);
                tokio::time::sleep(Duration::from_millis(stability_ms)).await;
                if let Ok(out2) = run_herdr_with_timeout(
                    &herdr_bin,
                    session,
                    &[
                        "pane",
                        "read",
                        pane_id,
                        "--source",
                        "recent-unwrapped",
                        "--lines",
                        HERDR_READ_LINES,
                        "--format",
                        "text",
                    ],
                    herdr_timeout,
                )
                .await
                    && out2.status.success()
                {
                    let read2 = String::from_utf8_lossy(&out2.stdout).to_string();
                    let osc2 = parse_osc_prompt_state(&read2);
                    let draft2 = osc2.draft_non_empty || has_unsent_draft(&read2);
                    let busy2 = osc2.is_busy_or_blocked() || has_tui_busy_indicator(&read2);
                    let second_norm = normalize_screen_for_stability(&read2);
                    if draft2 || busy2 || second_norm != first_norm {
                        let streaming = second_norm != first_norm;
                        return ReadinessReport {
                            state: ReadinessState::Deferred,
                            detail: format!(
                                "draft_wait deferred herdr injection on pane {pane_id} (pane_streaming={streaming}, draft_non_empty={draft2}, busy={busy2})"
                            ),
                            payload: Some(json!({
                                "pane_id": pane_id,
                                "session": session,
                                "pane_streaming": streaming,
                                "draft_non_empty": draft2,
                                "busy": busy2,
                                "pane": pane_info,
                                "process_info": proc_info,
                                "osc": osc2,
                            })),
                        };
                    }
                }
            }

            ReadinessReport {
                state: ReadinessState::Ready,
                detail: format!("herdr pane {pane_id} ready for wake injection"),
                payload: Some(json!({
                    "pane_id": pane_id,
                    "session": session,
                    "pane": pane_info,
                    "process_info": proc_info,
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
                    transport: TransportKind::HerdrPane,
                    status: DeliveryStatus::DraftWaitDeferred,
                    detail: readiness.detail,
                    response_payload: readiness.payload,
                },
                ReadinessState::FailedClosed { reason } => DeliveryReceipt {
                    transport: TransportKind::HerdrPane,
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
            let Some(target) = ctx.session.handle.as_deref().and_then(parse_herdr_handle) else {
                return DeliveryReceipt {
                    transport: TransportKind::HerdrPane,
                    status: DeliveryStatus::FailedClosed {
                        reason: "herdr_pane_missing".to_string(),
                        detail: "herdr_pane seat has no valid pane handle".to_string(),
                    },
                    detail: "missing herdr pane handle".to_string(),
                    response_payload: None,
                };
            };

            let cfg = TransportConfig::for_root(Some(&ctx.root));
            let herdr_bin = resolve_herdr_bin(Some(&cfg));
            let herdr_timeout = Duration::from_secs_f64(ctx.timeout_secs.clamp(0.5, 15.0));
            let submit_delay_ms = env_ms("ORBIT_HERDR_SUBMIT_DELAY_MS", 150, 2000);
            let verify_delay_ms = env_ms("ORBIT_HERDR_VERIFY_DELAY_MS", 250, 2000);
            let session = target.session.as_deref();
            let pane_id = target.pane_id.as_str();

            let safe_prompt = truncate_single_line(&ctx.prompt_text, 280);
            // IMPORTANT: Do NOT pass `--` before `<text>` — Herdr 0.7.4 types `--` literally!
            let send_literal = run_herdr_with_timeout(
                &herdr_bin,
                session,
                &["pane", "send-text", pane_id, &safe_prompt],
                herdr_timeout,
            )
            .await;

            let send_enter = match send_literal {
                Ok(out) if out.status.success() => {
                    if submit_delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(submit_delay_ms)).await;
                    }
                    run_herdr_with_timeout(
                        &herdr_bin,
                        session,
                        &["pane", "send-keys", pane_id, "enter"],
                        herdr_timeout,
                    )
                    .await
                }
                Ok(out) => {
                    return DeliveryReceipt {
                        transport: TransportKind::HerdrPane,
                        status: DeliveryStatus::TransportError(format!(
                            "herdr pane send-text failed: {}",
                            String::from_utf8_lossy(&out.stderr).trim()
                        )),
                        detail: "herdr pane send-text failed".to_string(),
                        response_payload: None,
                    };
                }
                Err(e) => {
                    return DeliveryReceipt {
                        transport: TransportKind::HerdrPane,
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
                        transport: TransportKind::HerdrPane,
                        status: DeliveryStatus::TransportError(format!(
                            "herdr pane send-keys enter failed: {}",
                            String::from_utf8_lossy(&out.stderr).trim()
                        )),
                        detail: "herdr pane send-keys enter failed".to_string(),
                        response_payload: None,
                    };
                }
                Err(e) => {
                    return DeliveryReceipt {
                        transport: TransportKind::HerdrPane,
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
                if let Ok(after) = run_herdr_with_timeout(
                    &herdr_bin,
                    session,
                    &[
                        "pane",
                        "read",
                        pane_id,
                        "--source",
                        "recent-unwrapped",
                        "--lines",
                        HERDR_READ_LINES,
                        "--format",
                        "text",
                    ],
                    herdr_timeout,
                )
                .await
                    && after.status.success()
                {
                    let after_text = String::from_utf8_lossy(&after.stdout);
                    if prompt_contains_unsent_text(&after_text, &wake_prefix) {
                        let _ = run_herdr_with_timeout(
                            &herdr_bin,
                            session,
                            &["pane", "send-keys", pane_id, "enter"],
                            herdr_timeout,
                        )
                        .await;
                        enter_retried = true;
                    }
                }
            }

            let mut payload = readiness
                .payload
                .unwrap_or_else(|| json!({ "pane_id": pane_id, "session": session }));
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("enter_retried".to_string(), json!(enter_retried));
            }
            DeliveryReceipt {
                transport: TransportKind::HerdrPane,
                status: DeliveryStatus::Delivered,
                detail: if enter_retried {
                    format!(
                        "herdr pane {pane_id} verified clean draft_wait and injected wake prompt (retried Enter once)"
                    )
                } else {
                    format!(
                        "herdr pane {pane_id} verified clean draft_wait and injected wake prompt"
                    )
                },
                response_payload: Some(payload),
            }
        })
    }

    fn watch_target(&self, seat: &SessionRecord, cfg: &TransportConfig) -> WatchTarget {
        let Some(target) = seat.handle.as_deref().and_then(parse_herdr_handle) else {
            return WatchTarget::NotSupported {
                reason: "herdr_pane seat has no valid pane handle (rebind via `orbit bind --transport herdr_pane`)".to_string(),
            };
        };
        let herdr_bin = resolve_herdr_bin(Some(cfg));
        let inside_herdr = std::env::var("HERDR_ENV")
            .ok()
            .is_some_and(|v| v.trim() == "1");
        let current_session = std::env::var("HERDR_SESSION")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("default"));
        let same_session = inside_herdr && current_session == target.session;

        if same_session
            && let Some(meta) =
                query_herdr_pane_meta_sync(seat.handle.as_deref().unwrap_or(""), Some(&herdr_bin))
            && let Some(tab_id) = meta.tab_id
        {
            let args = build_herdr_args(target.session.as_deref(), &["tab", "focus", &tab_id]);
            return WatchTarget::ExternalCommand {
                cmd: herdr_bin,
                args,
                label: format!("Focus Herdr tab {tab_id} ({})", target.pane_id),
            };
        }

        if let Some(sess) = target.session.as_deref() {
            return WatchTarget::ExternalCommand {
                cmd: herdr_bin,
                args: vec![
                    "session".to_string(),
                    "attach".to_string(),
                    sess.to_string(),
                ],
                label: format!("Attach Herdr session '{sess}' ({})", target.pane_id),
            };
        }

        WatchTarget::ExternalCommand {
            cmd: herdr_bin,
            args: Vec::new(),
            label: format!("Attach default Herdr session ({})", target.pane_id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_herdr_handles() {
        assert_eq!(
            parse_herdr_handle("herdr://w1:p1"),
            Some(HerdrPaneTarget {
                session: None,
                pane_id: "w1:p1".to_string(),
            })
        );
        assert_eq!(
            parse_herdr_handle("herdr://demo/w1:p2"),
            Some(HerdrPaneTarget {
                session: Some("demo".to_string()),
                pane_id: "w1:p2".to_string(),
            })
        );
        assert_eq!(
            parse_herdr_handle("herdr://default/w1:p1"),
            Some(HerdrPaneTarget {
                session: None,
                pane_id: "w1:p1".to_string(),
            })
        );
        assert_eq!(
            parse_herdr_handle("w2:p3"),
            Some(HerdrPaneTarget {
                session: None,
                pane_id: "w2:p3".to_string(),
            })
        );
        assert_eq!(parse_herdr_handle(""), None);
        assert_eq!(parse_herdr_handle("herdr://"), None);
        assert_eq!(parse_herdr_handle("herdr://demo/"), None);

        assert_eq!(format_herdr_handle("w1:p1", None), "herdr://w1:p1");
        assert_eq!(
            format_herdr_handle("w1:p1", Some("default")),
            "herdr://w1:p1"
        );
        assert_eq!(
            format_herdr_handle("w1:p1", Some("demo")),
            "herdr://demo/w1:p1"
        );
    }

    #[test]
    fn deserializes_real_herdr_cli_envelopes() {
        let pane_raw = br#"{"id":"cli:pane:get","result":{"pane":{"agent":"pi","agent_status":"working","cwd":"/tmp","focused":true,"foreground_cwd":"/tmp","pane_id":"w1:p1","revision":0,"scroll":{"max_offset_from_bottom":10,"offset_from_bottom":3,"viewport_rows":24},"tab_id":"w1:t1","terminal_id":"term_abc","workspace_id":"w1"},"type":"pane_info"}}"#;
        let pane = parse_pane_get(pane_raw).expect("valid pane get");
        assert_eq!(pane.pane_id, "w1:p1");
        assert_eq!(pane.agent.as_deref(), Some("pi"));
        assert_eq!(pane.agent_status.as_deref(), Some("working"));
        assert_eq!(pane.scroll.as_ref().map(|s| s.offset_from_bottom), Some(3));

        let proc_raw = br#"{"id":"cli:pane:process_info","result":{"process_info":{"foreground_process_group_id":88078,"foreground_processes":[{"argv":["-zsh"],"argv0":"zsh","cmdline":"-zsh","cwd":"/tmp","name":"zsh","pid":88078}],"pane_id":"w1:p1","shell_pid":88078},"type":"pane_process_info"}}"#;
        let pi = parse_process_info(proc_raw).expect("valid process info");
        assert_eq!(pi.primary_pid(), Some(88078));
        assert_eq!(pi.primary_cwd().as_deref(), Some("/tmp"));
        assert_eq!(pi.foreground_commands(), vec!["zsh"]);
    }
}
