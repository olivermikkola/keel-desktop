import assert from "node:assert/strict";
import test from "node:test";
import { parseCsv, parseStudyDeck, renderMarkdown } from "../markdown.js";
import {
  ACCENT_MODES,
  approvalPreview,
  approvalTitle,
  connectorPreview,
  withParagraphBreak,
  APPEARANCE_DEFAULTS,
  DENSITY_MODES,
  TONE_MODES,
  countStagedEdits,
  isLinkedModel,
  detectViewerForPreset,
  estimateSessionTokens,
  filterModels,
  findReusableEmptySession,
  formatBytes,
  formatContextMeter,
  formatActiveSubagentsSummary,
  formatLiveTelemetry,
  formatRelativeTime,
  modelFitBadge,
  modelFitLabel,
  normalizeAppearance,
  parseDiffLines,
  chatsToOpen,
  pickInitialSession,
  upsertStagedEdit,
  reduceSubagentEvent,
  shortPath,
} from "../state.js";

test("formats byte sizes cleanly", () => {
  assert.equal(formatBytes(0), "0 B");
  assert.equal(formatBytes(1024), "1.0 KB");
  assert.equal(formatBytes(15 * 1024 * 1024), "15 MB");
});

test("counts staged edits by status", () => {
  const counts = countStagedEdits([
    { status: "applied" },
    { status: "pending" },
    { status: "pending" },
    { status: "discarded" },
  ]);
  assert.deepEqual(counts, { applied: 1, pending: 2, discarded: 1 });
});

test("detects viewer file for each preset", () => {
  const files = ["src/", "src/app.js", "index.html", "sales.csv", "notes.md", "slides.html"];
  assert.equal(detectViewerForPreset("websites", files), "index.html");
  assert.equal(detectViewerForPreset("slides", files), "slides.html");
  assert.equal(detectViewerForPreset("sheets", files), "sales.csv");
  assert.equal(detectViewerForPreset("sheets", ["~$Kulut.xlsx", "Kulut.xlsx"]), "Kulut.xlsx");
  assert.equal(detectViewerForPreset("docs", ["~$rjous.docx", "Tarjous.docx"]), "Tarjous.docx");
  assert.equal(detectViewerForPreset("docs", ["Tarjous.docx", "notes.md"]), "notes.md");
  assert.equal(detectViewerForPreset("docs", files), "notes.md");
  assert.equal(shortPath("/home/user/projects/keel-desktop"), ".../projects/keel-desktop");
});

test("escapes HTML in markdown renderer", () => {
  const html = renderMarkdown("# Title\n\nHello <script>alert(1)</script> **world**");
  assert.match(html, /<h1>Title<\/h1>/);
  assert.ok(!html.includes("<script>"));
  assert.match(html, /&lt;script&gt;alert\(1\)&lt;\/script&gt;/);
  assert.match(html, /<strong>world<\/strong>/);
});

test("parses quoted CSV rows and study flashcards", () => {
  const rows = parseCsv('name,note\n"Cafe, North",42\nTea,10');
  assert.equal(rows.length, 3);
  assert.deepEqual(rows[1], ["Cafe, North", "42"]);

  const deck = parseStudyDeck(
    "# Space Quiz\n\nQ: Closest planet to the Sun?\n- Venus\n- Mercury\nA: Mercury\n",
  );
  assert.equal(deck.title, "Space Quiz");
  assert.equal(deck.cards.length, 1);
  assert.deepEqual(deck.cards[0].choices, ["Venus", "Mercury"]);
  assert.equal(deck.cards[0].answer, "Mercury");
});

test("formats relative timestamps concisely", () => {
  const base = 1_700_000_000;
  assert.equal(formatRelativeTime(0, base), "now");
  assert.equal(formatRelativeTime(base - 25, base), "now");
  assert.equal(formatRelativeTime(base - 300, base), "5m");
  assert.equal(formatRelativeTime(base - 7200, base), "2h");
  assert.equal(formatRelativeTime(base - 86400, base), "1d");
  assert.equal(formatRelativeTime(base - 40 * 86400, base), "1mo");
});

test("normalizes appearance settings", () => {
  assert.deepEqual(ACCENT_MODES, ["sage", "copper", "ice"]);
  assert.deepEqual(TONE_MODES, ["slate", "ink", "paper"]);
  assert.deepEqual(DENSITY_MODES, ["cozy", "compact"]);
  assert.deepEqual(APPEARANCE_DEFAULTS, {
    accent: "sage",
    tone: "ink",
    density: "cozy",
    sidebar: true,
    textSize: "regular",
  });
  assert.deepEqual(
    normalizeAppearance({
      accent: "copper",
      tone: "ink",
      density: "compact",
      sidebar: false,
      textSize: "large",
    }),
    {
      accent: "copper",
      tone: "ink",
      density: "compact",
      sidebar: false,
      textSize: "large",
    },
  );
  assert.deepEqual(
    normalizeAppearance({ accent: "bogus", tone: "x", density: "y", sidebar: "nope", textSize: null }),
    APPEARANCE_DEFAULTS,
  );
});

test("parses diff lines and filters models", () => {
  const diff = parseDiffLines("--- index.html\n+++ index.html\n@@\n- <p>old</p>\n+ <p>new</p>\n ctx");
  assert.deepEqual(
    diff.map((d) => d.kind),
    ["meta", "meta", "meta", "del", "add", "ctx"],
  );

  const models = [
    { id: "minicpm5", name: "MiniCPM5 · 2B", quantization: "Q4_K_M", detail: "Fast local", installed: true },
    { id: "qwen3", name: "Qwen3-Coder", quantization: "Q4_K_M", detail: "Coding", installed: false },
  ];
  assert.equal(filterModels(models, "", "all").length, 2);
  assert.equal(filterModels(models, "", "installed").length, 1);
  assert.equal(filterModels(models, "qwen", "all")[0].id, "qwen3");
});

test("estimates model RAM fit clearly", () => {
  const gb = 1024 * 1024 * 1024;
  assert.equal(modelFitLabel(2 * gb, 16), "Fits easily");
  assert.equal(modelFitLabel(4 * gb, 8), "Tight fit");
  assert.equal(modelFitLabel(8 * gb, 8), "Heavy for your RAM");
  assert.equal(modelFitLabel(0, 16), "");
  assert.equal(modelFitLabel(2 * gb, 16, 8192), "Fits on graphics");
  assert.equal(modelFitLabel(4 * gb, 16, 3072), "Tight on graphics");
  assert.equal(modelFitLabel(8 * gb, 32, 2048), "Fits easily");

  // Plain Fits / Tight / Won't fit badge uses VRAM for discrete GPU and RAM for NPU/unified memory.
  assert.equal(modelFitBadge(20 * gb, 62, { vramTotalMib: 0, target: "npu" }).status, "Fits");
  assert.match(modelFitBadge(20 * gb, 62, { vramTotalMib: 0, target: "npu" }).detail, /62 GB RAM \(NPU \/ unified\)/);
  assert.equal(modelFitBadge(12 * gb, 16, { vramTotalMib: 0, target: "npu" }).status, "Tight");
  assert.equal(modelFitBadge(20 * gb, 16, { vramTotalMib: 0, target: "npu" }).status, "Won't fit");
  assert.equal(modelFitBadge(4 * gb, 32, { vramTotalMib: 8192, vramKind: "discrete" }).status, "Fits");
  assert.match(modelFitBadge(4 * gb, 32, { vramTotalMib: 8192, vramKind: "discrete" }).detail, /8\.0 GB VRAM/);
  assert.equal(modelFitBadge(6 * gb, 8, { vramTotalMib: 4096, vramKind: "discrete" }).status, "Tight");
  assert.equal(modelFitBadge(0, 16), null);
});

test("formats live context window meter and estimates session tokens", () => {
  assert.equal(formatContextMeter(0, 8192), null);
  assert.equal(formatContextMeter(1200, 0), null);
  assert.deepEqual(formatContextMeter(2400, 8192), {
    label: "2.4K / 8.2K (29%)",
    percent: 29,
    isHigh: false,
  });
  assert.deepEqual(formatContextMeter(13000, 16384), {
    label: "13K / 16K (79%)",
    percent: 79,
    isHigh: true,
  });

  assert.equal(estimateSessionTokens([]), 0);
  const est = estimateSessionTokens([
    { role: "user", content: "Hello world".repeat(40), attachments: [{ text: "abc".repeat(100) }] },
    { role: "assistant", content: "Sure thing".repeat(20) },
  ]);
  assert.ok(est > 150 && est < 400, `unexpected estimate ${est}`);
});

test("reuses an untouched empty session with matching preset, folder, and project", () => {
  const current = {
    id: "cur-empty",
    app_preset: "chat",
    workspace_path: null,
    project_id: null,
    messages: [],
    staged_edits: [],
  };
  assert.equal(
    findReusableEmptySession([], { currentSession: current, preset: "chat" }),
    "cur-empty",
  );
  assert.equal(
    findReusableEmptySession(
      [
        { id: "used", app_preset: "work", workspace_path: "/p", project_id: null, message_count: 2 },
        { id: "empty-work", app_preset: "work", workspace_path: "/p", project_id: null, message_count: 0 },
      ],
      { currentSession: current, preset: "work", workspacePath: "/p" },
    ),
    "empty-work",
  );
  assert.equal(
    findReusableEmptySession(
      [{ id: "pinned-empty", app_preset: "chat", workspace_path: null, project_id: null, message_count: 0, pinned: true }],
      { currentSession: { ...current, messages: [{ id: "m1" }] }, preset: "chat" },
    ),
    null,
  );
});

test("picks initial session matching startup workspace when provided", () => {
  const sessions = [
    { id: "recent-other", app_preset: "general", workspace_path: "/other" },
    { id: "ws-chat", app_preset: "chat", workspace_path: "/target" },
    { id: "ws-work", app_preset: "general", workspace_path: "/target" },
  ];
  assert.equal(pickInitialSession(sessions, null), "recent-other");
  assert.equal(pickInitialSession(sessions, "/target"), "ws-work");
  assert.equal(pickInitialSession(sessions, "/new-folder"), null);
});

test("Keel does not open a Keelbot job's chat by itself", () => {
  const sessions = [
    { id: "job", title: "Renamed", scheduled: true, app_preset: "general", workspace_path: "/reports" },
    { id: "old-job", title: "Scheduled: Folder check", app_preset: "general", workspace_path: "/reports" },
    { id: "mine", title: "Scheduled maintenance", app_preset: "general", workspace_path: "/target" },
  ];
  assert.deepEqual(chatsToOpen(sessions).map((s) => s.id), ["mine"]);
  assert.equal(pickInitialSession(sessions, null), "mine");
  assert.equal(pickInitialSession(sessions, "/reports"), null);
  assert.deepEqual(chatsToOpen(undefined), []);
});

test("preserves speed and token counts in live telemetry status line", () => {
  assert.equal(
    formatLiveTelemetry({
      location: "On this computer",
      messageCount: 4,
      took: "2.3s",
      tokensPerSec: 34.56,
      completionTokens: 120,
    }),
    "On this computer · 4 messages · 2.3s · 34.6 tok/s · 120 tokens",
  );
  assert.equal(
    formatLiveTelemetry({
      location: "Leaves this computer",
      messageCount: 2,
    }),
    "Leaves this computer · 2 messages",
  );
});

test("approval cards show a long command once, and never hide part of it", () => {
  const ask = (command) => approvalTitle({ summary: `Run ${command}`, arguments: { command } });
  assert.equal(ask("ls -la"), "Run ls -la");
  assert.equal(ask("cd ui\nnode --test\n"), "Run · 2 lines");
  const long = Array.from({ length: 40 }, (_, i) => `echo ${i}`).join("\n");
  assert.ok(ask(long).includes("echo 39"));
});

test("approval card shows what an edit would change", () => {
  // Keel Code's edit_file arguments, as forwarded from ACP rawInput.
  const edit = approvalPreview({ path: "runtime.rs", old: "a\nb\n", new: "a\nc\n" });
  assert.deepEqual(edit.map((l) => `${l.kind}:${l.text}`), ["del:-a", "del:-b", "add:+a", "add:+c"]);
  assert.deepEqual(approvalPreview({ path: "x.py", content: "print(1)" }), [{ kind: "add", text: "+print(1)" }]);
  assert.deepEqual(approvalPreview({ command: "ls" }), []);
  assert.deepEqual(approvalPreview(null), []);
  const long = approvalPreview({ content: Array.from({ length: 30 }, (_, i) => `l${i}`).join("\n") }, 24);
  assert.equal(long.length, 25);
  assert.equal(long.at(-1).text, "… 6 more lines");
});

test("a connector approval shows everything that would be sent", () => {
  const long = Array.from({ length: 40 }, (_, i) => `line ${i}`).join("\n");
  const text = connectorPreview({ to: "anna@example.com", content: long, urgent: true }).map((l) => l.text);
  assert.equal(text[0], "to: anna@example.com");
  assert.equal(text[1], "content: line 0");
  assert.equal(text.at(-2), "line 39");
  assert.equal(text.at(-1), "urgent: true");
  assert.deepEqual(connectorPreview(null), []);
});

test("narration after a tool step starts a new paragraph", () => {
  assert.equal(withParagraphBreak("Now I have the full picture."), "Now I have the full picture.\n\n");
  assert.equal(withParagraphBreak("Done.\n"), "Done.\n\n");
  assert.equal(withParagraphBreak("Done.\n\n"), "Done.\n\n");
  assert.equal(withParagraphBreak(""), "");
});

test("subagent lifecycle reducer tracks parallel workers cleanly", () => {
  let active = [];
  active = reduceSubagentEvent(active, { type: "subagent_start", label: "researcher: inspect auth" });
  assert.deepEqual(active, ["researcher: inspect auth"]);
  assert.equal(formatActiveSubagentsSummary(active), "1 worker · researcher: inspect auth");

  active = reduceSubagentEvent(active, { type: "subagent_start", label: "auditor: check permissions" });
  assert.deepEqual(active, ["researcher: inspect auth", "auditor: check permissions"]);
  assert.equal(formatActiveSubagentsSummary(active), "2 workers running");

  active = reduceSubagentEvent(active, { type: "subagent_end", label: "researcher: inspect auth" });
  assert.deepEqual(active, ["auditor: check permissions"]);
  assert.equal(formatActiveSubagentsSummary(active), "1 worker · auditor: check permissions");

  active = reduceSubagentEvent(active, { type: "subagent_end", label: "auditor: check permissions" });
  assert.deepEqual(active, []);
  assert.equal(formatActiveSubagentsSummary(active), "");
});

test("a newer version of an edit replaces the old one in place", () => {
  const edits = [{ id: "a", added_lines: 1 }, { id: "b", added_lines: 1 }];
  upsertStagedEdit(edits, { id: "a", added_lines: 3 });
  upsertStagedEdit(edits, { id: "c", added_lines: 1 });
  assert.deepEqual(edits.map((e) => [e.id, e.added_lines]), [["a", 3], ["b", 1], ["c", 1]]);
});

test("a model file in the user's own folder is linked, a downloaded one is not", () => {
  const config = { custom_model_paths: { "bonsai-4b": "/home/me/Models/b4.gguf" } };
  assert.equal(isLinkedModel({ id: "bonsai-4b", local_path: "/home/me/Models/b4.gguf" }, config), true);
  assert.equal(isLinkedModel({ id: "bonsai-4b", local_path: "/data/models/b4.gguf" }, config), false);
  assert.equal(isLinkedModel({ id: "bonsai-9b", local_path: "/data/models/b9.gguf" }, config), false);
  assert.equal(isLinkedModel(undefined, undefined), false);
});
