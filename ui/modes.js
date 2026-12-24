// Presets are persisted on sessions, so old `general` threads remain Work threads.
export const MODES = {
  chat: { preset: "chat", title: "Chat", placeholder: "Ask anything, explore an idea, or write together…" },
  work: { preset: "general", title: "Work", placeholder: "What would you like to get done in this folder?" },
  code: { preset: "code", title: "Code", placeholder: "Describe a change, ask about the code, or fix a bug…" },
};

export function modeForPreset(preset) {
  if (preset === "chat") return "chat";
  if (preset === "code") return "code";
  return "work";
}

export function isRuntimeLive(runtime) {
  return ["running", "external"].includes(runtime?.state);
}

export function promptBlockReason(session, runtime, workspace, harnessMode = "keel") {
  if (!session) return "Start a conversation first.";
  const mode = modeForPreset(session.app_preset);
  if (mode !== "chat" && !workspace) return "Choose a folder to use Work or Code.";
  if (mode === "code" && !["keel", "keel-cli"].includes(harnessMode)) return null;
  if (!isRuntimeLive(runtime)) return "Choose a model in Models to get started.";
  return null;
}

/** Keel CLI tool sets for Code mode (`keel --profile`). */
export const CODE_PROFILES = [
  { id: "minimal", label: "Minimal: core file and shell tools only" },
  { id: "standard", label: "Standard: adds planning, checkpoints, code navigation and MCP" },
  { id: "full", label: "Full: every Keel Code tool (default)" },
];

export function codeProfileOptions(selected) {
  const current = CODE_PROFILES.some((p) => p.id === selected) ? selected : "full";
  return CODE_PROFILES
    .map((p) => `<option value="${p.id}"${p.id === current ? " selected" : ""}>${p.label}</option>`)
    .join("");
}

const CONVERSATION_VIEWS = ["chat", "work", "code"];

/**
 * Which top bar controls make sense right now. Folder, engine, inspector and
 * publishing belong to an open conversation, not to Home, Library or Models.
 */
export function topbarControls({ view, mode, hasFolder = false, hasEdits = false }) {
  const talking = CONVERSATION_VIEWS.includes(view);
  return {
    folder: talking && mode !== "chat" && hasFolder,
    engine: talking && mode === "code",
    threadSettings: talking,
    edits: talking && mode !== "chat" && hasEdits,
    publish: talking && mode === "code" && hasFolder,
    inspector: talking && mode !== "chat",
  };
}

const TOOL_VERBS = {
  read_file: "Read",
  list_files: "Look in",
  list_dir: "Look in",
  glob: "Find files",
  search_files: "Search",
  grep: "Search",
  run_sql: "Query",
  run_shell: "Run",
  shell: "Run",
  propose_edit: "Edit",
  edit_file: "Edit",
  patch_file: "Edit",
  create_file: "Create",
  edit_workbook: "Edit",
  write_file: "Write",
  delete_file: "Delete",
  rename_file: "Rename",
  web_search: "Search web",
};

// Steps that take no file or command: the whole label.
const TOOL_PHRASES = {
  todo_write: "Update the plan",
  vfs_status: "Check waiting file changes",
  vfs_diff: "Look at waiting file changes",
  vfs_commit: "Save waiting file changes",
  vfs_rollback: "Drop waiting file changes",
  test_run: "Run the tests",
};

/** Connector tools arrive as mcp__<connector>__<tool>. */
export function isConnectorTool(name) {
  return /^mcp__.+?__.+/.test(String(name || ""));
}

/**
 * " · lines 120–179" when only part of a file was read. Keel's own tool takes
 * start_line/end_line, Keel Code's takes offset/limit.
 */
function readRange(args) {
  const from = Number(args.start_line ?? args.offset) || 1;
  const to = Number(args.end_line) || (Number(args.limit) ? from + Number(args.limit) - 1 : 0);
  if (to) return ` · lines ${from}–${to}`;
  return from > 1 ? ` · from line ${from}` : "";
}

/** A search that worked but found nothing must not look like a success. */
export function foundNothing(name, result) {
  return ["grep", "search_files", "glob"].includes(name) && /^no matches\b/i.test(String(result || "").trim());
}

/** "40 s", "2 min 5 s". Nothing for the first seconds, when it would only flicker. */
function timeUsed(seconds) {
  const n = Math.floor(Number(seconds) || 0);
  if (n < 5) return "";
  return n < 60 ? `${n} s` : `${Math.floor(n / 60)} min ${n % 60} s`;
}

/**
 * One line that says how far a running job is: the part of the model's own plan
 * it works on, how many steps are done, and the time used.
 */
export function runProgress({ tools = [], plan = [], seconds = 0 } = {}) {
  const steps = tools.filter((tool) => tool.name !== "todo_write");
  const done = steps.filter((tool) => tool.result !== null).length;
  const open = plan.findIndex((part) => part.status === "in_progress");
  const now = open >= 0 ? open : plan.findIndex((part) => part.status !== "completed");
  let what = "Getting your AI ready…";
  if (now >= 0) what = `Part ${now + 1} of ${plan.length}: ${plan[now].description}`;
  else if (plan.length) what = "Finishing…";
  else if (steps.some((tool) => tool.result === null)) what = "Working…";
  else if (tools.length) what = "Thinking about the next step…";
  return [what, done && `${done} step${done === 1 ? "" : "s"} done`, timeUsed(seconds)]
    .filter(Boolean)
    .join(" · ");
}

/** Plain words for a tool step: "Search updated_at in ui", "Look in this folder". */
export function toolStepLabel(name, args = {}) {
  if (TOOL_PHRASES[name]) return { verb: TOOL_PHRASES[name], target: "" };
  const verb = TOOL_VERBS[name] || String(name || "Tool").replaceAll("_", " ");
  if (isConnectorTool(name)) {
    const [, connector, ...tool] = name.split("__");
    return { verb: `Use ${connector}`, target: tool.join("__") };
  }
  const place = args.path || args.rel_path || args.dir || "";
  if (["grep", "search_files", "glob"].includes(name)) {
    const what = args.pattern || args.query || "";
    const where = place && place !== "." && what ? ` in ${place}` : "";
    return { verb, target: what ? `${what}${where}` : place };
  }
  if (verb === "Look in" && (!place || place === ".")) return { verb, target: "this folder" };
  if (name === "read_file" && place) return { verb, target: `${place}${readRange(args)}` };
  return { verb, target: place || args.pattern || args.query || args.command || "" };
}
