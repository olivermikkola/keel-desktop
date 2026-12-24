import assert from "node:assert/strict";
import test from "node:test";
import { modeForPreset, promptBlockReason, isRuntimeLive, foundNothing, runProgress, toolStepLabel, topbarControls } from "../modes.js";
import { CAPABILITIES } from "../images.js";

test("restores legacy and specialized work sessions to their correct modes", () => {
  assert.equal(modeForPreset("general"), "work");
  for (const preset of ["docs", "websites", "slides", "sheets", "study"]) assert.equal(modeForPreset(preset), "work");
  assert.equal(modeForPreset("chat"), "chat");
  assert.equal(modeForPreset("code"), "code");
});

test("Chat works without a folder, Work and Code require one, and stopped models cannot send", () => {
  const running = { state: "running" };
  assert.equal(promptBlockReason({ app_preset: "chat" }, running, null), null);
  assert.match(promptBlockReason({ app_preset: "general" }, running, null), /folder/);
  assert.match(promptBlockReason({ app_preset: "code" }, running, null), /folder/);
  assert.match(promptBlockReason({ app_preset: "chat" }, { state: "stopped" }, null), /model/);
  assert.equal(promptBlockReason({ app_preset: "code" }, { state: "stopped" }, "/project", "opencode"), null);
  assert.match(promptBlockReason({ app_preset: "chat" }, { state: "stopped" }, "/project", "opencode"), /model/);
  assert.ok(isRuntimeLive({ state: "running" }));
  assert.ok(isRuntimeLive({ state: "external" }));
  assert.ok(!isRuntimeLive({ state: "stopped" }));
});

test("capability library marks Settings audio packs/try-run and Short Video available", () => {
  assert.equal(CAPABILITIES.find((c) => c.id === "images").state, "available");
  const audio = CAPABILITIES.find((c) => c.id === "audio");
  assert.equal(audio.state, "available");
  assert.doesNotMatch(audio.detail, /STT|TTS|packs|chat-mode/i);
  const video = CAPABILITIES.find((c) => c.id === "video");
  assert.equal(video.state, "available");
  assert.match(video.detail, /narrated video/i);
});

test("Code tool set options mirror keel --profile and default to full", async () => {
  const { CODE_PROFILES, codeProfileOptions } = await import("../modes.js");
  assert.deepEqual(CODE_PROFILES.map((p) => p.id), ["minimal", "standard", "full"]);
  assert.match(codeProfileOptions("minimal"), /<option value="minimal" selected>/);
  assert.match(codeProfileOptions(undefined), /<option value="full" selected>/);
  assert.match(codeProfileOptions("everything"), /<option value="full" selected>/);
});

test("the top bar only offers what the open screen can use", () => {
  const on = (options) => Object.entries(topbarControls(options)).filter(([, shown]) => shown).map(([name]) => name);
  // A Code conversation is still loaded behind Home, Library and Models.
  for (const view of ["home", "library", "tools", "arena", "models", "connectors"]) {
    assert.deepEqual(on({ view, mode: "code", hasFolder: true, hasEdits: true }), []);
  }
  assert.deepEqual(on({ view: "chat", mode: "chat" }), ["threadSettings"]);
  assert.deepEqual(on({ view: "code", mode: "code" }), ["engine", "threadSettings", "inspector"]);
  assert.ok(topbarControls({ view: "code", mode: "code", hasFolder: true }).folder);
  assert.ok(topbarControls({ view: "code", mode: "code", hasFolder: true }).publish);
  assert.ok(topbarControls({ view: "work", mode: "work", hasEdits: true }).edits);
});

test("tool steps read as plain words, for Keel's own tools and Keel Code's", () => {
  const label = (name, args) => Object.values(toolStepLabel(name, args)).join(" ");
  assert.equal(label("list_dir", { path: "." }), "Look in this folder");
  assert.equal(label("grep", { path: "ui", pattern: "updated_at" }), "Search updated_at in ui");
  assert.equal(label("edit_file", { path: "ui/home.js" }), "Edit ui/home.js");
  assert.equal(label("run_shell", { command: "npm test" }), "Run npm test");
  assert.equal(label("vfs_status", {}).trim(), "Check waiting file changes");
  assert.equal(label("vfs_commit", {}).trim(), "Save waiting file changes");
  assert.equal(label("test_run", {}).trim(), "Run the tests");
  assert.equal(label("some_mcp_tool", {}), "some mcp tool ");
  assert.equal(label("mcp__clock__bus_time", { stop: "Kamppi" }), "Use clock bus_time");
});

test("reading part of a file says which lines", () => {
  const target = (args) => toolStepLabel("read_file", { path: "a.rs", ...args }).target;
  assert.equal(target({}), "a.rs");
  assert.equal(target({ offset: 1960, limit: 460 }), "a.rs · lines 1960–2419");
  assert.equal(target({ limit: 60 }), "a.rs · lines 1–60");
  assert.equal(target({ start_line: 251, end_line: 500 }), "a.rs · lines 251–500");
  assert.equal(target({ start_line: 251 }), "a.rs · from line 251");
});

test("a search with no hits is not shown as a success", () => {
  assert.ok(foundNothing("grep", "no matches"));
  assert.ok(foundNothing("search_files", "No matches found for `spawn`."));
  assert.ok(!foundNothing("grep", "a.rs:1: no matches here"));
  assert.ok(!foundNothing("read_file", "no matches"));
  assert.ok(!foundNothing("grep", null));
});

test("a running job says which part it is on, what is done and the time used", () => {
  const read = { name: "read_file", result: "text" };
  const open = { name: "read_file", result: null };
  assert.equal(runProgress(), "Getting your AI ready…");
  assert.equal(runProgress({ tools: [read, open], seconds: 65 }), "Working… · 1 step done · 1 min 5 s");
  assert.equal(runProgress({ tools: [read, read], seconds: 40 }), "Thinking about the next step… · 2 steps done · 40 s");
  const plan = ["completed", "in_progress", "pending"].map((status, n) => ({ description: `Bill ${n + 1}`, status }));
  assert.equal(runProgress({ tools: [{ name: "todo_write", result: "ok" }, read], plan, seconds: 3 }), "Part 2 of 3: Bill 2 · 1 step done");
  assert.equal(runProgress({ plan: [{ description: "Bill 1", status: "completed" }] }), "Finishing…");
  assert.equal(toolStepLabel("todo_write", { todos: [] }).verb, "Update the plan");
});
