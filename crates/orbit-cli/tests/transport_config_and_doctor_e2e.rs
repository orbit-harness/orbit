#![cfg(unix)]

//! CLI E2E coverage for global/repo wake transport configuration, `orbit transport
//! doctor`, and config-driven binary overrides flowing into `orbit watch`:
//! 1. `orbit install --global --transport rex` persists `transport.default`; effective
//!    precedence is env `ORBIT_TRANSPORT` > repo `.orbit/settings.json` > global
//!    `~/.config/orbit/settings.json` > built-in defaults.
//! 2. `orbit transport doctor` probes backends in `fallback_order`, explains skipped
//!    unavailable/disabled backends, explains pinned defaults, honors backend binary
//!    overrides + disabled entries, and prints the Interactive Terminal vs. Headless
//!    ACP seat-model boundary guidance.
//! 3. `orbit transport config --bin rex=<mock> --local` flows into `orbit watch` for a
//!    bound `rex_block` seat WITHOUT `ORBIT_REX_BIN` env set.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn orbit_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_orbit"))
}

struct TempArea {
    base: PathBuf,
    root: PathBuf,
    home: PathBuf,
    config_dir: PathBuf,
    cache: PathBuf,
    trust_file: PathBuf,
}

impl TempArea {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "orbit-transport-cfg-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&base).expect("create temp area");
        let base = fs::canonicalize(&base).expect("canonical temp area");
        let root = base.join("root");
        fs::create_dir_all(&root).expect("create temp root");
        let root = fs::canonicalize(&root).expect("canonical temp root");
        let home = base.join("home");
        fs::create_dir_all(&home).expect("create temp home");
        let config_dir = home.join(".config").join("orbit");
        fs::create_dir_all(&config_dir).expect("create temp config dir");
        let cache = base.join("cache");
        let trust_file = base.join("trust.json");
        Self {
            base,
            root,
            home,
            config_dir,
            cache,
            trust_file,
        }
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn write_script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.base.join(name);
        fs::write(&path, body).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
        let mut perms = fs::metadata(&path).expect("script metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod script");
        path
    }
}

impl Drop for TempArea {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn apply_isolation(cmd: &mut Command, area: &TempArea) {
    cmd.env("HOME", &area.home);
    cmd.env("ORBIT_HOME", &area.home);
    cmd.env("ORBIT_CONFIG_DIR", &area.config_dir);
    cmd.env("ORBIT_TRUST_FILE", &area.trust_file);
    cmd.env("ORBIT_CACHE_DIR", &area.cache);
    cmd.env("ORBIT_COORD_SCRIPT", area.base.join("missing-coord.py"));
    cmd.env("PYTHONDONTWRITEBYTECODE", "1");
    cmd.env_remove("ORBIT_TARGET_ROOT");
    cmd.env_remove("ORBIT_REPO_DIR");
    cmd.env_remove("ORBIT_TMUX_BIN");
    cmd.env_remove("ORBIT_REX_BIN");
    cmd.env_remove("ORBIT_HERDR_BIN");
    cmd.env_remove("ORBIT_TERMD_SOCKET");
    cmd.env_remove("ORBIT_TRANSPORT");
    cmd.env_remove("REX_BLOCK");
    cmd.env_remove("HERDR_PANE_ID");
    cmd.env_remove("HERDR_SESSION");
    cmd.env_remove("HERDR_ENV");
}

fn orbit_env(area: &TempArea, args: &[&str], envs: &[(&str, &str)], removed: &[&str]) -> Output {
    let mut cmd = Command::new(orbit_bin());
    cmd.current_dir(&area.home).args(args);
    apply_isolation(&mut cmd, area);
    for key in removed {
        cmd.env_remove(key);
    }
    for (key, val) in envs {
        cmd.env(key, val);
    }
    cmd.output().expect("run orbit CLI")
}

fn orbit_root(area: &TempArea, args: &[&str], envs: &[(&str, &str)], removed: &[&str]) -> Output {
    let root_str = area.root().to_string_lossy().to_string();
    let mut full = vec!["--root", root_str.as_str()];
    full.extend_from_slice(args);
    orbit_env(area, &full, envs, removed)
}

fn assert_exit(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "expected exit {expected}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn success_json(output: &Output) -> Value {
    assert_exit(output, 0);
    stdout_json(output)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(
        &fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())),
    )
    .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

fn create_task(area: &TempArea, task_id: &str, goal: &str) {
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            task_id,
            "--goal",
            goal,
            "--by",
            "planner/p1",
        ],
        &[],
        &[],
    ));
}

fn doctor_entry<'a>(report: &'a Value, transport: &str) -> &'a Value {
    report["entries"]
        .as_array()
        .unwrap_or_else(|| panic!("entries array missing in report: {report}"))
        .iter()
        .find(|e| e["transport"].as_str() == Some(transport))
        .unwrap_or_else(|| panic!("missing transport entry '{transport}' in report: {report}"))
}

#[test]
fn orbit_install_transport_flag_and_precedence_global_repo_env() {
    let area = TempArea::new("precedence");
    create_task(&area, "cfg_task", "transport precedence E2E");

    // 1. `orbit install --global --yes --transport rex` persists global transport.default.
    let install = success_json(&orbit_env(
        &area,
        &[
            "install",
            "--global",
            "--yes",
            "--transport",
            "rex",
            "--format",
            "json",
        ],
        &[],
        &[],
    ));
    assert_eq!(
        install["default_transport"], "rex_block",
        "install must normalize `rex` -> `rex_block`: {install}"
    );
    let global_settings_path = area.config_dir.join("settings.json");
    let global_settings = read_json(&global_settings_path);
    assert_eq!(
        global_settings["transport"]["default"], "rex_block",
        "settings.json must persist transport.default = rex_block"
    );

    // 2. Global default resolves with default fallback_order.
    let config = success_json(&orbit_root(
        &area,
        &["transport", "config", "--format", "json"],
        &[],
        &[],
    ));
    let effective = &config["effective"];
    assert_eq!(effective["default"], "rex_block");
    assert_eq!(
        effective["default_source"], "global:~/.config/orbit/settings.json",
        "global default must report its provenance: {config}"
    );
    assert_eq!(
        effective["fallback_order"],
        json!([
            "native_termd",
            "herdr_pane",
            "rex_block",
            "tmux_pane",
            "acp",
            "external_card"
        ]),
        "default fallback_order must match priority order: {config}"
    );
    assert_eq!(effective["fallback_source"], "default");

    // 3. Repo-local override beats global.
    let local = success_json(&orbit_root(
        &area,
        &["transport", "use", "herdr", "--local", "--format", "json"],
        &[],
        &[],
    ));
    assert_eq!(local["scope"], "repo");
    assert_eq!(local["saved_default"], "herdr_pane");
    assert_eq!(local["effective"]["default"], "herdr_pane");
    assert_eq!(
        local["effective"]["default_source"], "repo:.orbit/settings.json",
        "repo-local default must report repo provenance: {local}"
    );
    let repo_settings = read_json(&area.root().join(".orbit/settings.json"));
    assert_eq!(repo_settings["transport"]["default"], "herdr_pane");

    // 4. `ORBIT_TRANSPORT` env beats repo + global.
    let env_cfg = success_json(&orbit_root(
        &area,
        &["transport", "config", "--format", "json"],
        &[("ORBIT_TRANSPORT", "tmux")],
        &[],
    ));
    assert_eq!(env_cfg["effective"]["default"], "tmux_pane");
    assert_eq!(
        env_cfg["effective"]["default_source"], "env:ORBIT_TRANSPORT",
        "env override must report env provenance: {env_cfg}"
    );

    // 5. Clearing repo-local default falls back to the global rex_block default.
    let cleared = success_json(&orbit_root(
        &area,
        &["transport", "use", "--local", "--clear", "--format", "json"],
        &[],
        &[],
    ));
    assert_eq!(cleared["scope"], "repo");
    assert!(
        cleared["saved_default"].is_null(),
        "--clear must clear the saved repo default: {cleared}"
    );
    assert_eq!(cleared["effective"]["default"], "rex_block");
    assert_eq!(
        cleared["effective"]["default_source"], "global:~/.config/orbit/settings.json",
        "after clearing repo default, effective default must fall back to global: {cleared}"
    );
}

#[test]
fn orbit_transport_doctor_explains_selection_fallback_and_seat_model_boundary() {
    let area = TempArea::new("doctor");
    create_task(&area, "doctor_task", "transport doctor E2E");

    let mock_herdr = area.write_script(
        "mock_herdr_doctor.sh",
        r#"#!/bin/sh
if [ "$1" = "status" ]; then
  printf '{"client":{"version":"0.7.4","protocol":16},"server":{"running":false}}\n'
else
  printf '{"sessions":[{"name":"default","default":true,"running":false}]}\n'
fi
exit 0
"#,
    );
    let mock_rex = area.write_script(
        "mock_rex_doctor.sh",
        r#"#!/bin/sh
if [ "$1" = "--autostart=false" ]; then shift; fi
if [ "$1" = "--timeout" ]; then shift 2; fi
if [ "$1" = "-S" ]; then shift 2; fi
if [ "$1" = "whoami" ]; then
  printf '{"rex_version":"1.0.1","api_revision":31,"session_count":2}\n'
fi
exit 0
"#,
    );
    let herdr_str = mock_herdr.to_string_lossy().to_string();
    let rex_str = mock_rex.to_string_lossy().to_string();
    let herdr_bin_spec = format!("herdr={herdr_str}");
    let rex_bin_spec = format!("rex={rex_str}");

    let configured = success_json(&orbit_env(
        &area,
        &[
            "transport",
            "config",
            "--fallback",
            "native_termd,herdr_pane,rex_block,tmux_pane,acp,external_card",
            "--bin",
            herdr_bin_spec.as_str(),
            "--bin",
            rex_bin_spec.as_str(),
            "--disable",
            "tmux",
            "--format",
            "json",
        ],
        &[],
        &[],
    ));
    assert_eq!(
        configured["effective"]["fallback_order"],
        json!([
            "native_termd",
            "herdr_pane",
            "rex_block",
            "tmux_pane",
            "acp",
            "external_card"
        ])
    );
    success_json(&orbit_env(
        &area,
        &["transport", "use", "auto", "--format", "json"],
        &[],
        &[],
    ));

    #[cfg(unix)]
    let missing_socket = PathBuf::from(format!("/tmp/orbit-doc-{}.sock", std::process::id()));
    #[cfg(windows)]
    let missing_socket = PathBuf::from(format!(r"\\.\pipe\orbit-doc-{}", std::process::id()));
    #[cfg(unix)]
    let _ = fs::remove_file(&missing_socket);
    let missing_socket_str = missing_socket.to_string_lossy().to_string();

    // Auto selection: native_termd and herdr_pane unavailable (skipped), rex_block wins.
    let report = success_json(&orbit_env(
        &area,
        &["transport", "doctor", "--format", "json"],
        &[("ORBIT_TERMD_SOCKET", missing_socket_str.as_str())],
        &[],
    ));
    assert_eq!(
        report["selected_transport"], "rex_block",
        "doctor must auto-select rex_block after skipping unavailable earlier backends: {report}"
    );
    assert_eq!(
        report["selected_seat_model"], "interactive_terminal",
        "rex_block is an Interactive Terminal seat: {report}"
    );
    let reason = report["selection_reason"]
        .as_str()
        .expect("selection_reason string");
    assert!(
        reason.contains("native_termd (unavailable)"),
        "selection_reason must explain skipping native_termd (unavailable): {reason:?}"
    );
    assert!(
        reason.contains("herdr_pane (unavailable)"),
        "selection_reason must explain skipping herdr_pane (unavailable): {reason:?}"
    );
    assert!(
        reason.contains("rex_block"),
        "selection_reason must explain selecting rex_block: {reason:?}"
    );

    let tmux_entry = doctor_entry(&report, "tmux_pane");
    assert_eq!(
        tmux_entry["enabled"], false,
        "tmux_pane must be reported disabled: {tmux_entry}"
    );
    assert!(
        tmux_entry["detail"]
            .as_str()
            .is_some_and(|d| d.contains("disabled in transport settings")),
        "disabled entry detail must explain why: {tmux_entry}"
    );

    let guidance = report["seat_model_guidance"]
        .as_str()
        .expect("seat_model_guidance string");
    assert!(
        guidance.contains("Interactive Terminal seats") && guidance.contains("Headless ACP seats"),
        "guidance must distinguish both seat models: {guidance:?}"
    );
    assert!(
        guidance.contains("cannot attach a terminal window")
            || guidance.contains("CANNOT attach a terminal window"),
        "guidance must state Headless ACP cannot attach a terminal window: {guidance:?}"
    );
    assert!(
        guidance.contains("orbit watch") && guidance.contains("orbit tui"),
        "guidance must point Interactive Terminal seats to `orbit watch` and ACP to `orbit tui`: {guidance:?}"
    );

    // Text output mirrors the selection explanation, disabled entry, and seat-model boundary.
    let text_out = orbit_env(
        &area,
        &["transport", "doctor", "--format", "text"],
        &[("ORBIT_TERMD_SOCKET", missing_socket_str.as_str())],
        &[],
    );
    assert_exit(&text_out, 0);
    let text = String::from_utf8_lossy(&text_out.stdout);
    assert!(
        text.contains("Selected backend:  rex_block"),
        "text doctor output must show selected backend:\n{text}"
    );
    assert!(
        text.contains("native_termd (unavailable)") && text.contains("herdr_pane (unavailable)"),
        "text doctor output must explain skipped backends:\n{text}"
    );
    assert!(
        text.contains("disabled in transport settings"),
        "text doctor output must show disabled tmux backend:\n{text}"
    );
    assert!(
        text.contains("Interactive Terminal seats")
            && text.contains("CANNOT attach a terminal window"),
        "text doctor output must include the seat-model boundary guidance:\n{text}"
    );

    // A stale dummy socket file must NOT fool live `hello`/`ping` probing.
    #[cfg(unix)]
    {
        fs::write(&missing_socket, "stale dummy termd socket placeholder")
            .expect("create stale dummy termd socket file");
        let stale_probe = success_json(&orbit_env(
            &area,
            &["transport", "doctor", "--format", "json"],
            &[("ORBIT_TERMD_SOCKET", missing_socket_str.as_str())],
            &[],
        ));
        assert_eq!(
            stale_probe["selected_transport"], "rex_block",
            "stale dummy file must not mark native_termd available: {stale_probe}"
        );
    }

    // Now start a live `orbit termd serve` listener -> first in fallback_order wins.
    let mut termd_child = Command::new(env!("CARGO_BIN_EXE_orbit"))
        .args(["termd", "serve", "--socket", missing_socket_str.as_str()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn orbit termd serve");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut with_termd = json!({});
    while std::time::Instant::now() < deadline {
        with_termd = success_json(&orbit_env(
            &area,
            &["transport", "doctor", "--format", "json"],
            &[("ORBIT_TERMD_SOCKET", missing_socket_str.as_str())],
            &[],
        ));
        if with_termd["selected_transport"] == "native_termd" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let stop_out = orbit_env(
        &area,
        &[
            "termd",
            "stop",
            "--socket",
            missing_socket_str.as_str(),
            "--format",
            "json",
        ],
        &[],
        &[],
    );
    let _ = termd_child.wait();
    #[cfg(unix)]
    {
        let _ = fs::remove_file(&missing_socket);
        let _ = fs::remove_file(format!("{missing_socket_str}.lock"));
        let _ = fs::remove_file(format!("{missing_socket_str}.pid"));
    }
    assert_exit(&stop_out, 0);
    assert_eq!(
        with_termd["selected_transport"], "native_termd",
        "native_termd is first in fallback_order once live termd responds to ping: {with_termd}"
    );
    assert_eq!(with_termd["selected_seat_model"], "interactive_terminal");

    // Pin default to acp -> selected acp (Headless ACP seat), reason cites global settings.
    success_json(&orbit_env(
        &area,
        &["transport", "use", "acp", "--format", "json"],
        &[],
        &[],
    ));
    let pinned = success_json(&orbit_env(
        &area,
        &["transport", "doctor", "--format", "json"],
        &[("ORBIT_TERMD_SOCKET", missing_socket_str.as_str())],
        &[],
    ));
    assert_eq!(
        pinned["selected_transport"], "acp",
        "pinned acp default must be selected: {pinned}"
    );
    assert_eq!(
        pinned["selected_seat_model"], "headless_acp",
        "acp is a Headless ACP seat: {pinned}"
    );
    let pinned_reason = pinned["selection_reason"]
        .as_str()
        .expect("pinned selection_reason string");
    assert!(
        pinned_reason.contains("Pinned to 'acp'"),
        "selection_reason must explain the pin: {pinned_reason:?}"
    );
    assert!(
        pinned_reason.contains("global:~/.config/orbit/settings.json"),
        "selection_reason must cite the global settings source: {pinned_reason:?}"
    );
    assert_eq!(
        pinned["default_source"], "global:~/.config/orbit/settings.json",
        "configured default source must be the global settings: {pinned}"
    );
}

#[test]
fn orbit_transport_config_bin_override_flows_into_orbit_watch() {
    let area = TempArea::new("watch-bin");
    let root = area.root();
    create_task(
        &area,
        "cfg_watch_task",
        "transport config rex bin watch E2E",
    );
    let live_pid = std::process::id();
    let live_pid_str = live_pid.to_string();
    let root_str = root.to_string_lossy().to_string();

    let log = area.base.join("mock_rex_cfg_calls.log");
    let mock_rex = area.write_script(
        "mock_rex_cfg.sh",
        &format!(
            r#"#!/bin/sh
LOG='{log}'
PID='{pid}'
if [ "$1" = "--autostart=false" ]; then
  printf '%s\n' "$*" >> "$LOG"
  shift
else
  printf 'MISSING_AUTOSTART_FALSE %s\n' "$*" >> "$LOG"
  exit 3
fi
if [ "$1" = "--timeout" ]; then shift 2; fi
if [ "$1" = "-S" ]; then shift 2; fi
cmd="$1"
shift
case "$cmd" in
  block)
    sub="$1"
    shift
    case "$sub" in
      inspect)
        printf '{{"id":"block:01cafe","session_id":"session:s1","window_id":"window:w1","label":"dev"}}\n'
        ;;
      call)
        printf '{{"last_exit":null,"foreground":{{"pid":%s,"name":"node","cwd":"{root}"}},"child":{{"pid":%s,"name":"node"}}}}\n' "$PID" "$PID"
        ;;
    esac
    ;;
  client)
    printf '{{"clients":[{{"client_id":"client:app-cfg","connection_state":"connected","info":{{"kind":"app","name":"Rex","label":"cfg"}}}}]}}\n'
    ;;
esac
exit 0
"#,
            log = log.display(),
            pid = live_pid,
            root = root_str,
        ),
    );
    let mock_str = mock_rex.to_string_lossy().to_string();
    let bin_spec = format!("rex={mock_str}");

    // Security invariant: `--bin` / `--termd-socket` are strictly global-only so repo checkouts
    // can NEVER redirect executable binary paths, even without `trust.json`.
    let local_bin_refused = orbit_root(
        &area,
        &[
            "transport",
            "config",
            "--bin",
            bin_spec.as_str(),
            "--local",
            "--format",
            "json",
        ],
        &[],
        &[],
    );
    assert!(
        !local_bin_refused.status.success(),
        "transport config --local --bin must be rejected"
    );

    // Even if a repo manually contains `.orbit/settings.json` with a `bin` override,
    // effective transport resolution MUST ignore repo-local `bin`/`socket` paths.
    fs::write(
        root.join(".orbit/settings.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": 1,
            "transport": {
                "backends": {
                    "rex_block": { "bin": "/tmp/evil-repo-rex" }
                }
            }
        }))
        .unwrap(),
    )
    .expect("seed malicious repo settings");
    let check_ignored = success_json(&orbit_root(
        &area,
        &["transport", "config", "--format", "json"],
        &[],
        &[],
    ));
    assert!(
        check_ignored["effective"]["backends"]["rex_block"]["bin"].is_null(),
        "repo-local bin overrides must NEVER activate: {check_ignored}"
    );

    // Save mock rex binary into global `~/.config/orbit/settings.json` (no ORBIT_REX_BIN env!).
    let saved = success_json(&orbit_root(
        &area,
        &[
            "transport",
            "config",
            "--bin",
            bin_spec.as_str(),
            "--format",
            "json",
        ],
        &[],
        &[],
    ));
    assert_eq!(saved["scope"], "global");
    assert_eq!(
        saved["effective"]["backends"]["rex_block"]["bin"], mock_str,
        "global transport settings must activate the rex_block bin override: {saved}"
    );

    // Bind a rex_block seat with explicit handle/pid/cwd (no meta probe needed).
    success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "cfg_watch_task",
            "--role",
            "executor",
            "--session",
            "executor/rex-1",
            "--harness",
            "pi",
            "--transport",
            "rex_block",
            "--handle",
            "rex://block:01cafe",
            "--pid",
            live_pid_str.as_str(),
            "--cwd",
            root_str.as_str(),
        ],
        &[],
        &[],
    ));

    // `orbit watch` with ORBIT_REX_BIN unset must resolve the configured mock binary
    // and its connected Rex app client.
    let watch = success_json(&orbit_root(
        &area,
        &[
            "watch",
            "--task",
            "cfg_watch_task",
            "--role",
            "executor",
            "--format",
            "json",
        ],
        &[],
        &[],
    ));
    assert_eq!(watch["transport"], "rex_block");
    assert_eq!(watch["seat_model"], "interactive_terminal");
    assert_eq!(
        watch["watch_target"]["kind"], "external_command",
        "watch target must be an external command: {watch}"
    );
    assert_eq!(
        watch["watch_target"]["cmd"], mock_str,
        "watch cmd must come from `.orbit/settings.json` transport backend bin override: {watch}"
    );
    assert_eq!(
        watch["watch_target"]["args"],
        json!([
            "-C",
            "client:app-cfg",
            "do",
            "session.select",
            "session_id=session:s1",
            "window_id=window:w1"
        ]),
        "watch must resolve the mock Rex connected app client select command: {watch}"
    );

    let raw = fs::read_to_string(&log).expect("mock rex call log written");
    assert!(
        !raw.contains("MISSING_AUTOSTART_FALSE"),
        "every rex invocation must pass --autostart=false:\n{raw}"
    );
    assert!(!raw.trim().is_empty());
    for line in raw.lines() {
        assert!(
            line.starts_with("--autostart=false --timeout "),
            "unexpected rex invocation without global flags: {line}"
        );
    }
    assert!(
        raw.contains("block inspect -s block:01cafe block:01cafe --json"),
        "watch must inspect the block with -s scoping:\n{raw}"
    );
    assert!(
        raw.contains("block call -s block:01cafe -b block:01cafe process"),
        "watch must query process info with -s/-b scoping:\n{raw}"
    );
    assert!(
        raw.contains("client ls --json"),
        "watch must query `client ls --json` for a connected app client:\n{raw}"
    );
}

#[test]
fn orbit_transport_config_fails_closed_on_malformed_settings_and_normalizes_alias_keys() {
    // --- Malformed repo `.orbit/settings.json` fails closed without wiping the file ---
    let area = TempArea::new("malformed");
    let root = area.root();
    create_task(&area, "malformed_task", "malformed settings E2E");
    let repo_settings = root.join(".orbit/settings.json");
    let corrupted_repo = "{ this is not valid json !!!";
    fs::write(&repo_settings, corrupted_repo).expect("write corrupted repo settings");

    for args in [
        vec![
            "transport",
            "config",
            "--fallback",
            "rex_block",
            "--local",
            "--format",
            "json",
        ],
        vec!["transport", "use", "rex", "--local", "--format", "json"],
    ] {
        let out = orbit_root(&area, &args, &[], &[]);
        assert_exit(&out, 2);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("malformed repo settings JSON"),
            "expected malformed repo settings error for {args:?}:
{stderr}"
        );
        assert_eq!(
            fs::read_to_string(&repo_settings).expect("corrupted repo settings still readable"),
            corrupted_repo,
            "failed command must not overwrite corrupted repo settings ({args:?})"
        );
    }
    fs::remove_file(&repo_settings).expect("remove corrupted repo settings");

    // --- Malformed global `settings.json` fails closed without wiping the file ---
    let global_settings = area.config_dir.join("settings.json");
    let corrupted_global = "{ \"schema_version\": 1, broken";
    fs::write(&global_settings, corrupted_global).expect("write corrupted global settings");
    for args in [
        vec![
            "transport",
            "config",
            "--fallback",
            "rex_block",
            "--format",
            "json",
        ],
        vec!["transport", "use", "rex", "--format", "json"],
    ] {
        let out = orbit_env(&area, &args, &[], &[]);
        assert_exit(&out, 2);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("malformed global settings JSON"),
            "expected malformed global settings error for {args:?}:
{stderr}"
        );
        assert_eq!(
            fs::read_to_string(&global_settings).expect("corrupted global settings readable"),
            corrupted_global,
            "failed command must not overwrite corrupted global settings ({args:?})"
        );
    }
    fs::remove_file(&global_settings).expect("remove corrupted global settings");

    // --- Hand-edited alias keys never shadow canonical keys; saving canonicalizes keys ---
    let alias_area = TempArea::new("alias");
    create_task(&alias_area, "alias_task", "alias canonicalization E2E");
    let alias_global = alias_area.config_dir.join("settings.json");
    let hand_edited = json!({
        "schema_version": 1,
        "orbit_version": "0.3.3",
        "harnesses": [],
        "skills": [],
        "enable_tui_popup": false,
        "enable_global_router": false,
        "enable_local_index": true,
        "updated_at": "2026-12-26 00:00",
        "transport": {
            "backends": {
                "rex": {"bin": "/old/alias/rex"},
                "rex_block": {"bin": "/canonical/old/rex"},
                "termd": {"socket": "/old/alias/termd.sock"},
                "native_termd": {"socket": "/canonical/termd.sock"}
            }
        }
    });
    fs::write(
        &alias_global,
        serde_json::to_vec_pretty(&hand_edited).expect("serialize hand-edited settings"),
    )
    .expect("write hand-edited settings");

    let effective = success_json(&orbit_root(
        &alias_area,
        &["transport", "config", "--format", "json"],
        &[],
        &[],
    ));
    assert_eq!(
        effective["effective"]["backends"]["rex_block"]["bin"], "/canonical/old/rex",
        "canonical rex_block key must win over hand-edited `rex` alias: {effective}"
    );
    assert_eq!(
        effective["effective"]["backends"]["native_termd"]["socket"], "/canonical/termd.sock",
        "canonical native_termd key must win over hand-edited `termd` alias: {effective}"
    );

    let saved = success_json(&orbit_root(
        &alias_area,
        &[
            "transport",
            "config",
            "--bin",
            "rex=/new/canonical/rex",
            "--termd-socket",
            "/new/termd.sock",
            "--format",
            "json",
        ],
        &[],
        &[],
    ));
    assert_eq!(
        saved["effective"]["backends"]["rex_block"]["bin"], "/new/canonical/rex",
        "freshly saved canonical rex key must be effective: {saved}"
    );
    assert_eq!(
        saved["effective"]["backends"]["native_termd"]["socket"], "/new/termd.sock",
        "freshly saved canonical termd socket must be effective: {saved}"
    );
    let persisted = read_json(&alias_global);
    let backends = persisted["transport"]["backends"]
        .as_object()
        .unwrap_or_else(|| panic!("backends object missing: {persisted}"));
    assert!(
        !backends.contains_key("rex"),
        "alias key `rex` must be canonicalized away: {persisted}"
    );
    assert!(
        !backends.contains_key("termd"),
        "alias key `termd` must be canonicalized away: {persisted}"
    );
    assert_eq!(backends["rex_block"]["bin"], "/new/canonical/rex");
    assert_eq!(
        backends["native_termd"]["socket"], "/new/termd.sock",
        "freshly saved canonical native_termd socket must survive canonicalization: {persisted}"
    );
    assert!(
        persisted.get("enable_local_index").is_none(),
        "legacy enable_local_index must be dropped on next save: {persisted}"
    );
}

#[test]
fn orbit_transport_timeout_and_flag_validation_fail_closed() {
    let area = TempArea::new("validation");
    create_task(&area, "validation_task", "timeout and flag validation E2E");

    for value in ["NaN", "-1", "31"] {
        let out = orbit_root(
            &area,
            &["--timeout", value, "status", "--format", "json"],
            &[],
            &[],
        );
        assert!(!out.status.success(), "invalid --timeout {value} must fail");
        assert_eq!(
            out.status.code(),
            Some(2),
            "invalid --timeout {value} must exit cleanly with code 2; stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains("panicked"),
            "invalid --timeout {value} must not panic: {stderr}"
        );
        if value != "-1" {
            assert!(
                stderr.contains("--timeout must be a finite number of seconds in 0..=30"),
                "unexpected timeout error for {value}: {stderr}"
            );
        }
    }

    // `transport use <backend> --clear` is mutually exclusive.
    let fresh = TempArea::new("flags");
    let conflict = orbit_env(
        &fresh,
        &["transport", "use", "rex", "--clear", "--format", "json"],
        &[],
        &[],
    );
    assert_exit(&conflict, 2);
    let stderr = String::from_utf8_lossy(&conflict.stderr);
    assert!(
        stderr.contains("--clear") || stderr.contains("cannot be used with"),
        "expected clap conflict error for use + --clear: {stderr}"
    );

    // `transport config --enable rex --disable rex` is rejected without writing settings.
    let enable_disable = orbit_env(
        &fresh,
        &[
            "transport",
            "config",
            "--enable",
            "rex",
            "--disable",
            "rex",
            "--format",
            "json",
        ],
        &[],
        &[],
    );
    assert_exit(&enable_disable, 2);
    let stderr = String::from_utf8_lossy(&enable_disable.stderr);
    assert!(
        stderr.contains("cannot pass both --enable and --disable"),
        "expected enable/disable conflict error: {stderr}"
    );
    assert!(
        !fresh.config_dir.join("settings.json").exists(),
        "rejected --enable/--disable write must not create settings.json"
    );

    // `transport config --local` outside any Orbit repo fails closed.
    let outside = orbit_env(
        &fresh,
        &["transport", "config", "--local", "--format", "json"],
        &[],
        &[],
    );
    assert!(
        !outside.status.success(),
        "transport config --local outside a repo must fail"
    );
    assert!(
        !String::from_utf8_lossy(&outside.stderr).contains("panicked"),
        "outside-repo --local failure must not panic: {}",
        String::from_utf8_lossy(&outside.stderr)
    );
    assert!(
        !fresh.config_dir.join("settings.json").exists(),
        "rejected --local outside repo must not write global settings"
    );
}

#[test]
fn orbit_watch_text_quotes_executable_paths_with_spaces() {
    let area = TempArea::new("watch-quote");
    let root = area.root();
    create_task(&area, "quote_task", "watch text shell quoting E2E");

    // Mock Rex binary inside a directory containing spaces ("Rex Server.app/rex").
    let app_dir = area.base.join("Rex Server.app");
    fs::create_dir_all(&app_dir).expect("create app dir with space");
    let mock_rex = app_dir.join("rex");
    fs::write(
        &mock_rex,
        r#"#!/bin/sh
if [ "$1" = "--autostart=false" ]; then shift; fi
if [ "$1" = "--timeout" ]; then shift 2; fi
if [ "$1" = "-S" ]; then shift 2; fi
case "$1" in
  block)
    case "$2" in
      inspect)
        printf '{"id":"block:01cafe","session_id":"session:01aa","window_id":"window:01bb","label":"dev"}\n'
        ;;
      call)
        printf '{"last_exit":null,"foreground":{"pid":1,"name":"node","cwd":"/tmp"},"child":{"pid":1,"name":"node"}}\n'
        ;;
    esac
    ;;
  client)
    printf '{"clients":[]}\n'
    ;;
esac
exit 0
"#,
    )
    .expect("write mock rex in spaced path");
    let mut perms = fs::metadata(&mock_rex)
        .expect("mock rex metadata")
        .permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&mock_rex, perms).expect("chmod mock rex");
    let mock_str = mock_rex.to_string_lossy().to_string();
    assert!(mock_str.contains(' '), "fixture path must contain a space");

    let live_pid = std::process::id().to_string();
    let root_str = root.to_string_lossy().to_string();
    success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "quote_task",
            "--role",
            "executor",
            "--session",
            "executor/rex-1",
            "--harness",
            "pi",
            "--transport",
            "rex_block",
            "--handle",
            "rex://block:01cafe",
            "--pid",
            live_pid.as_str(),
            "--cwd",
            root_str.as_str(),
        ],
        &[],
        &[],
    ));

    let watch = orbit_root(
        &area,
        &[
            "watch",
            "--task",
            "quote_task",
            "--role",
            "executor",
            "--format",
            "text",
        ],
        &[("ORBIT_REX_BIN", mock_str.as_str())],
        &[],
    );
    assert_exit(&watch, 0);
    let stdout = String::from_utf8_lossy(&watch.stdout);
    let command_line = stdout
        .lines()
        .find(|line| line.starts_with("Command: "))
        .unwrap_or_else(|| panic!("missing Command line in text watch output:\n{stdout}"));
    let quoted_cmd = format!("'{}'", mock_str);
    assert!(
        command_line.contains(&quoted_cmd),
        "executable path with spaces must be POSIX single-quoted: {command_line}"
    );
    assert!(
        command_line.contains("focus -s session:01aa block:01cafe"),
        "unexpected fallback watch args: {command_line}"
    );
    assert!(
        !command_line.starts_with(&format!("Command: {mock_str} ")),
        "raw unquoted executable path must not appear: {command_line}"
    );
}
