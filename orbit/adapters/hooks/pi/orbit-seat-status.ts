// managed by orbit — Pi seat runtime status reporter
// Installed by `orbit install`; removed cleanly by `orbit uninstall`.
import { spawn } from "node:child_process";

const ORBIT_BIN = __ORBIT_BIN_JSON__;
const HEARTBEAT_INTERVAL_MS = 12_000;
const HEARTBEAT_TIMER_MS = 180_000;
const REPORT_TIMEOUT_MS = 1500;
const CONTEXT_TIMEOUT_MS = 3000;
const IDLE_DEBOUNCE_MS = 250;
const RETRY_GRACE_MS = 2500;
const RETRYABLE_ERROR_RE =
  /overloaded|provider.?returned.?error|rate.?limit|too many requests|429|500|502|503|504|service.?unavailable|server.?error|internal.?error|network.?error|connection.?error|connection.?refused|connection.?lost|websocket.?closed|websocket.?error|other side closed|fetch failed|upstream.?connect|reset before headers|socket hang up|ended without|http2 request did not get a response|timed? out|timeout|terminated|retry delay/i;
let sawUiSession = false;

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

function queryBoundSeatContext(cwd: string, sessionId?: string): Promise<string | undefined> {
  return new Promise((resolve) => {
    let done = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let out = "";
    const finish = (value?: string) => {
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
        "pi",
        "--cwd",
        cwd,
        "--pid",
        String(process.pid),
        ...(handle ? ["--handle", handle] : []),
        ...(generation ? ["--generation", generation] : []),
        ...(sessionId ? ["--agent-session-id", sessionId] : []),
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
      timer.unref?.();
      child.stdout?.setEncoding("utf8");
      child.stdout?.on("data", (chunk: string) => {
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

// Serialize writes so a slow heartbeat cannot restore Working after agent_end.
const reportQueue: Array<Record<string, unknown>> = [];
let reportInFlight = false;

function orbitReport(payload: Record<string, unknown>): void {
  if (reportQueue.length >= 32) {
    if (payload.hook_event_name === "heartbeat") return;
    const redundant = reportQueue.findIndex(p => p.hook_event_name === "heartbeat");
    reportQueue.splice(Math.max(0, redundant), 1);
  }
  reportQueue.push(payload);
  drainReportQueue();
}

function drainReportQueue(): void {
  if (reportInFlight) return;
  const payload = reportQueue.shift();
  if (!payload) return;
  reportInFlight = true;
  let done = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const finish = () => {
    if (done) return;
    done = true;
    clearTimeout(timer);
    reportInFlight = false;
    drainReportQueue();
  };
  try {
    const body = { cwd: process.cwd(), ...payload };
    const handle = detectPaneHandle();
    const generation = detectTermdGeneration();
    const child = spawn(
      ORBIT_BIN,
      ["hook", "report", "--harness", "pi", "--pid", String(process.pid),
        ...(handle ? ["--handle", handle] : []),
        ...(generation ? ["--generation", generation] : [])],
      { stdio: ["pipe", "ignore", "ignore"], windowsHide: true },
    );
    timer = setTimeout(() => {
      try {
        child.kill("SIGKILL");
      } catch {
        // ignore
      }
      finish();
    }, REPORT_TIMEOUT_MS);
    timer.unref?.();
    child.once("error", finish);
    child.once("close", finish);
    if (child.stdin) {
      child.stdin.on("error", () => {});
      child.stdin.end(JSON.stringify(body));
    }
  } catch {
    finish(); // Never fail the Pi session.
  }
}

function extractUserMessageText(message: any): string {
  if (typeof message?.content === "string") return message.content;
  if (!Array.isArray(message?.content)) return "";
  return message.content
    .filter((block: any) => block?.type === "text" && typeof block.text === "string")
    .map((block: any) => block.text)
    .join("");
}

function retryableErrorMessage(event: any): string | undefined {
  if (
    event?.retryable === true ||
    event?.error?.retryable === true ||
    event?.reason?.retryable === true
  ) {
    return String(event?.error?.message ?? event?.reason?.message ?? "retryable error");
  }
  const messages = Array.isArray(event?.messages) ? event.messages : [];
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    const msg = messages[i];
    if (msg?.role === "assistant") {
      if (msg?.stopReason !== "error") return undefined;
      const text = String(msg?.errorMessage ?? "");
      return RETRYABLE_ERROR_RE.test(text) ? text || "retryable provider error" : undefined;
    }
  }
  return undefined;
}

export default function orbitSeatStatusExtension(pi: any): void {
  try {
    if (!pi || typeof pi.on !== "function") return;
    const shouldReportSession = (ctx: any): boolean => {
      const pid = String(process.pid);
      if (ctx?.hasUI === true) {
        sawUiSession = true;
      } else {
        const parent = process.env.ORBIT_PI_ROOT_PID;
        if (sawUiSession || (parent && parent !== pid) || ctx?.sessionManager?.getHeader?.()?.parentSession) return false;
      }
      process.env.ORBIT_PI_ROOT_PID = pid;
      return true;
    };
    let agentActive = false;
    let lastHeartbeatAt = 0;
    let currentSessionId: string | undefined;
    let pendingIdle: ReturnType<typeof setTimeout> | null = null;
    let retryTimer: ReturnType<typeof setTimeout> | null = null;

    let heartbeatTimer: ReturnType<typeof setInterval> | null = null;
    const stopHeartbeatTimer = () => {
      if (heartbeatTimer) clearInterval(heartbeatTimer);
      heartbeatTimer = null;
    };
    const startHeartbeatTimer = () => {
      heartbeatTimer = setInterval(() => {
        if (!agentActive) return stopHeartbeatTimer();
        lastHeartbeatAt = Date.now();
        orbitReport(withSession({ hook_event_name: "heartbeat" }));
      }, HEARTBEAT_TIMER_MS);
      heartbeatTimer.unref?.();
    };

    const clearTimers = () => {
      stopHeartbeatTimer();
      if (pendingIdle) {
        clearTimeout(pendingIdle);
        pendingIdle = null;
      }
      if (retryTimer) {
        clearTimeout(retryTimer);
        retryTimer = null;
      }
    };

    const refreshSessionId = (ctx: any) => {
      try {
        const id = ctx?.sessionManager?.getSessionId?.();
        if (typeof id === "string" && id.length > 0) currentSessionId = id;
      } catch {
        // ignore
      }
    };

    const withSession = (payload: Record<string, unknown>): Record<string, unknown> =>
      currentSessionId ? { session_id: currentSessionId, ...payload } : payload;

    pi.on("session_start", async (_event: any, ctx: any) => {
      if (!shouldReportSession(ctx)) return;
      refreshSessionId(ctx);
      clearTimers();
      // A `/reload` mid-turn replaces the extension without emitting another agent_start.
      agentActive = ctx?.isIdle?.() === false;
      if (agentActive) {
        lastHeartbeatAt = Date.now();
        startHeartbeatTimer();
      }
      orbitReport(
        withSession({
          hook_event_name: agentActive ? "agent_start" : "SessionStart",
        }),
      );
    });

    pi.on("before_agent_start", async (event: any, ctx: any) => {
      try {
        if (!shouldReportSession(ctx)) return;
        if (typeof event?.systemPrompt !== "string") return;
        if (event.systemPrompt.includes("[Orbit bound seat:")) return;
        refreshSessionId(ctx);
        const cwd = typeof ctx?.cwd === "string" && ctx.cwd.trim() ? ctx.cwd.trim() : process.cwd();
        const note = await queryBoundSeatContext(cwd, currentSessionId);
        if (!note) return;
        return { systemPrompt: `${event.systemPrompt}\n\n${note}` };
      } catch {
        // Never fail the Pi session.
      }
    });

    pi.on("agent_start", async (_event: any, ctx: any) => {
      if (!shouldReportSession(ctx)) return;
      refreshSessionId(ctx);
      clearTimers();
      agentActive = true;
      startHeartbeatTimer();
      lastHeartbeatAt = Date.now();
      orbitReport(withSession({ hook_event_name: "agent_start" }));
    });

    pi.on("message_start", async (event: any, ctx: any) => {
      if (!shouldReportSession(ctx) || event?.message?.role !== "user") return;
      if (!/^\s*\[Orbit (?:wake|notify)\b/.test(extractUserMessageText(event.message))) return;
      refreshSessionId(ctx);
      lastHeartbeatAt = Date.now();
      orbitReport(withSession({ hook_event_name: "wake_ack" }));
    });

    const heartbeat = (event: string) => {
      const now = Date.now();
      if (!agentActive || now - lastHeartbeatAt < HEARTBEAT_INTERVAL_MS) return;
      lastHeartbeatAt = now;
      orbitReport(withSession({ hook_event_name: event }));
    };
    pi.on("turn_start", async (_event: any, ctx: any) => {
      if (shouldReportSession(ctx)) heartbeat("turn_start");
    });
    pi.on("tool_execution_start", async (_event: any, ctx: any) => {
      if (shouldReportSession(ctx)) heartbeat("tool_execution_start");
    });

    pi.on("agent_end", async (event: any, ctx: any) => {
      if (!shouldReportSession(ctx)) return;
      if (!agentActive) return;
      agentActive = false;
      clearTimers();
      // Hold Working while Pi is about to auto-retry a retryable provider error.
      const retryMsg = retryableErrorMessage(event);
      if (retryMsg) {
        retryTimer = setTimeout(() => {
          retryTimer = null;
          orbitReport(withSession({ hook_event_name: "blocked", detail: retryMsg }));
        }, RETRY_GRACE_MS);
        retryTimer.unref?.();
        return;
      }
      pendingIdle = setTimeout(() => {
        pendingIdle = null;
        orbitReport(withSession({ hook_event_name: "agent_end" }));
      }, IDLE_DEBOUNCE_MS);
      pendingIdle.unref?.();
    });

    pi.on("session_before_compact", async (_event: any, ctx: any) => {
      if (!shouldReportSession(ctx)) return;
      refreshSessionId(ctx);
      orbitReport(withSession({ hook_event_name: "session_before_compact" }));
    });

    const compactResult = (failed: boolean, ctx: any) => {
      if (!shouldReportSession(ctx)) return;
      refreshSessionId(ctx);
      if (agentActive) lastHeartbeatAt = Date.now();
      orbitReport(withSession({
        hook_event_name: failed ? "session_compact_failed" : "session_compact",
        state: agentActive ? "working" : "idle",
      }));
    };
    pi.on("session_compact", async (_event: any, ctx: any) => compactResult(false, ctx));
    pi.on("session_compact_failed", async (_event: any, ctx: any) => compactResult(true, ctx));

    pi.on("session_shutdown", async (event: any, ctx: any) => {
      if (!shouldReportSession(ctx)) return;
      clearTimers();
      agentActive = false;
      // Only a clean `quit` counts as a session exit; reloads keep the seat live.
      if (event?.reason !== "quit") return;
      orbitReport(withSession({ hook_event_name: "session_shutdown" }));
    });
  } catch {
    // Never fail the Pi session.
  }
}
