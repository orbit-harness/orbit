// managed by orbit — OpenCode seat runtime status plugin
// Installed by `orbit install`; removed cleanly by `orbit uninstall`.
import { spawn } from "node:child_process";

const ORBIT_BIN = __ORBIT_BIN_JSON__;
const REPORT_TIMEOUT_MS = 1500;
const CONTEXT_TIMEOUT_MS = 3000;
const HEARTBEAT_INTERVAL_MS = 12_000;
let rootActive = false;
let lastHeartbeatAt = 0;
const childSessions = new Set();

function detectPaneHandle() {
  const termd = process.env.ORBIT_TERMD_TERM_ID?.trim();
  if (termd) return termd.startsWith("termd://") ? termd : "termd://" + termd;
  const tmux = process.env.TMUX_PANE?.trim();
  if (tmux) return tmux;
  const rex = process.env.REX_BLOCK?.trim();
  if (rex) return rex.startsWith("rex://") ? rex : "rex://" + rex;
  const pane = process.env.HERDR_PANE_ID?.trim();
  const session = process.env.HERDR_SESSION?.trim();
  if (pane) return "herdr://" + (session ? session + "/" : "") + pane;
}

function detectTermdGeneration() {
  const gen = process.env.ORBIT_TERMD_GENERATION?.trim();
  return gen && /^\d+$/.test(gen) ? gen : undefined;
}

function queryBoundSeatContext(cwd, sessionID) {
  return new Promise((resolve) => {
    let done = false;
    let timer;
    let out = "";
    const finish = (value) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      resolve(value);
    };
    try {
      const handle = detectPaneHandle();
      const generation = detectTermdGeneration();
      const args = [
        "hook",
        "context",
        "--harness",
        "opencode",
        "--cwd",
        cwd,
        "--pid",
        String(process.pid),
        ...(handle ? ["--handle", handle] : []),
        ...(generation ? ["--generation", generation] : []),
        ...(sessionID ? ["--agent-session-id", sessionID] : []),
      ];
      const child = spawn(ORBIT_BIN, args, {
        stdio: ["ignore", "pipe", "ignore"],
        windowsHide: true,
      });
      timer = setTimeout(() => {
        try {
          child.kill("SIGKILL");
        } catch {
          // ignore
        }
        finish(undefined);
      }, CONTEXT_TIMEOUT_MS);
      if (typeof timer.unref === "function") timer.unref();
      child.stdout?.setEncoding("utf8");
      child.stdout?.on("data", (chunk) => {
        if (out.length < 2048) out += chunk;
      });
      child.once("error", () => finish(undefined));
      child.once("close", (code) => {
        const line = code === 0 ? out.trim() : "";
        finish(line.startsWith("[Orbit bound seat:") ? line : undefined);
      });
    } catch {
      finish(undefined);
    }
  });
}

function orbitReport(payload) {
  try {
    const body = { cwd: process.cwd(), ...payload };
    const handle = detectPaneHandle();
    const generation = detectTermdGeneration();
    const child = spawn(
      ORBIT_BIN,
      ["hook", "report", "--harness", "opencode", "--pid", String(process.pid),
        ...(handle ? ["--handle", handle] : []),
        ...(generation ? ["--generation", generation] : [])],
      { stdio: ["pipe", "ignore", "ignore"], windowsHide: true },
    );
    const timer = setTimeout(() => {
      try {
        child.kill("SIGKILL");
      } catch {
        // ignore
      }
    }, REPORT_TIMEOUT_MS);
    if (typeof timer.unref === "function") timer.unref();
    child.on("error", () => clearTimeout(timer));
    child.on("close", () => clearTimeout(timer));
    if (child.stdin) {
      child.stdin.on("error", () => {});
      child.stdin.end(JSON.stringify(body));
    }
  } catch {
    // Never fail OpenCode.
  }
}

function sessionIDFromProperties(properties) {
  const id =
    properties?.sessionID ??
    properties?.sessionId ??
    properties?.info?.id ??
    properties?.session?.id;
  return typeof id === "string" && id.length > 0 ? id : undefined;
}

function stateFromSessionStatus(status) {
  const kind = typeof status === "string" ? status : status?.type;
  if (typeof kind !== "string") return undefined;
  switch (kind.toLowerCase()) {
    case "idle":
      return "idle";
    case "active":
    case "busy":
    case "pending":
    case "running":
    case "streaming":
    case "working":
    case "retry":
      return "working";
    default:
      return undefined;
  }
}

function withSession(payload, sessionID) {
  return sessionID ? { session_id: sessionID, ...payload } : payload;
}

function recordChildSession(properties) {
  const info = properties?.info ?? properties?.session;
  const id = info?.id;
  if (typeof id === "string" && id.length > 0 && (info?.parentID || info?.parentId)) {
    childSessions.add(id);
  }
}

function maybeHeartbeat(sessionID) {
  const now = Date.now();
  if (!rootActive || (sessionID && childSessions.has(sessionID)) || now - lastHeartbeatAt < HEARTBEAT_INTERVAL_MS) {
    return;
  }
  lastHeartbeatAt = now;
  orbitReport(withSession({ hook_event_name: "PreToolUse" }, sessionID));
}

function handleEvent(type, properties) {
  try {
    recordChildSession(properties);
    const sessionID = sessionIDFromProperties(properties);

    if (sessionID && childSessions.has(sessionID)) {
      // Drop subagent idle/status so it never clobbers the root seat, while
      // still surfacing subagent permission/question prompts as blocked without
      // overwriting the root agent_session_id.
      switch (type) {
        case "permission.asked":
        case "question.asked":
          orbitReport({ hook_event_name: "PermissionRequest" });
          break;
        case "permission.replied":
        case "question.replied":
        case "question.rejected":
          orbitReport({ hook_event_name: "working" });
          break;
        default:
          break;
      }
      return;
    }

    switch (type) {
      case "session.status": {
        const state = stateFromSessionStatus(properties?.status);
        if (state) {
          if (state === "working" && !rootActive) lastHeartbeatAt = Date.now();
          rootActive = state === "working";
          orbitReport(withSession({ hook_event_name: state }, sessionID));
        }
        break;
      }
      case "session.idle":
        rootActive = false;
        orbitReport(withSession({ hook_event_name: "Stop" }, sessionID));
        break;
      case "session.compacted":
        if (rootActive) lastHeartbeatAt = Date.now();
        orbitReport(withSession({ hook_event_name: "session.compacted", state: rootActive ? "working" : undefined }, sessionID));
        break;
      case "tool.execute.before":
        maybeHeartbeat(sessionID);
        break;
      case "permission.asked":
      case "question.asked":
        orbitReport(withSession({ hook_event_name: "PermissionRequest" }, sessionID));
        break;
      case "session.error":
        orbitReport(withSession({ hook_event_name: "blocked" }, sessionID));
        break;
      case "permission.replied":
      case "question.replied":
      case "question.rejected":
        orbitReport(withSession({ hook_event_name: "working" }, sessionID));
        break;
      default:
        break;
    }
  } catch {
    // Never fail OpenCode.
  }
}

export const OrbitSeatStatusPlugin = async (ctx = {}) => {
  const pluginCwd = () =>
    typeof ctx?.directory === "string" && ctx.directory.trim() ? ctx.directory.trim() : process.cwd();
  return {
  "experimental.chat.system.transform": async (input, output) => {
    try {
      const sessionID = input?.sessionID ?? input?.sessionId;
      if (sessionID && childSessions.has(sessionID)) return;
      if (!Array.isArray(output?.system)) return;
      if (output.system.some((s) => typeof s === "string" && s.includes("[Orbit bound seat:"))) return;
      const note = await queryBoundSeatContext(pluginCwd(), sessionID);
      if (!note) return;
      output.system.push(note);
    } catch {
      // Never fail OpenCode.
    }
  },
  "tool.execute.before": async (input) => {
    try {
      const sessionID = input?.sessionID ?? input?.sessionId;
      maybeHeartbeat(sessionID);
    } catch {
      // Never fail OpenCode.
    }
  },
  "chat.message": async (input) => {
    try {
      const sessionID = input?.sessionID ?? input?.sessionId;
      if (sessionID && childSessions.has(sessionID)) return;
      rootActive = true;
      lastHeartbeatAt = Date.now();
      orbitReport(withSession({ hook_event_name: "UserPromptSubmit" }, sessionID));
    } catch {
      // Never fail OpenCode.
    }
  },
  event: async ({ event }) => {
    if (event && typeof event.type === "string") {
      handleEvent(event.type, event.properties ?? {});
    }
  },
  };
};

export default OrbitSeatStatusPlugin;
