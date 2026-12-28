// Pure helpers for first-run: download progress, plain-language errors, and
// which installed model a message should start. No DOM access, so they run in `node --test`.
import { formatBytes } from "./state.js";

const SAMPLE_WINDOW_MS = 6000;

export function formatEta(seconds) {
  if (!Number.isFinite(seconds) || seconds < 0) return "";
  if (seconds < 45) return "less than a minute";
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `about ${Math.max(minutes, 1)} min`;
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest ? `about ${hours} h ${rest} min` : `about ${hours} h`;
}

export function formatSpeed(bytesPerSecond) {
  return Number.isFinite(bytesPerSecond) && bytesPerSecond > 0 ? `${formatBytes(bytesPerSecond)}/s` : "";
}

/**
 * Combines the runner and model downloads into one bar with a speed and a time left.
 * `expected` seeds the totals from the setup plan so the bar is honest before the first byte.
 */
export function createProgressTracker(expected = {}) {
  const parts = new Map();
  for (const [id, total] of Object.entries(expected)) parts.set(id, { downloaded: 0, total: total || 0, done: total === 0 });
  let samples = [];
  return {
    update(progress, nowMs = Date.now()) {
      const previous = parts.get(progress.model_id) || { downloaded: 0, total: 0, done: false };
      const total = progress.total_bytes || previous.total || 0;
      parts.set(progress.model_id, {
        downloaded: progress.done ? Math.max(total, progress.downloaded_bytes) : progress.downloaded_bytes,
        total: progress.done ? Math.max(total, progress.downloaded_bytes) : total,
        done: Boolean(progress.done),
      });
      const sum = [...parts.values()].reduce((n, p) => n + p.downloaded, 0);
      samples.push({ t: nowMs, sum });
      samples = samples.filter((s) => nowMs - s.t <= SAMPLE_WINDOW_MS);
    },
    snapshot() {
      const values = [...parts.values()];
      const downloaded = values.reduce((n, p) => n + p.downloaded, 0);
      const total = values.reduce((n, p) => n + Math.max(p.total, p.downloaded), 0);
      let bytesPerSecond = 0;
      if (samples.length >= 2) {
        const first = samples[0];
        const last = samples[samples.length - 1];
        const seconds = (last.t - first.t) / 1000;
        if (seconds >= 1) bytesPerSecond = Math.max(0, (last.sum - first.sum) / seconds);
      }
      const remaining = Math.max(0, total - downloaded);
      return {
        downloaded,
        total,
        fraction: total > 0 ? Math.min(1, downloaded / total) : 0,
        bytesPerSecond,
        etaSeconds: bytesPerSecond > 0 ? remaining / bytesPerSecond : null,
      };
    },
  };
}

export const SETUP_STEPS = [
  { id: "runner", label: "Getting Keel's engine" },
  { id: "model", label: "Downloading your AI" },
  { id: "start", label: "Waking it up" },
];

/** Marks each step done, active or waiting for the current stage. */
export function stepStates(stage) {
  const index = SETUP_STEPS.findIndex((s) => s.id === stage);
  return SETUP_STEPS.map((step, i) => ({ ...step, state: index < 0 ? "waiting" : i < index ? "done" : i === index ? "active" : "waiting" }));
}

/** Turns a raw backend error into something a non-technical person can act on. */
export function friendlySetupError(raw) {
  const text = String(raw ?? "");
  const detail = text.replace(/^Error:\s*/i, "").slice(0, 300);
  if (/no space|disk (is )?full|ENOSPC|not enough (disk )?space/i.test(text)) {
    return { message: "Your disk is full, so the download couldn't finish. Free up a few GB, then try again.", retry: true, existing: false, detail };
  }
  if (/needs a system library/i.test(text)) {
    return { message: detail, retry: true, existing: false, detail: "" };
  }
  if (/sha-?256|checksum|did not match|mismatch/i.test(text)) {
    return { message: "The download didn't pass Keel's safety check, so it was thrown away. Try again to get a clean copy.", retry: true, existing: false, detail };
  }
  if (/not available for this platform|Automatic setup is not available/i.test(text)) {
    return { message: "Automatic setup isn't available on this computer yet. If you already use Ollama or LM Studio, connect it instead.", retry: false, existing: true, detail };
  }
  if (/network|dns|resolve|connect|timed? ?out|error sending request|offline|unreachable|tls|certificate/i.test(text)) {
    return { message: "Keel couldn't reach the download server. Check your internet connection, then try again. Anything already downloaded is kept.", retry: true, existing: false, detail };
  }
  return { message: "Something went wrong while setting up. Trying again usually fixes it.", retry: true, existing: false, detail };
}

/** Turns a raw runtime/chat error into plain language without leaking URLs, ports, or engine names. */
export function friendlyRuntimeError(raw) {
  const text = String(raw ?? "").replace(/^Error:\s*/i, "").replace(/^Runtime error:\s*/i, "").trim();
  if (!text) return "Something went wrong while replying. Try sending your message again.";
  if (/needs a system library/i.test(text)) return text;
  if (/no space|disk (is )?full|ENOSPC|not enough (disk )?space/i.test(text)) {
    return "Your disk is full. Free up a few GB, then try again.";
  }
  if (/out of memory|enough free memory|failed to allocate|bad_alloc/i.test(text)) {
    return "This computer doesn't have enough free memory for this model. Try a lighter model in Models.";
  }
  if (/(sha-?256|checksum) (mismatch|did not match)/i.test(text)) {
    return "The download didn't pass Keel's safety check, so it was thrown away. Try again to get a clean copy.";
  }
  // Documents, keys and other files can be damaged too, and say so themselves.
  if (/\b(model|gguf)\b/i.test(text) && /damaged|corrupt|incomplete|not a valid local model/i.test(text)) {
    return "This model file looks damaged. Open Models and click Repair to download a clean copy.";
  }
  if (/127\.0\.0\.1|localhost|\/v1\/chat\/completions|could not reach model endpoint|connection refused/i.test(text)) {
    return "Your AI stopped responding. Try sending your message again, or pick another model.";
  }
  if (/error sending request|dns error/i.test(text)) {
    return "Keel couldn't reach the internet. Check your connection, then try again.";
  }
  if (/^MCP request timed out/i.test(text)) {
    return "The connector took too long to answer. Try again, or turn it off in Connectors.";
  }
  if (/^(shell command|arena view) timed out/i.test(text)) return text;
  if (/llama-server|llama\.cpp|model runner exited|exit status/i.test(text)) {
    return "This model couldn't start on this computer. Try a lighter model in Models.";
  }
  if (/timed? ?out/i.test(text)) {
    return "Your AI took too long to respond. Try again, or switch to a lighter model in Models.";
  }
  return text;
}

/** Plain-language tier label for a model card; never exposes quant names or file formats. */
export function modelTierLabel(model, suggestedId) {
  if (model?.damaged) return "Needs repair";
  if (model?.checkPassed === false) return "Didn't pass the check";
  if (suggestedId && model?.id === suggestedId) return "Good fit";
  switch (model?.tier) {
    case "fast": return "Fast";
    case "balanced": return "Recommended";
    case "desktop": return "Most capable";
    case "custom": return "Your file";
    default: return "";
  }
}

/** Everyday labels for where the model runs. No engine or chip names. */
export function speedSettingsCopy() {
  return {
    where: "Where should the model run?",
    whereOptions: [
      ["auto", "Automatic"],
      ["graphics", "Graphics chip"],
      ["processor", "Processor"],
    ],
    runTargetGuide: [
      {
        key: "graphics",
        title: "Fastest (Graphics card)",
        detail: "Best speed, uses more power and fans.",
      },
      {
        key: "npu",
        title: "Quiet / Battery (AMD NPU via FastFlowLM)",
        detail: "Cooler, keeps graphics free, usually slower decode.",
      },
      {
        key: "processor",
        title: "Fallback (Processor)",
        detail: "Works on any computer when graphics or NPU isn't used.",
      },
    ],
    share: "How much of the model sits on the graphics chip?",
    shareOptions: [
      ["auto", "Automatic"],
      ["full", "All of it"],
      ["partial", "Some of it"],
    ],
    later: "The next message uses this. Keel keeps the model loaded until you change it.",
  };
}

/** Formats a real measured decode speed from a model check (empty if absent). */
export function formatMeasuredSpeed(tps) {
  const n = Number(tps);
  if (!Number.isFinite(n) || n <= 0) return "";
  return n >= 10 ? `${Math.round(n)} tok/s` : `${n.toFixed(1)} tok/s`;
}

/** Status-line phrase for the previous reply. Empty when there isn't one yet. */
export function answerTimePhrase(seconds) {
  const n = Math.round(Number(seconds));
  if (!Number.isFinite(n) || n < 1) return "";
  if (n < 120) return `last answer took ${n} second${n === 1 ? "" : "s"}`;
  return `last answer took ${Math.round(n / 60)} minutes`;
}

export function modelCheckIntro() {
  return "Three short questions: a saved preference, a number in a note, and a question the note does not answer.";
}

/** Which installed model a message should start, or null when one is already live. */
export function modelToWake(bootstrap) {
  if (!bootstrap || bootstrap.config?.external_base_url) return null;
  if (!["stopped", "error"].includes(bootstrap.runtime?.state)) return null;
  const wanted = bootstrap.config?.selected_model_id;
  const failed = (id) => bootstrap.model_checks?.[id]?.passed === false;
  const installed = (bootstrap.models || []).filter((m) => m.installed && !m.damaged);
  const healthy = installed.filter((m) => !failed(m.id));
  const pool = healthy.length ? healthy : installed;
  const chosen =
    pool.find((m) => m.id === wanted) ||
    pool.find((m) => m.id === bootstrap.offered_model_id) ||
    pool.find((m) => m.tier !== "desktop") ||
    pool[0];
  return chosen ? chosen.id : null;
}

/** First-run means: no flag, nothing installed, nothing connected. */
// A setup request from outside the app (KeelOS Welcome) names the model the
// person agreed to download. Only the two models guided setup offers qualify.
export function setupChoiceFor(plan, requestedId) {
  if (!plan?.recommended_model) return null;
  if (!requestedId || requestedId === plan.recommended_model.id) return "recommended";
  if (plan.fast_model && requestedId === plan.fast_model.id) return "fast";
  return null;
}

export function isFirstRun(storageValue, bootstrap) {
  if (storageValue === "1") return false;
  if (!bootstrap) return true;
  if (["running", "external"].includes(bootstrap.runtime?.state)) return false;
  return !(bootstrap.models || []).some((m) => m.installed && !m.damaged);
}

/** Dot color for the AI status: a connected server that is gone is not green. */
export function runtimeDotClass(runtime) {
  return runtime?.state === "external" && runtime.error ? "error" : runtime?.state || "stopped";
}

/** What an unfinished reply is called; "partial" only when something is there besides the reason. */
export function unfinishedReplyNote(msg) {
  const word = msg.status === "stopped" ? "stopped" : "interrupted";
  const partial = msg.tool_calls?.length || msg.thinking || String(msg.content || "").trim().includes("\n\n");
  return `Reply ${word}${partial ? " · partial answer kept" : ""}`;
}

export function modelLocation(runtime) {
  if (runtime?.state === "running") return "On this computer";
  try {
    const parsed = new URL(runtime?.base_url);
    const host = parsed.hostname.toLowerCase();
    if (host === "localhost" || host === "[::1]" || /^127(?:\.\d{1,3}){3}$/.test(host)) {
      if (runtime?.external_backend === "fastflowlm" || parsed.port === "52625") {
        return "Local NPU (FastFlowLM)";
      }
      return "Local model server";
    }
  } catch { /* An invalid address cannot be confirmed as local. */ }
  return "Leaves this computer";
}

export function isRemoteModelServer(address) {
  return modelLocation({ state: "external", base_url: address }) === "Leaves this computer";
}

/**
 * Connected Models chrome (pill / switcher / inspector): keep location + cost
 * language once an external endpoint is live. Remote (non-loopback) includes the
 * same cost phrase as serverDataNotice; loopback stays on-this-computer only.
 */
export function connectedExternalLocation(runtime) {
  if (runtime?.state !== "external") return modelLocation(runtime);
  const address = runtime?.base_url || "";
  if (isRemoteModelServer(address)) {
    return "Leaves this computer · may incur provider cost";
  }
  return modelLocation(runtime);
}

/**
 * Settings copy while Keel is connected to the user's own AI app: the graphics
 * chip / processor choice belongs to that app, so don't claim where it runs.
 */
export function externalRunWhereNote(address) {
  const where = String(address || "").trim() || "your own AI app";
  return `Keel is connected to ${escapeText(where)}. That app decides whether the model uses the graphics chip or the processor. These choices come back when Keel runs its own model.`;
}

function escapeText(value) {
  return value.replace(/[&<>"']/g, (ch) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[ch]);
}

export function serverDataNotice(address) {
  return isRemoteModelServer(address)
    ? `${connectedExternalLocation({ state: "external", base_url: address })}. Keel sends prompts and relevant files to this server.`
    : "Keel sends prompts and relevant files to the model server on this computer.";
}

/** Only a server elsewhere can cost money; one on this computer never bills. */
export function billingNote(address) {
  return isRemoteModelServer(address)
    ? "Billed by that provider on your own key. Keel does not see or track your spending."
    : "";
}

export function assistantStatus({ runtime, waking, setup }) {
  if (setup?.busy) return { key: "setup", label: `Setting up… ${Math.round((setup.fraction || 0) * 100)}%` };
  if (setup?.paused) return { key: "paused", label: "Download paused" };
  if (waking) return { key: "waking", label: "Waking up your AI…" };
  switch (runtime?.state) {
    case "running": return { key: "ready", label: "Ready" };
    case "external":
      return runtime.error ? { key: "error", label: "Not reachable" } : { key: "ready", label: "Connected" };
    case "error": return { key: "error", label: "Needs attention" };
    default: return { key: "off", label: "Off" };
  }
}
