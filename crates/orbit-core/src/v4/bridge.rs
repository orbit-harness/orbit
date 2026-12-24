use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Map, Value};

use crate::OrbitError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffRequest {
    pub task: String,
    pub by: String,
    pub msg: String,
    pub state: Option<String>,
    pub stage: Option<String>,
    pub next: Option<String>,
    pub blocker: Option<String>,
    pub expected: Option<String>,
    pub op_id: Option<String>,
    pub decisions: Vec<String>,
    pub print_prompt: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecideRequest {
    pub task: String,
    pub by: String,
    pub msg: String,
    pub kind: Option<String>,
    pub expected: Option<String>,
    pub op_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseRequest {
    pub task: String,
    pub session: String,
    pub claim: String,
}

/// Thin CAS-safe bridge delegating v4 Markdown mutations to `coord.py`
/// following `orbit/PROTOCOL.md` §2.1 discovery priority and preserving
/// exact exit codes `0 / 2 / 3 / 4`.
#[derive(Debug, Clone)]
pub struct CoordBridge {
    pub root: PathBuf,
    pub timeout_secs: f64,
    pub bundled_repo_dir: Option<PathBuf>,
}

impl CoordBridge {
    pub fn new(root: PathBuf, timeout_secs: f64) -> Self {
        let bundled_repo_dir = std::env::var("ORBIT_REPO_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        Self {
            root,
            timeout_secs,
            bundled_repo_dir,
        }
    }

    /// Resolve `coord.py` in strict `orbit/PROTOCOL.md` §2.1 order:
    /// 1. `ORBIT_COORD_SCRIPT`
    /// 2. `<root>/.orbit/tools/coord.py`
    /// 3. `<orbit_repo>/orbit/tools/coord.py` (or `<root>/orbit/tools/coord.py` in the Orbit checkout itself)
    pub fn discover_script(&self) -> Result<PathBuf, OrbitError> {
        if let Ok(explicit) = std::env::var("ORBIT_COORD_SCRIPT") {
            let trimmed = explicit.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if p.is_file() {
                    return Ok(p);
                }
                return Err(OrbitError::invalid(format!(
                    "ORBIT_COORD_SCRIPT does not exist: {trimmed}"
                )));
            }
        }
        let local = self.root.join(".orbit/tools/coord.py");
        if local.is_file() {
            return Ok(local);
        }
        if let Some(ref repo_dir) = self.bundled_repo_dir {
            let bundled = repo_dir.join("orbit/tools/coord.py");
            if bundled.is_file() {
                return Ok(bundled);
            }
        }
        let in_repo = self.root.join("orbit/tools/coord.py");
        if in_repo.is_file() {
            return Ok(in_repo);
        }
        Err(OrbitError::invalid(
            "coord.py not found (checked ORBIT_COORD_SCRIPT, .orbit/tools/coord.py, orbit/tools/coord.py)",
        ))
    }

    pub fn handoff(&self, req: &HandoffRequest) -> Result<Value, OrbitError> {
        let mut args = vec![
            "handoff".to_string(),
            "--task".to_string(),
            req.task.clone(),
            "--by".to_string(),
            req.by.clone(),
            "--msg-file".to_string(),
            "-".to_string(),
        ];
        if let Some(ref s) = req.state {
            args.push("--state".to_string());
            args.push(s.clone());
        }
        if let Some(ref st) = req.stage {
            args.push("--stage".to_string());
            args.push(st.clone());
        }
        if let Some(ref nxt) = req.next {
            args.push("--next".to_string());
            args.push(nxt.clone());
        }
        if let Some(ref blk) = req.blocker {
            args.push("--blocker".to_string());
            args.push(blk.clone());
        }
        if let Some(ref exp) = req.expected {
            args.push("--expected".to_string());
            args.push(exp.clone());
        }
        if let Some(ref op) = req.op_id {
            args.push("--op-id".to_string());
            args.push(op.clone());
        }
        for d in &req.decisions {
            args.push("--decision".to_string());
            args.push(d.clone());
        }
        if req.print_prompt {
            args.push("--print-prompt".to_string());
        }
        self.run_raw(&args, Some(&req.msg))
    }

    pub fn decide(&self, req: &DecideRequest) -> Result<Value, OrbitError> {
        let mut args = vec![
            "decide".to_string(),
            "--task".to_string(),
            req.task.clone(),
            "--by".to_string(),
            req.by.clone(),
            "--msg-file".to_string(),
            "-".to_string(),
        ];
        if let Some(ref kind) = req.kind {
            args.push("--kind".to_string());
            args.push(kind.clone());
        }
        if let Some(ref exp) = req.expected {
            args.push("--expected".to_string());
            args.push(exp.clone());
        }
        if let Some(ref op) = req.op_id {
            args.push("--op-id".to_string());
            args.push(op.clone());
        }
        self.run_raw(&args, Some(&req.msg))
    }

    pub fn release(&self, req: &ReleaseRequest) -> Result<Value, OrbitError> {
        let args = vec![
            "release".to_string(),
            "--task".to_string(),
            req.task.clone(),
            "--session".to_string(),
            req.session.clone(),
            "--claim".to_string(),
            req.claim.clone(),
        ];
        self.run_raw(&args, None)
    }

    fn run_raw(&self, sub_args: &[String], stdin_text: Option<&str>) -> Result<Value, OrbitError> {
        let script = self.discover_script()?;
        let mut cmd = Command::new("python3");
        cmd.arg(&script)
            .arg("--root")
            .arg(&self.root)
            .arg("--timeout")
            .arg(self.timeout_secs.to_string())
            .args(sub_args)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if stdin_text.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| OrbitError::invalid(format!("failed to invoke python3 coord.py: {e}")))?;

        if let Some(text) = stdin_text
            && let Some(mut stdin) = child.stdin.take()
        {
            stdin.write_all(text.as_bytes())?;
        }

        let output = child.wait_with_output()?;
        let code = output.status.code().unwrap_or(2);
        let stdout_s = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr_s = String::from_utf8_lossy(&output.stderr).trim().to_string();

        if code != 0 {
            if let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(&stderr_s) {
                let msg = map
                    .remove("error")
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_else(|| format!("coord.py exited with code {code}"));
                map.remove("exit_code");
                return Err(OrbitError::new(msg, code).with_details(map));
            }
            let msg = if stderr_s.is_empty() {
                format!("coord.py exited with code {code}")
            } else {
                stderr_s
            };
            return Err(OrbitError::new(msg, code).with_details(Map::new()));
        }

        if stdout_s.is_empty() {
            return Ok(Value::Object(Map::new()));
        }
        serde_json::from_str(&stdout_s)
            .map_err(|e| OrbitError::invalid(format!("invalid JSON from coord.py stdout: {e}")))
    }
}

/// Helper to check whether a script exists at `path` (re-exported for callers/tests).
pub fn script_exists(path: &Path) -> bool {
    path.is_file()
}
