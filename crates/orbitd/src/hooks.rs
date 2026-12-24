//! Trust-gated transition hooks (`.orbit/hooks/<event>`) and built-in notification
//! webhook payload formatters (`Bark`, `ntfy`, `Feishu`, `Telegram`).

use std::path::Path;
use std::time::Duration;

use orbit_core::OrbitError;
use orbit_core::root::safe_relative_path;
use orbit_core::v5::policy::require_trusted_for_automation;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum HookEvent {
    OnHandoff,
    OnBlocked,
    OnCard,
    OnDone,
    OnWake,
}

impl HookEvent {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OnHandoff => "on-handoff",
            Self::OnBlocked => "on-blocked",
            Self::OnCard => "on-card",
            Self::OnDone => "on-done",
            Self::OnWake => "on-wake",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NotificationProvider {
    Bark,
    Ntfy,
    Feishu,
    Telegram,
}

impl NotificationProvider {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Bark => "bark",
            Self::Ntfy => "ntfy",
            Self::Feishu => "feishu",
            Self::Telegram => "telegram",
        }
    }
}

/// Build provider-specific webhook JSON payloads for Orbit transition alerts.
pub fn build_notification_payload(
    provider: NotificationProvider,
    title: &str,
    body: &str,
    task_id: &str,
    event: HookEvent,
    topic_or_chat: Option<&str>,
) -> Value {
    match provider {
        NotificationProvider::Bark => json!({
            "title": title,
            "body": body,
            "group": format!("orbit:{task_id}"),
            "sound": "minuet",
            "event": event.as_str(),
        }),
        NotificationProvider::Ntfy => json!({
            "topic": topic_or_chat.unwrap_or("orbit-alerts"),
            "title": title,
            "message": body,
            "tags": ["orbit", task_id, event.as_str()],
        }),
        NotificationProvider::Feishu => json!({
            "msg_type": "text",
            "content": {
                "text": format!("[Orbit/{task_id}] {title}\n{body} ({})", event.as_str()),
            }
        }),
        NotificationProvider::Telegram => {
            let mut obj = serde_json::Map::new();
            if let Some(chat_id) = topic_or_chat {
                obj.insert("chat_id".to_string(), json!(chat_id));
            }
            obj.insert(
                "text".to_string(),
                json!(format!("[Orbit/{task_id}] {title}\n{body}")),
            );
            obj.insert("parse_mode".to_string(), json!("Markdown"));
            Value::Object(obj)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookExecution {
    pub hook_path: String,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookRunReport {
    pub event: String,
    pub skipped_untrusted: bool,
    pub executed: Vec<HookExecution>,
}

/// Execute matching `.orbit/hooks/<event>` script ONLY when `root` is explicitly trusted
/// in `~/.config/orbit/trust.json` (`ORBIT_TRUST_FILE` override supported).
pub async fn run_transition_hooks(
    root: &Path,
    event: HookEvent,
    task_id: &str,
    payload: &Value,
    explicit_trust_file: Option<&Path>,
    timeout_secs: f64,
) -> Result<HookRunReport, OrbitError> {
    if require_trusted_for_automation(root, explicit_trust_file).is_err() {
        return Ok(HookRunReport {
            event: event.as_str().to_string(),
            skipped_untrusted: true,
            executed: Vec::new(),
        });
    }

    let candidates = [
        format!(".orbit/hooks/{}", event.as_str()),
        format!(".orbit/hooks/{}.sh", event.as_str()),
    ];
    let mut executed = Vec::new();
    let payload_bytes = serde_json::to_vec(payload)
        .map_err(|e| OrbitError::invalid(format!("serialize hook payload: {e}")))?;
    let dur = Duration::from_secs_f64(timeout_secs.clamp(0.5, 60.0));

    for rel in candidates {
        let path = match safe_relative_path(root, &rel, false) {
            Ok(p) if p.is_file() => p,
            _ => continue,
        };

        let mut cmd = if rel.ends_with(".sh") {
            let mut c = Command::new("sh");
            c.arg(&path);
            c
        } else {
            Command::new(&path)
        };
        cmd.current_dir(root)
            .env("ORBIT_EVENT", event.as_str())
            .env("ORBIT_TASK_ID", task_id)
            .env("ORBIT_ROOT", root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                executed.push(HookExecution {
                    hook_path: rel,
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: format!("spawn hook failed: {e}"),
                    timed_out: false,
                });
                continue;
            }
        };

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&payload_bytes).await;
            let _ = stdin.shutdown().await;
        }

        match tokio::time::timeout(dur, child.wait_with_output()).await {
            Ok(Ok(output)) => {
                executed.push(HookExecution {
                    hook_path: rel,
                    exit_code: output.status.code().unwrap_or(-1),
                    stdout: String::from_utf8_lossy(&output.stdout).trim().to_string(),
                    stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
                    timed_out: false,
                });
            }
            Ok(Err(e)) => {
                executed.push(HookExecution {
                    hook_path: rel,
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: format!("hook wait error: {e}"),
                    timed_out: false,
                });
            }
            Err(_) => {
                executed.push(HookExecution {
                    hook_path: rel,
                    exit_code: 124,
                    stdout: String::new(),
                    stderr: format!("hook timed out after {:.1}s", dur.as_secs_f64()),
                    timed_out: true,
                });
            }
        }
    }

    Ok(HookRunReport {
        event: event.as_str().to_string(),
        skipped_untrusted: false,
        executed,
    })
}
