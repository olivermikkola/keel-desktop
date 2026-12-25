export const ACCENT_MODES = ["sage", "copper", "ice"];
export const TONE_MODES = ["slate", "ink", "paper"];
export const DENSITY_MODES = ["cozy", "compact"];
export const TEXT_SIZES = ["small", "regular", "large"];

export const APPEARANCE_DEFAULTS = {
  accent: "sage",
  tone: "ink",
  density: "cozy",
  sidebar: true,
  textSize: "regular",
};

export function normalizeAppearance(raw = {}) {
  return {
    accent: ACCENT_MODES.includes(raw?.accent) ? raw.accent : APPEARANCE_DEFAULTS.accent,
    tone: TONE_MODES.includes(raw?.tone) ? raw.tone : APPEARANCE_DEFAULTS.tone,
    density: DENSITY_MODES.includes(raw?.density) ? raw.density : APPEARANCE_DEFAULTS.density,
    sidebar: typeof raw?.sidebar === "boolean" ? raw.sidebar : APPEARANCE_DEFAULTS.sidebar,
    textSize: TEXT_SIZES.includes(raw?.textSize) ? raw.textSize : APPEARANCE_DEFAULTS.textSize,
  };
}

export function formatRelativeTime(epochSecs, nowSecs = Math.floor(Date.now() / 1000)) {
  if (!Number.isFinite(epochSecs) || epochSecs <= 0) return "now";
  const diff = Math.max(0, Math.floor(nowSecs - epochSecs));
  if (diff < 60) return "now";
  if (diff < 3600) return `${Math.floor(diff / 60)}m`;
  if (diff < 86400) return `${Math.floor(diff / 3600)}h`;
  const days = Math.floor(diff / 86400);
  if (days < 30) return `${days}d`;
  return `${Math.floor(days / 30)}mo`;
}

export function parseDiffLines(diffText = "") {
  if (!diffText) return [];
  return diffText.split("\n").map((line) => {
    if (line.startsWith("--- ") || line.startsWith("+++ ") || line.startsWith("@@")) {
      return { kind: "meta", text: line };
    }
    if (line.startsWith("+")) {
      return { kind: "add", text: line };
    }
    if (line.startsWith("-")) {
      return { kind: "del", text: line };
    }
    return { kind: "ctx", text: line };
  });
}

/**
 * What an approval would change, from the tool's arguments: an edit's old/new
 * text, a new file's content, or a shell command. Returned as diff lines so the
 * approval card can show it instead of only "edit_file path".
 */
export function approvalPreview(args, maxLines = 24) {
  if (!args || typeof args !== "object") return [];
  const lines = (text, kind, sign) =>
    String(text).replace(/\n$/, "").split("\n").map((line) => ({ kind, text: `${sign}${line}` }));
  const oldText = args.old ?? args.old_string ?? args.search;
  const newText = args.new ?? args.new_string ?? args.replace;
  let out = [];
  if (typeof oldText === "string" && typeof newText === "string") {
    out = [...lines(oldText, "del", "-"), ...lines(newText, "add", "+")];
  } else if (typeof args.content === "string") {
    out = lines(args.content, "add", "+");
  } else if (typeof args.patch === "string" || typeof args.diff === "string") {
    out = parseDiffLines(args.patch ?? args.diff);
  } else if (typeof args.command === "string" && args.command.includes("\n")) {
    out = lines(args.command, "ctx", "");
  }
  if (out.length > maxLines) {
    const hidden = out.length - maxLines;
    out = [...out.slice(0, maxLines), { kind: "meta", text: `… ${hidden} more line${hidden === 1 ? "" : "s"}` }];
  }
  return out;
}

/**
 * Everything a connector would be sent, one "name: value" per line. Nothing is
 * left out or cut: the text may leave this computer, so it must be readable
 * before anyone allows it.
 */
export function connectorPreview(args) {
  if (!args || typeof args !== "object") return [];
  return Object.entries(args).flatMap(([name, value]) => {
    const text = typeof value === "string" ? value : JSON.stringify(value);
    return `${name}: ${text}`.split("\n").map((line) => ({ kind: "ctx", text: line }));
  });
}

/** The approval question. A command of several lines is listed in full right
 * below it, so the question does not repeat it. A command too long for that
 * list stays in the question: nobody should approve text they cannot see. */
export function approvalTitle({ summary = "", arguments: args } = {}) {
  const command = args?.command;
  if (typeof command !== "string" || !command.includes("\n")) return summary;
  if (approvalPreview(args).at(-1)?.kind === "meta") return summary;
  return `${summary.replace(command, "").trim()} · ${command.trim().split("\n").length} lines`;
}

/** A new paragraph before more text, unless there is none yet or one already. */
export function withParagraphBreak(text = "") {
  if (!String(text).trim() || text.endsWith("\n\n")) return text;
  return text + (text.endsWith("\n") ? "\n" : "\n\n");
}

export function filterModels(models = [], query = "", filter = "all") {
  const q = query.trim().toLowerCase();
  return models.filter((m) => {
    if (filter === "installed" && !m.installed) return false;
    if (filter === "gguf" && m.backend && m.backend !== "gguf") return false;
    if (!q) return true;
    const hay = `${m.name || ""} ${m.id || ""} ${m.detail || ""} ${m.quantization || ""}`.toLowerCase();
    return hay.includes(q);
  });
}

/** A model whose file stays in the user's own folder: Keel only remembers where it is. */
export function isLinkedModel(model, config) {
  const linked = config?.custom_model_paths?.[model?.id];
  return Boolean(linked) && linked === model.local_path;
}

/**
 * Plain "Fits / Tight / Won't fit" badge based on actual VRAM (discrete GPU)
 * or actual system RAM (NPU, unified memory, integrated GPU, or processor).
 */
export function modelFitBadge(
  modelBytes,
  systemRamGb,
  { vramTotalMib = 0, vramKind = "", target = "auto" } = {},
) {
  if (!Number.isFinite(modelBytes) || modelBytes <= 0) {
    return null;
  }
  const modelGb = modelBytes / (1024 * 1024 * 1024);
  const useDiscreteVram =
    target !== "npu" &&
    target !== "processor" &&
    vramKind === "discrete" &&
    Number.isFinite(vramTotalMib) &&
    vramTotalMib > 0;

  if (useDiscreteVram) {
    const vramGb = vramTotalMib / 1024;
    const vramLabel = `${vramGb >= 10 ? Math.round(vramGb) : vramGb.toFixed(1)} GB VRAM`;
    if (modelGb * 1.25 + 0.25 <= vramGb) {
      return { status: "Fits", tone: "good", detail: `Fits · ${vramLabel}` };
    }
    if (modelGb * 0.5 <= vramGb) {
      return { status: "Tight", tone: "warn", detail: `Tight · ${vramLabel}` };
    }
  }

  if (!Number.isFinite(systemRamGb) || systemRamGb <= 0) {
    return useDiscreteVram
      ? { status: "Won't fit", tone: "bad", detail: "Won't fit in VRAM" }
      : null;
  }

  const ramLabel = `${Math.round(systemRamGb)} GB RAM`;
  const scope = target === "npu" ? `${ramLabel} (NPU / unified)` : ramLabel;
  if (modelGb * 1.6 <= systemRamGb) {
    return { status: "Fits", tone: "good", detail: `Fits · ${scope}` };
  }
  if (modelGb * 1.15 <= systemRamGb) {
    return { status: "Tight", tone: "warn", detail: `Tight · ${scope}` };
  }
  return { status: "Won't fit", tone: "bad", detail: `Won't fit · ${scope}` };
}

export function modelFitLabel(modelBytes, systemRamGb, vramTotalMib = 0) {
  if (!Number.isFinite(modelBytes) || modelBytes <= 0) {
    return "";
  }
  const modelGb = modelBytes / (1024 * 1024 * 1024);
  if (Number.isFinite(vramTotalMib) && vramTotalMib > 0) {
    const vramGb = vramTotalMib / 1024;
    // Mirror hardware::model_fits_entirely cushion (weights + ~25% + margin).
    if (modelGb * 1.25 + 0.25 <= vramGb) return "Fits on graphics";
    if (modelGb * 0.5 <= vramGb) return "Tight on graphics";
  }
  if (!Number.isFinite(systemRamGb) || systemRamGb <= 0) {
    return "";
  }
  if (modelGb * 2.2 <= systemRamGb) return "Fits easily";
  if (modelGb * 1.4 <= systemRamGb) return "Tight fit";
  return "Heavy for your RAM";
}

export function formatBytes(bytes) {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let val = bytes;
  let idx = 0;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx += 1;
  }
  return `${val >= 10 || idx === 0 ? val.toFixed(0) : val.toFixed(1)} ${units[idx]}`;
}

export function countStagedEdits(edits = []) {
  let applied = 0;
  let pending = 0;
  let discarded = 0;
  for (const edit of edits) {
    if (edit.status === "applied") applied += 1;
    else if (edit.status === "pending") pending += 1;
    else if (edit.status === "discarded" || edit.status === "reverted") discarded += 1;
  }
  return { applied, pending, discarded };
}

export function shortPath(fullPath) {
  if (!fullPath) return "No folder";
  const parts = fullPath.replace(/\\/g, "/").split("/").filter(Boolean);
  if (parts.length <= 2) return fullPath;
  return `.../${parts.slice(-2).join("/")}`;
}

export function detectViewerForPreset(preset, files = []) {
  const onlyFiles = files.filter((f) => !f.endsWith("/"));
  const isWord = (f) => /\.docx$/i.test(f) && !f.includes("~$");
  const isExcel = (f) => /\.(xlsx|xlsm)$/i.test(f) && !f.includes("~$");
  if (preset === "websites") {
    return (
      onlyFiles.find((f) => f === "index.html") ||
      onlyFiles.find((f) => f.endsWith(".html")) ||
      null
    );
  }
  if (preset === "slides") {
    return (
      onlyFiles.find((f) => f === "slides.html") ||
      onlyFiles.find((f) => f.endsWith(".html")) ||
      null
    );
  }
  if (preset === "sheets") {
    return onlyFiles.find((f) => f.toLowerCase().endsWith(".csv")) || onlyFiles.find(isExcel) || null;
  }
  if (preset === "docs" || preset === "study") {
    return onlyFiles.find((f) => f.toLowerCase().endsWith(".md"))
      || (preset === "docs" && onlyFiles.find(isWord)) || null;
  }
  return (
    onlyFiles.find((f) => f === "index.html" || f === "slides.html") ||
    onlyFiles.find((f) => f.toLowerCase().endsWith(".md")) ||
    onlyFiles.find((f) => f.toLowerCase().endsWith(".csv")) ||
    onlyFiles.find(isExcel) ||
    onlyFiles.find(isWord) ||
    null
  );
}

export function formatTokenCount(count) {
  const n = Math.max(0, Math.round(Number(count) || 0));
  if (n >= 1000) {
    const k = n / 1000;
    if (k >= 10 || Math.abs(k - Math.round(k)) < 0.05) {
      return `${Math.round(k)}K`;
    }
    return `${k.toFixed(1)}K`;
  }
  return String(n);
}

export function formatContextMeter(usedTokens, contextSize) {
  const used = Math.max(0, Math.round(Number(usedTokens) || 0));
  const cap = Math.max(0, Math.round(Number(contextSize) || 0));
  if (used <= 0 || cap <= 0) return null;
  const fraction = Math.min(1, used / cap);
  const percent = Math.round(fraction * 100);
  return {
    label: `${formatTokenCount(used)} / ${formatTokenCount(cap)} (${percent}%)`,
    percent,
    isHigh: fraction >= 0.75,
  };
}

export function estimateSessionTokens(messages = []) {
  if (!Array.isArray(messages) || messages.length === 0) return 0;
  let chars = 0;
  let images = 0;
  for (const m of messages) {
    chars += (m?.content || "").length + (m?.thinking || "").length;
    for (const tc of m?.tool_calls || []) {
      chars += (tc?.result || "").length + 48;
    }
    for (const doc of m?.attachments || []) {
      chars += Math.min((doc?.text || "").length, 8000);
      if (doc?.image_data_url) images += 1;
    }
  }
  return Math.round(chars / 4) + messages.length * 12 + images * 768;
}

export function findReusableEmptySession(
  sessions = [],
  { currentSession = null, preset = "chat", workspacePath = null, projectId = null } = {},
) {
  const norm = (v) => v || null;
  const targetWs = norm(workspacePath);
  const targetProj = norm(projectId);
  if (
    currentSession &&
    (currentSession.messages?.length || 0) === 0 &&
    (currentSession.staged_edits?.length || 0) === 0 &&
    currentSession.app_preset === preset &&
    norm(currentSession.workspace_path) === targetWs &&
    norm(currentSession.project_id) === targetProj
  ) {
    return currentSession.id;
  }
  const match = (sessions || []).find(
    (s) =>
      s &&
      (s.message_count || 0) === 0 &&
      !s.pinned &&
      s.app_preset === preset &&
      norm(s.workspace_path) === targetWs &&
      norm(s.project_id) === targetProj,
  );
  return match ? match.id : null;
}

/** Add an edit, or replace the earlier version of the same edit. */
export function upsertStagedEdit(edits, edit) {
  const index = edits.findIndex((saved) => saved.id === edit.id);
  if (index < 0) edits.push(edit);
  else edits[index] = edit;
}

/**
 * Chats Keel may open by itself. Keelbot's job chats are only opened by a click:
 * they hold what a job read, and new chats would take over the job's folder.
 * Job chats made before the `scheduled` mark are known by their title.
 */
export function chatsToOpen(sessions) {
  return (Array.isArray(sessions) ? sessions : []).filter(
    (session) => session && !session.scheduled && !String(session.title || "").startsWith("Scheduled: "),
  );
}

export function pickInitialSession(sessions = [], initialWorkspace = null) {
  const list = chatsToOpen(sessions);
  if (initialWorkspace) {
    const matching = list.filter((s) => s && s.workspace_path === initialWorkspace);
    const nonChat = matching.find((s) => s.app_preset && s.app_preset !== "chat");
    if (nonChat) return nonChat.id;
    if (matching[0]) return matching[0].id;
    return null;
  }
  return list[0]?.id || null;
}

export function formatLiveTelemetry({
  location = "",
  messageCount = 0,
  took = "",
  tokensPerSec = 0,
  completionTokens = 0,
} = {}) {
  const parts = [location, `${Math.max(0, Number(messageCount) || 0)} messages`];
  if (took) parts.push(took);
  if (Number(tokensPerSec) > 0) parts.push(`${Number(tokensPerSec).toFixed(1)} tok/s`);
  if (Number(completionTokens) > 0) parts.push(`${Math.round(Number(completionTokens))} tokens`);
  return parts.filter(Boolean).join(" · ");
}

export function normalizeDownloadQueue(raw = null) {
  const items = Array.isArray(raw?.items)
    ? raw.items.filter((i) => i && typeof i.model_id === "string")
    : [];
  return {
    active_model_id: typeof raw?.active_model_id === "string" ? raw.active_model_id : null,
    paused: Boolean(raw?.paused),
    items,
  };
}

export function downloadQueueItemForModel(queue, modelId) {
  const norm = normalizeDownloadQueue(queue);
  return norm.items.find((i) => i.model_id === modelId) || null;
}

export function downloadQueueSummary(queue) {
  const norm = normalizeDownloadQueue(queue);
  if (!norm.items.length) return "";
  const active = norm.items.find((i) => i.status === "downloading");
  const waiting = norm.items.filter((i) => i.status === "queued").length;
  const paused = norm.items.filter((i) => i.status === "paused").length;
  const failed = norm.items.filter((i) => i.status === "failed").length;
  if (norm.paused) {
    const count = norm.items.length;
    return `Downloads paused (${count} ${count === 1 ? "model" : "models"} in queue)`;
  }
  if (active) {
    return waiting > 0
      ? `Downloading ${active.name} · ${waiting} more queued`
      : `Downloading ${active.name}`;
  }
  if (waiting > 0) {
    return `${waiting} ${waiting === 1 ? "model" : "models"} queued`;
  }
  if (paused > 0) {
    return `${paused} ${paused === 1 ? "download" : "downloads"} paused`;
  }
  if (failed > 0) {
    return `${failed} ${failed === 1 ? "download" : "downloads"} failed`;
  }
  return "";
}

export function reduceSubagentEvent(active = [], event) {
  const list = Array.isArray(active) ? [...active] : [];
  if (!event || !event.type) return list;
  const label = String(event.label || "").trim() || "Subagent";
  if (event.type === "subagent_start") {
    list.push(label);
    return list;
  }
  if (event.type === "subagent_end") {
    const idx = list.indexOf(label);
    if (idx !== -1) {
      list.splice(idx, 1);
    } else if (list.length > 0) {
      list.shift();
    }
    return list;
  }
  return list;
}

export function formatActiveSubagentsSummary(active = []) {
  const list = Array.isArray(active) ? active.filter(Boolean) : [];
  if (!list.length) return "";
  if (list.length === 1) return `1 worker · ${list[0]}`;
  return `${list.length} workers running`;
}
