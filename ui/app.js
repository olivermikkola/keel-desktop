import { renderHome } from "./home.js";
import { createAutosave, mountSettingsSections } from "./settings.js";
import { createEveryday } from "./everyday.js";
import { createKeelbot } from "./keelbot.js";
import { renderAccounts } from "./accounts.js";
import { renderSearchService } from "./search-service.js";
import { createArenaCompare } from "./arena.js";
import { createImageWorkspace } from "./images.js";
import {
  AUDIO_TRY_STT_INPUT_HELP,
  AUDIO_TRY_TTS_INPUT_HELP,
  AUDIO_TRY_TTS_SAMPLE,
  formatAudioTrySttSuccess,
  formatAudioTryTtsSuccess,
} from "./audio.js";
import {
  MAX_VOICE_SECONDS,
  formatRecordingTime,
  speechReady,
  startVoiceCapture,
  voiceSetupHint,
  wavToBase64,
} from "./voice.js";
import { assistantStatus, billingNote, connectedExternalLocation, externalRunWhereNote, formatMeasuredSpeed, friendlyRuntimeError, friendlySetupError, isFirstRun, isRemoteModelServer, modelLocation, modelTierLabel, modelToWake, serverDataNotice, speedSettingsCopy, answerTimePhrase, modelCheckIntro, runtimeDotClass, unfinishedReplyNote } from "./onboarding.js";
import { MODES, codeProfileOptions, foundNothing, isConnectorTool, modeForPreset, isRuntimeLive, promptBlockReason, runProgress, toolStepLabel, topbarControls } from "./modes.js";
import { escapeHtml, renderMarkdown } from "./markdown.js";
import {
  ACCENT_MODES,
  APPEARANCE_DEFAULTS,
  DENSITY_MODES,
  TEXT_SIZES,
  TONE_MODES,
  approvalPreview,
  connectorPreview,
  approvalTitle,
  withParagraphBreak,
  countStagedEdits,
  detectViewerForPreset,
  downloadQueueItemForModel,
  downloadQueueSummary,
  estimateSessionTokens,
  filterModels,
  findReusableEmptySession,
  formatBytes,
  formatContextMeter,
  formatLiveTelemetry,
  chatsToOpen,
  pickInitialSession,
  upsertStagedEdit,
  formatRelativeTime,
  formatTokenCount,
  formatActiveSubagentsSummary,
  modelFitBadge,
  modelFitLabel,
  reduceSubagentEvent,
  normalizeAppearance,
  normalizeDownloadQueue,
  isLinkedModel,
  shortPath,
} from "./state.js";
import { bindPhones, phonesHtml } from "./phones.js";
import { renderCodeView, renderDiffHtml, renderDiffView, renderViewer, renderDocument, renderWorkbook, inlineWorkspaceImages, isWordFile, isWorkbook } from "./viewers.js";
import { forgetTyped, hasTypedText, redrawKeepingText } from "./typed.js";
import { createWelcome } from "./welcome.js";

const tauri = window.__TAURI__?.core;
const events = window.__TAURI__?.event;

const APPEARANCE_STORAGE_KEY = "keel_appearance_v2";
const WELCOME_STORAGE_KEY = "keel_welcome_done";
const THINKING_STORAGE_KEY = "keel_thinking_v1";

const appState = {
  bootstrap: null,
  session: null,
  activeProjectId: null,
  pendingDocuments: [],
  searchResults: null,
  workspacePath: null,
  choosingWorkspace: false,
  workspaceFiles: [],
  activeView: "chat", // "chat" | "code" | "models" | "connectors"
  viewerOpen: false,
  viewerTab: "diff", // "diff" | "code" | "preview"
  viewerFile: null,
  selectedEditId: null,
  selectedModelInspectorId: null,
  modelSearchQuery: "",
  modelFilter: "all", // "all" | "installed" | "discover"
  discoverModels: [],
  discoverQuery: "",
  discoverLoading: false,
  discoverError: null,
  discoverOnlyFitting: true,
  discoverLoaded: false,
  streaming: false,
  streamingText: "",
  streamingThinking: "",
  streamingTools: [],
  streamingPlan: [],
  streamingSubagents: [],
  downloadProgress: {},
  /** The download from Discover or a pasted link: { url, name, progress, cancelled }. */
  linkDownload: null,
  downloadQueue: { active_model_id: null, paused: false, items: [] },
  busyModelId: null,
  busyModelAction: null,
  modelSwitcherOpen: false,
  waking: false,
  sendWhenReady: false,
  lastAnswerSeconds: 0,
  lastTokensPerSec: 0,
  lastCompletionTokens: 0,
  lastContextTokens: 0,
  appUpdate: null,
  appUpdateDismissed: false,
  appUpdateBusy: false,
  appUpdateProgress: null,
  appearance: loadAppearance(),
};

const els = {
  sidebar: document.getElementById("sidebar"),
  sessionsList: document.getElementById("sessions-list"),
  updateBanner: document.getElementById("update-banner"),
  sidebarRuntimeBox: document.getElementById("sidebar-runtime-box"),
  newChatBtn: document.getElementById("new-chat-btn"),
  newAgentBtn: document.getElementById("new-agent-btn"),
  toggleSidebarBtn: document.getElementById("toggle-sidebar-btn"),
  modelPillBtn: document.getElementById("model-pill-btn"),
  modelSwitcherMenu: document.getElementById("model-switcher-menu"),
  runtimeDot: document.getElementById("runtime-dot"),
  modelPillLabel: document.getElementById("model-pill-label"),
  workspacePillBtn: document.getElementById("workspace-pill-btn"),
  workspacePillLabel: document.getElementById("workspace-pill-label"),
  harnessPillBtn: document.getElementById("harness-pill-btn"),
  harnessPillLabel: document.getElementById("harness-pill-label"),
  diffsPillBtn: document.getElementById("diffs-pill-btn"),
  publishPrBtn: document.getElementById("publish-pr-btn"),
  diffsPillLabel: document.getElementById("diffs-pill-label"),
  toggleViewerBtn: document.getElementById("toggle-viewer-btn"),
  viewChatCode: document.getElementById("view-chat-code"),
  viewModels: document.getElementById("view-models"),
  viewTools: document.getElementById("view-tools"),
  viewArena: document.getElementById("view-arena"),
  viewLibrary: document.getElementById("view-library"),
  viewHome: document.getElementById("view-home"),
  viewKeelbot: document.getElementById("view-keelbot"),
  viewConnectors: document.getElementById("view-connectors"),
  chatScroll: document.getElementById("chat-scroll"),
  noticeSlot: document.getElementById("notice-slot"),
  approvalSlot: document.getElementById("approval-slot"),
  promptInput: document.getElementById("prompt-input"),
  micBtn: document.getElementById("mic-btn"),
  composerWsChip: document.getElementById("composer-ws-chip"),
  jumpLatestBtn: document.getElementById("jump-latest-btn"),
  thinkingToggle: document.getElementById("thinking-toggle"),
  sendBtn: document.getElementById("send-btn"),
  stopBtn: document.getElementById("stop-btn"),
  viewerPane: document.getElementById("viewer-pane"),
  viewerFileSelect: document.getElementById("viewer-file-select"),
  refreshViewerBtn: document.getElementById("refresh-viewer-btn"),
  closeViewerBtn: document.getElementById("close-viewer-btn"),
  viewerContent: document.getElementById("viewer-content"),
  telemetryLeft: document.getElementById("telemetry-left"),
  telemetryRight: document.getElementById("telemetry-right"),
  contextMeterPill: document.getElementById("context-meter-pill"),
  modalBackdrop: document.getElementById("modal-backdrop"),
  modalTitle: document.getElementById("modal-title"),
  modalBody: document.getElementById("modal-body"),
  welcomeOverlay: document.getElementById("welcome-overlay"),
};

const images = createImageWorkspace({
  invoke,
  getWorkspace: () => appState.workspacePath,
  getWorkspaceFiles: () => appState.workspaceFiles,
  getPresets: () => appState.bootstrap?.presets || [],
  getEndpoint: () => appState.bootstrap?.config.image_endpoint,
  getSdConfig: () => ({
    sd_cli_path: appState.bootstrap?.config.sd_cli_path,
    sd_model_path: appState.bootstrap?.config.sd_model_path,
  }),
  refresh: refreshBootstrap,
  selectFolder: () => els.workspacePillBtn.click(),
  openModels: () => setActiveView("models"),
  openPreset: (presetId) => createNewSession(presetId),
  openSettings: () => openCustomizeModal({ section: "voice" }),
  notice: showToast,
  formatBytes,
  getDownload: (id) => appState.downloadProgress[id],
  onSecondClick,
});

const arena = createArenaCompare({
  invoke,
  notice: showToast,
});

const drafts = new Map();
const keelbot = createKeelbot({
  invoke,
  confirmAction,
  container: document.getElementById("view-keelbot"),
  badge: document.getElementById("keelbot-dot"),
  isShown: () => appState.activeView === "keelbot",
  toast: showToast,
  notify: (title, body) => invoke("notify_turn_finished", { title, body }).catch(() => {}),
  inBackground: () => Boolean(appState.bootstrap?.config?.run_in_background),
  keepRunning: async () => {
    const cfg = await invoke("set_run_in_background", { enabled: true });
    if (appState.bootstrap) appState.bootstrap.config = cfg;
    showToast("Keel stays in the tray and starts at login.");
  },
  // The job wrote its answer into a chat that may be on screen.
  onFinished: async (id) => {
    if (appState.streaming || !id || appState.session?.id !== id) return;
    const fresh = await invoke("load_session_cmd", { id }).catch(() => null);
    if (!fresh || appState.streaming || appState.session?.id !== id) return;
    appState.session = fresh;
    if (MODES[appState.activeView]) renderAll();
  },
  openThread: async (id) => {
    if (appState.streaming) throw "Wait for the current reply to finish, or stop it first.";
    await refreshBootstrap();
    await loadSession(id);
  },
  openConnectors: () => document.querySelector("[data-view=connectors]").click(),
});

const everyday = createEveryday({
  invoke, state: () => appState, refresh: refreshBootstrap, render: renderAll,
  modal: openModal, closeModal, toast: showToast, renderSidebar,
  selectProject: async (id) => {
    if (replyInTheWay()) return;
    appState.activeProjectId = id;
    appState.searchResults = null;
    const searchInput = document.getElementById("thread-search");
    if (searchInput) searchInput.value = "";
    const project = appState.bootstrap.projects?.find((p) => p.id === id);
    if (project?.workspace_path) appState.workspacePath = project.workspace_path;
    await createNewSession(project?.workspace_path ? "general" : "chat");
  },
  openConversation: (id) => loadSession(id),
  openArtifact: async (item) => {
    if (replyInTheWay()) return;
    if (item.kind === "slides") {
      appState.workspacePath = item.workspace_path;
      appState.activeProjectId = item.project_id;
      await refreshWorkspaceFiles();
      await setActiveView("tools");
      await images.openPhotoSlides(item.path);
      return;
    }
    const kind = (item.kind || "").toLowerCase();
    const preset = ["html", "htm"].includes(kind) ? "websites" : ["csv", "xlsx", "xlsm"].includes(kind) ? "sheets" : ["md", "docx", "pdf", "pptx", "pptm", "ppsx"].includes(kind) ? "docs" : "general";
    const previewKinds = new Set(["html", "htm", "csv", "xlsx", "xlsm", "md", "docx", "pdf", "pptx", "pptm", "ppsx", "png", "jpg", "jpeg", "webp", "gif", "svg"]);
    const existing = (appState.bootstrap?.sessions || []).find((session) => session.id === item.conversation_id)
      || chatsToOpen(appState.bootstrap?.sessions).find((session) =>
        session.workspace_path === item.workspace_path && modeForPreset(session.app_preset) === "work",
      );
    if (existing) await loadSession(existing.id);
    if (!existing || activeWorkspacePath() !== item.workspace_path) {
      appState.activeProjectId = item.project_id;
      await createNewSession(preset, item.workspace_path);
    }
    appState.viewerFile = item.path;
    appState.viewerOpen = true;
    appState.viewerTab = previewKinds.has(kind) ? "preview" : "code";
    renderAll();
  },
});

const welcome = createWelcome({
  invoke,
  root: els.welcomeOverlay,
  toast: showToast,
  bootstrap: () => appState.bootstrap,
  refresh: refreshBootstrap,
  starters: () => appState.bootstrap?.presets?.find((p) => p.id === "chat")?.starters || [],
  markDone: markWelcomeDone,
  changed: () => {
    if (!appState.bootstrap) return;
    renderHeader();
    renderSidebar();
    if (appState.session && !appState.session.messages.length && !appState.streaming) renderChat();
  },
  queuePrompt: queueFirstPrompt,
  explore: showFirstRunApps,
  ready: async () => {
    if (await showFirstRunApps()) return;
    renderAll();
    await sendQueuedPrompt();
    if (MODES[appState.activeView]) els.promptInput.focus();
  },
});

function saveDraft() {
  if (!appState.session) return;
  const text = els.promptInput.value;
  if (!text && !appState.pendingDocuments.length) {
    drafts.delete(appState.session.id);
  } else {
    drafts.set(appState.session.id, { text, documents: appState.pendingDocuments });
  }
  try {
    const key = `keel_draft_${appState.session.id}`;
    if (text) localStorage.setItem(key, text);
    else localStorage.removeItem(key);
  } catch { /* Storage quota may be unavailable. */ }
}
function restoreDraft() {
  const draft = drafts.get(appState.session.id);
  let text = draft?.text || "";
  if (!draft) { try { text = localStorage.getItem(`keel_draft_${appState.session.id}`) || ""; } catch { /* Ignore unavailable storage. */ } }
  els.promptInput.value = text;
  appState.pendingDocuments = draft?.documents || [];
  autoSizePromptInput(); renderAttachmentChips();
}
function attachmentThumbHtml(doc) {
  return typeof doc?.image_data_url === "string" && doc.image_data_url.startsWith("data:image/")
    ? `<img class="attach-thumb" src="${escapeHtml(doc.image_data_url)}" alt="" />`
    : "";
}
function renderAttachmentChips() {
  const target = document.getElementById("attachment-chips");
  target.innerHTML = appState.pendingDocuments.map((doc) => `<span class="attachment-chip">${attachmentThumbHtml(doc)}<button class="text-action" data-pending-source="${escapeHtml(doc.id)}">${escapeHtml(doc.name)}</button><button class="text-action" data-remove-attachment="${escapeHtml(doc.id)}" aria-label="Remove ${escapeHtml(doc.name)}">×</button></span>`).join("");
  target.querySelectorAll("[data-remove-attachment]").forEach((button) => { button.onclick = () => { appState.pendingDocuments = appState.pendingDocuments.filter((doc) => doc.id !== button.dataset.removeAttachment); saveDraft(); renderAttachmentChips(); }; });
  target.querySelectorAll("[data-pending-source]").forEach((button) => { button.onclick = () => everyday.previewSource(appState.pendingDocuments.find((doc) => doc.id === button.dataset.pendingSource)); });
}

function loadAppearance() {
  try {
    const raw = localStorage.getItem(APPEARANCE_STORAGE_KEY);
    return normalizeAppearance(raw ? JSON.parse(raw) : APPEARANCE_DEFAULTS);
  } catch {
    return { ...APPEARANCE_DEFAULTS };
  }
}

function applyAppearance(next) {
  appState.appearance = normalizeAppearance(next);
  document.documentElement.dataset.accent = appState.appearance.accent;
  document.documentElement.dataset.tone = appState.appearance.tone;
  document.documentElement.dataset.density = appState.appearance.density;
  document.documentElement.dataset.textSize = appState.appearance.textSize;
  els.sidebar.classList.toggle("collapsed", !appState.appearance.sidebar);
  // The sidebar has its own New button; this one is for when it is hidden.
  els.newChatBtn.classList.toggle("hidden", appState.appearance.sidebar);
  try {
    localStorage.setItem(APPEARANCE_STORAGE_KEY, JSON.stringify(appState.appearance));
  } catch {
    // Ignore storage errors.
  }
}

let firstRunSessionId = null;

async function showFirstRunApps() {
  const session = appState.session;
  if (!session || session.id !== firstRunSessionId || appState.activeView !== "chat"
      || session.messages.length || els.promptInput.value.trim()
      || appState.pendingDocuments.length || appState.sendWhenReady) return false;
  firstRunSessionId = null;
  images.showHub();
  await setActiveView("tools");
  els.viewTools.querySelector("[data-open-preset]")?.focus({ preventScroll: true });
  return true;
}

function markWelcomeDone() {
  try {
    localStorage.setItem(WELCOME_STORAGE_KEY, "1");
  } catch {
    // Ignore storage errors.
  }
}

function welcomeFlag() {
  try {
    return localStorage.getItem(WELCOME_STORAGE_KEY);
  } catch {
    return "1";
  }
}

/** Starts the installed model for a message, or when the person clicks Start. */
async function wakeAssistant() {
  const id = modelToWake(appState.bootstrap);
  if (!id || appState.waking) return false;
  appState.waking = true;
  renderAll();
  try {
    await invoke("auto_start_model");
    appState.waking = false;
    await refreshBootstrap();
    renderAll();
    await sendQueuedPrompt();
    return true;
  } catch (err) {
    appState.waking = false;
    appState.sendWhenReady = false;
    await refreshBootstrap().catch(() => {});
    renderAll();
    showNotice(`Your AI didn't start: ${friendlyRuntimeError(err)}`);
    return false;
  }
}

/** The composer keeps what was typed; it is sent as soon as the assistant is ready. */
function queueFirstPrompt(text) {
  els.promptInput.value = text;
  autoSizePromptInput();
  saveDraft();
  waitForAssistant();
}

function waitForAssistant(text = null) {
  appState.sendWhenReady = text || true;
  if (welcome.status().busy || appState.waking) { renderHeader(); return; }
  if (modelToWake(appState.bootstrap)) { wakeAssistant(); return; }
  renderHeader();
  welcome.show();
}

async function sendQueuedPrompt() {
  if (!appState.sendWhenReady) return;
  const text = typeof appState.sendWhenReady === "string" ? appState.sendWhenReady : null;
  appState.sendWhenReady = false;
  if (isRuntimeLive(appState.bootstrap?.runtime) && (text || els.promptInput.value.trim())) await sendPrompt(text);
  renderHeader();
}

async function invoke(cmd, args = {}) {
  if (!tauri) {
    throw new Error("Tauri runtime API is unavailable outside the desktop window.");
  }
  return tauri.invoke(cmd, args);
}

function renderEditFileSvg() {
  return `<svg class="inline-edit-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"></path><polyline points="14 2 14 8 20 8"></polyline><polyline points="10 13 8 15 10 17"></polyline><polyline points="14 13 16 15 14 17"></polyline></svg>`;
}

function renderInlineFileSvg() {
  return `<svg class="tool-inline-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"></path><polyline points="14 2 14 8 20 8"></polyline></svg>`;
}

const CREATIVE_SAVE_LABELS = {
  websites: "Save page",
  sheets: "Save spreadsheet",
  docs: "Save document",
  study: "Save study cards",
  slides: "Save presentation",
};

/** An Excel edit holds changed cells, rows and sheets instead of the whole new text. */
function hasNewContent(edit) {
  return typeof edit.new_content === "string" || edit.cells?.length > 0 || edit.shapes?.length > 0;
}

function previewableDraft(edit, preset = appState.session?.app_preset) {
  return CREATIVE_SAVE_LABELS[preset] && edit.status === "pending"
    && hasNewContent(edit) && detectViewerForPreset(preset, [edit.path]);
}

/** A new or changed file that waits for you: the panel shows it as it will be saved. */
function waitingFile(edit) {
  return edit.status === "pending" && hasNewContent(edit)
    && modeForPreset(appState.session?.app_preset) !== "code";
}

/** What the thread shows for an edit: the whole diff, or a line when the panel beside it shows the same. */
function editLayout() {
  if (!appState.viewerOpen || appState.activeView === "chat") return "full";
  return appState.viewerTab === "diff" ? "line" : "line-with-buttons";
}

/** Open an edit in the panel: the finished page or document when there is one, otherwise the changes. */
function showEditInPane(editId) {
  const edit = appState.session?.staged_edits.find((item) => item.id === editId);
  if (!edit) return;
  const preset = appState.session.app_preset;
  const hasPage = modeForPreset(preset) !== "code" && ["pending", "applied"].includes(edit.status)
    && detectViewerForPreset(preset, [edit.path]);
  appState.selectedEditId = edit.id;
  if (hasPage) appState.viewerFile = edit.path;
  appState.viewerTab = hasPage ? "preview" : "diff";
  renderViewerPane();
}

let drawnEditLayout = "full";

function renderToolOrEditHtml(tool) {
  const staged = tool.edit_id
    ? (appState.session?.staged_edits || []).find((e) => e.id === tool.edit_id)
    : null;

  if (staged) {
    const plus = staged.added_lines ?? 0;
    const minus = staged.removed_lines ?? 0;
    const isPending = staged.status === "pending";
    const hasDraft = previewableDraft(staged);
    const statusLabel =
      staged.status === "applied"
        ? String(staged.summary || "").startsWith("Keel CLI") ? "Written by Keel Code" : "Approved · written to workspace"
        : staged.status === "reverted"
          ? "Undone · change reverted"
          : "Rejected · discarded";
    const footer = isPending
      ? `<div class="inline-edit-footer">
           <button class="inline-edit-btn reject" ${appState.streaming ? "disabled" : ""} data-edit-reject="${escapeHtml(staged.id)}">${hasDraft ? "Discard" : "Reject"}</button>
           ${hasDraft
             ? `<button class="inline-edit-btn approve" ${appState.streaming ? "disabled" : ""} data-edit-preview="${escapeHtml(staged.id)}">Preview draft</button>`
             : `<button class="inline-edit-btn approve" ${appState.streaming ? "disabled" : ""} data-edit-approve="${escapeHtml(staged.id)}">Approve</button>`}
         </div>`
      : `<div class="inline-edit-resolved ${staged.status === "applied" ? "applied" : ""}">
           <span>${statusLabel}</span>
           ${staged.status === "applied" && staged.diff
             ? `<button class="inline-edit-btn reject" ${appState.streaming ? "disabled" : ""} data-edit-undo="${escapeHtml(staged.id)}">Undo</button>`
             : `<span>${staged.status === "applied" ? "✓" : "×"}</span>`}
         </div>`;

    const head = `
          ${renderEditFileSvg()}
          <span class="inline-edit-title">${escapeHtml(staged.summary)}</span>
          <span class="inline-edit-counts">
            ${plus > 0 ? `<span class="diff-plus">+${plus}</span>` : ""}
            ${minus > 0 ? `<span class="diff-minus">-${minus}</span>` : ""}
          </span>`;
    const layout = editLayout();
    if (layout !== "full") {
      const state = { pending: "Waiting for you", applied: "Saved", reverted: "Undone" }[staged.status] || "Discarded";
      return `
      <div class="inline-edit-card compact">
        <button type="button" class="inline-edit-head" data-edit-show="${escapeHtml(staged.id)}" title="Show in the side panel">${head}
          <span class="inline-edit-state ${escapeHtml(staged.status)}">${state}</span>
        </button>
        ${isPending && layout === "line-with-buttons" ? footer : ""}
      </div>`;
    }

    // The status is part of the id, so a draft that was open folds once it is saved.
    return `
      <details class="inline-edit-card" data-details-id="edit-${escapeHtml(staged.id)}-${escapeHtml(staged.status)}" ${isPending ? "open" : ""}>
        <summary class="inline-edit-head">${head}
        </summary>
        ${hasDraft
          ? `<details class="inline-edit-diff-wrap"><summary>View changes</summary>${renderDiffHtml(staged.diff || "")}</details>`
          : `<div class="inline-edit-diff-wrap">${renderDiffHtml(staged.diff || "")}</div>`}
        ${footer}
      </details>
    `;
  }

  const { verb, target } = toolStepLabel(tool.name, tool.arguments || {});
  const statusMark = tool.result === null ? "…" : tool.is_error ? "!" : foundNothing(tool.name, tool.result) ? "nothing found" : "✓";
  return `
    <details class="tool-inline-row ${tool.is_error ? "error" : ""}">
      <summary class="tool-inline-summary">
        ${renderInlineFileSvg()}
        <span class="tool-inline-action">${escapeHtml(verb)}</span>
        ${target ? `<span class="tool-inline-target" title="${escapeHtml(target)}">${escapeHtml(target)}</span>` : ""}
        <span class="tool-inline-check ${statusMark === "nothing found" ? "muted" : ""}">${statusMark}</span>
      </summary>
      ${tool.result ? `<pre class="tool-inline-output">${escapeHtml(tool.result)}</pre>` : ""}
    </details>
  `;
}

// Creating pictures and videos needs the memory that the reply is using.
const VIEWS_DURING_REPLY = ["home", "keelbot", "library", "models", "connectors"];

/** Says why nothing happens when a click has to wait for the reply. */
function replyInTheWay() {
  if (appState.streaming) showToast("Keel is still answering. Wait for it to finish, or press Stop first.");
  return appState.streaming;
}

/** Runs `run` at once, or after a yes when it would end work that is going on. */
async function askBeforeStoppingWork(question, confirmLabel, run) {
  const running = await invoke("running_work").catch(() => []);
  const names = (running || []).map((name) => `“${name}”`);
  if (appState.streaming) names.unshift("the reply in your chat");
  if (!names.length) return run();
  confirmAction(question, `Keel is still working on ${names.join(" and ")}. This stops if you continue.`, confirmLabel, run);
}

async function setActiveView(view) {
  if (appState.choosingWorkspace) return;
  const backToActiveRun = !MODES[appState.activeView] && modeForPreset(appState.session?.app_preset) === view;
  if (!VIEWS_DURING_REPLY.includes(view) && !backToActiveRun && replyInTheWay()) return;
  if (MODES[view]) {
    const currentPreset = appState.session?.app_preset;
    const returningFromWorkSubApp = view === "work" && appState.activeView === "work" && currentPreset && currentPreset !== "general";
    if (modeForPreset(currentPreset) !== view || returningFromWorkSubApp) {
      const recent = chatsToOpen(appState.bootstrap.sessions).find((s) =>
        returningFromWorkSubApp
          ? s.app_preset === "general" && (s.project_id || null) === appState.activeProjectId
          : modeForPreset(s.app_preset) === view && (s.project_id || null) === appState.activeProjectId,
      );
      if (recent) await loadSession(recent.id);
      else await createNewSession(MODES[view].preset);
    }
  }
  appState.activeView = view;
  if (view === "home" && !appState.streaming) await refreshBootstrap();
  if (view === "models" && !appState.streaming) await refreshBootstrap();
  if (view === "connectors" && appState.bootstrap) {
    if (!appState.streaming) await refreshBootstrap();
    try {
      appState.bootstrap.mcp_servers = await invoke("refresh_mcp_servers", {
        workspacePath: appState.workspacePath,
      });
    } catch {
      // Keep existing list if probe fails transiently.
    }
  }
  if (view === "code") {
    appState.viewerOpen = hasViewerContent();
    appState.viewerTab = (appState.session?.staged_edits?.length || 0) > 0 || appState.session?.code_checkout ? "diff" : "code";
  }
  renderAll();
}

async function init() {
  applyAppearance(appState.appearance);

  if (events) {
    await events.listen("keel://preference-saved", () => showToast("Saved to Memory. You can edit or remove it in the sidebar."));
    await events.listen("keel://setup-stage", (event) => welcome.stage(event.payload));
    await events.listen("keel://model-fallback", (event) => {
      const p = event.payload;
      if (p?.from_name && p?.to_name) {
        showToast(`${p.from_name} couldn't start on this computer, so Keel switched to ${p.to_name} automatically.`);
      }
    });
    await events.listen("keel://runtime-context", async () => {
      await refreshBootstrap();
      renderSidebar();
      renderHeader();
      renderContextMeter();
    });
    await events.listen("keel://image-job", (ev) => images.onJob(ev.payload));
    await events.listen("keel://video-job", () => images.onVideoJob());
    await events.listen("keel://document-check-progress", (ev) => images.onDocumentCheckProgress(ev.payload));
    await events.listen("keel://reading-document", (ev) => showReading(ev.payload));
    await events.listen("keel://agent-event", (ev) => handleAgentEvent(ev.payload));
    await events.listen("tauri://drag-enter", () => {
      document.querySelector(".models-drop-zone")?.classList.add("drop-active");
      document.querySelector(".chat-column")?.classList.add("drop-active");
    });
    await events.listen("tauri://drag-leave", () => {
      document.querySelector(".models-drop-zone")?.classList.remove("drop-active");
      document.querySelector(".chat-column")?.classList.remove("drop-active");
    });
    await events.listen("tauri://drag-drop", async (ev) => {
      document.querySelector(".models-drop-zone")?.classList.remove("drop-active");
      document.querySelector(".chat-column")?.classList.remove("drop-active");
      const paths = ev.payload?.paths || [];
      if (!paths.length) return;
      if (appState.streaming) {
        showToast("Wait for the current reply to finish before dropping files or folders.");
        return;
      }
      const toDocumentCheck = appState.activeView === "tools" && images.isDocumentCheckOpen();
      const ggufs = paths.filter((p) => String(p).toLowerCase().endsWith(".gguf"));
      const others = paths.filter((p) => !String(p).toLowerCase().endsWith(".gguf"));
      if (ggufs.length) {
        let lastId = null;
        let lastName = "";
        for (const path of ggufs) {
          try {
            await invoke("import_local_gguf", { path });
            const base = String(path).split(/[\\/]/).pop() || "model.gguf";
            lastId = path;
            lastName = base.replace(/\.gguf$/i, "");
          } catch (err) {
            showToast(friendlyRuntimeError(err));
          }
        }
        if (lastId) {
          await refreshBootstrap();
          appState.selectedModelInspectorId = modelIdForFile(lastId);
          appState.modelFilter = "all";
          setActiveView("models");
          renderAll();
          showToast(
            ggufs.length === 1
              ? `Added ${lastName}. Click Use to start it.`
              : `Added ${ggufs.length} local models.`,
          );
        }
      }
      if (others.length) {
        const dirs = [];
        const files = [];
        for (const p of others) {
          let isDir = false;
          try { isDir = Boolean(await invoke("is_directory", { path: p })); } catch { /* ignore */ }
          if (isDir) dirs.push(p);
          else files.push(p);
        }
        if (dirs.length) {
          const targetDir = dirs[0];
          if (modeForPreset(appState.session?.app_preset) === "chat") {
            await createNewSession("general", targetDir);
          } else {
            await openWorkspace({ folderPath: targetDir });
          }
          showToast(`Opened folder ${shortPath(targetDir)}`);
        }
        if (files.length) {
          if (toDocumentCheck) {
            await images.addDroppedDocuments(files);
            return;
          }
          try {
            const { documents, errors } = await invoke("import_documents_from_paths", { paths: files });
            if (documents.length) {
              appState.pendingDocuments.push(...documents);
              saveDraft();
              renderAttachmentChips();
              if (!MODES[appState.activeView]) {
                setActiveView(modeForPreset(appState.session?.app_preset));
                if (!errors.length) showToast(`Attached ${documents.length === 1 ? documents[0].name : `${documents.length} files`}.`);
              }
            }
            if (errors.length) showToast(errors.join(" · "));
          } catch (err) {
            showToast(friendlyRuntimeError(err));
          }
        }
      }
    });
    await events.listen("keel://app-update-progress", (ev) => {
      appState.appUpdateProgress = ev.payload;
      renderUpdateBanner();
      const settingsBtn = document.getElementById("install-app-update-btn");
      if (settingsBtn && appState.appUpdateBusy) {
        settingsBtn.textContent = updateProgressLabel();
      }
    });
    setTimeout(() => {
      checkAppUpdate({ silent: true });
    }, 2500);
    await events.listen("keel://download-queue-changed", (ev) => {
      appState.downloadQueue = normalizeDownloadQueue(ev.payload);
      if (appState.activeView === "models") renderModelsWorkspace();
    });
    await events.listen("keel://download-queue-finished", async (ev) => {
      const p = ev.payload || {};
      await refreshBootstrap();
      const wasLive = isRuntimeLive(appState.bootstrap?.runtime);
      if (!wasLive && p.model_id && !appState.busyModelId && !appState.waking) {
        try {
          await invoke("start_model", { modelId: p.model_id });
          await refreshBootstrap();
          showToast(`${p.name || "Your AI"} is downloaded and ready.`);
        } catch {
          showToast(`${p.name || "Model"} finished downloading.`);
        }
      } else {
        showToast(`${p.name || "Model"} finished downloading.`);
      }
      renderAll();
    });
    await events.listen("keel://download-progress", (ev) => {
      const p = ev.payload;
      appState.downloadProgress[p.model_id] = p;
      welcome.download(p);
      const pct = p.total_bytes ? Math.round((p.downloaded_bytes / p.total_bytes) * 100) : 0;
      const bar = document.getElementById(`dl-prog-${p.model_id}`);
      if (bar) {
        bar.textContent =
          p.done
            ? "Downloaded"
            : `${formatBytes(p.downloaded_bytes)}${pct ? ` (${pct}%)` : ""}`;
      }
      const fill = document.getElementById(`dl-bar-${p.model_id}`);
      if (fill) {
        fill.style.width = `${p.done ? 100 : pct}%`;
      }
      if (p.model_id?.startsWith("local:")) {
        const line = document.getElementById("link-download-progress");
        if (line && appState.linkDownload) {
          appState.linkDownload.progress = p.done
            ? "Downloaded"
            : `${formatBytes(p.downloaded_bytes)}${pct ? ` (${pct}%)` : ""}`;
          line.textContent = appState.linkDownload.progress;
        }
      }
    });
  }

  await refreshBootstrap();

  const openStartupWorkspace = async (folder) => {
    appState.workspacePath = folder;
    const sessionId = pickInitialSession(appState.bootstrap?.sessions || [], folder);
    if (sessionId) await loadSession(sessionId);
    else await createNewSession("general", folder);
  };
  const initialWs = appState.bootstrap?.initial_workspace || null;
  const initialSessionId = pickInitialSession(appState.bootstrap?.sessions || [], null);
  if (initialWs) await openStartupWorkspace(initialWs);
  else if (initialSessionId) await loadSession(initialSessionId);
  else await createNewSession("chat");

  wireUi();
  await images.reload();
  renderAll();
  window.__KEEL_READY__ = { preset: appState.session.app_preset };
  keelbot.start();
  const beginRequestedSetup = async (keepsFolder) => {
    let setupRequest = null;
    try { setupRequest = await invoke("take_setup_request"); } catch { /* Older shells have no request. */ }
    const assistantUp = ["running", "external"].includes(appState.bootstrap?.runtime?.state);
    if (typeof setupRequest !== "string" || assistantUp) return false;
    if (!keepsFolder) firstRunSessionId = appState.session.id;
    welcome.begin(setupRequest || null);
    return true;
  };
  // Keel was opened again while this window was already running.
  await window.__TAURI__?.event?.listen("keel://second-launch", async ({ payload: folder }) => {
    if (folder && appState.streaming) {
      showToast("Keel is still working on a reply. Open the folder again when it finishes.");
      return;
    }
    if (folder) await openStartupWorkspace(folder);
    await beginRequestedSetup(Boolean(folder));
  });
  if (await beginRequestedSetup(Boolean(initialWs))) {
    // Setup is on screen.
  } else if (isFirstRun(welcomeFlag(), appState.bootstrap)) {
    if (!initialWs) firstRunSessionId = appState.session.id;
    welcome.show();
  } else markWelcomeDone();
  setInterval(async () => {
    if (!appState.bootstrap) return;
    try {
      const next = await invoke("get_runtime_status");
      if (JSON.stringify(next) !== JSON.stringify(appState.bootstrap.runtime)) {
        appState.bootstrap.runtime = next; renderHeader(); renderSidebar();
        if (appState.activeView === "models") renderModelsWorkspace();
        if (next.error) showToast(next.error);
      }
    } catch { /* The next interaction can report a disconnected desktop. */ }
  }, 5000);
}

async function refreshBootstrap() {
  appState.bootstrap = await invoke("get_bootstrap_state", {
    workspacePath: appState.workspacePath,
  });
  if (!appState.workspacePath && appState.bootstrap.config.recent_workspaces.length > 0) {
    appState.workspacePath = appState.bootstrap.config.recent_workspaces[0];
    appState.bootstrap = await invoke("get_bootstrap_state", {
      workspacePath: appState.workspacePath,
    });
  }
  await refreshWorkspaceFiles();
}

// The side panel only opens when it has something to show: a previewable file or pending edits.
function hasViewerContent() {
  if (modeForPreset(appState.session?.app_preset) === "chat") return false;
  if ((appState.session?.staged_edits?.length || 0) > 0) return true;
  // An empty Work or app chat has nothing to show yet, whatever the folder holds.
  if (modeForPreset(appState.session?.app_preset) === "work" && !appState.session?.messages?.length) return false;
  return Boolean(detectViewerForPreset(appState.session?.app_preset, appState.workspaceFiles));
}

async function createNewSession(preset = "chat", workspacePath = appState.workspacePath) {
  if (replyInTheWay()) return;
  saveDraft();
  workspacePath = await invoke("folder_for_new_chat", { workspacePath });
  const reusableId = findReusableEmptySession(appState.bootstrap?.sessions || [], {
    currentSession: appState.session,
    preset,
    workspacePath,
    projectId: appState.activeProjectId,
  });
  if (reusableId) {
    if (appState.session?.id !== reusableId) {
      await loadSession(reusableId);
      return;
    }
    appState.lastContextTokens = 0;
    appState.lastAnswerSeconds = 0;
    appState.lastTokensPerSec = 0;
    appState.lastCompletionTokens = 0;
    appState.activeView = modeForPreset(preset);
    appState.viewerOpen = hasViewerContent();
    appState.viewerTab = appState.activeView === "code" ? "code" : "preview";
    renderAll();
    els.promptInput?.focus();
    return;
  }
  appState.lastContextTokens = 0;
  appState.lastAnswerSeconds = 0;
  appState.lastTokensPerSec = 0;
  appState.lastCompletionTokens = 0;
  appState.session = await invoke("create_session", {
    preset,
    workspacePath,
    projectId: appState.activeProjectId,
  });
  appState.workspacePath = appState.session.workspace_path || null;
  appState.selectedEditId = null;
  appState.viewerFile = null;
  appState.activeView = modeForPreset(preset);
  appState.viewerOpen = hasViewerContent();
  appState.viewerTab = appState.activeView === "code" ? "code" : "preview";
  restoreDraft();
  await refreshBootstrap();
  renderAll();
  autoSizePromptInput();
}

function activeWorkspacePath() {
  if (appState.session?.app_preset === "code" && appState.session?.code_checkout?.isolated) {
    return appState.session.code_checkout.isolated;
  }
  return appState.workspacePath;
}

async function loadSession(id) {
  if (appState.streaming && id === appState.session?.id) return setActiveView(modeForPreset(appState.session.app_preset));
  if (replyInTheWay()) return;
  saveDraft();
  appState.lastContextTokens = 0;
  appState.lastAnswerSeconds = 0;
  appState.lastTokensPerSec = 0;
  appState.lastCompletionTokens = 0;
  appState.session = await invoke("load_session_cmd", { id });
  appState.activeProjectId = appState.session.project_id || null;
  appState.searchResults = null;
  const searchInput = document.getElementById("thread-search");
  if (searchInput) searchInput.value = "";
  appState.workspacePath = appState.session.workspace_path || null;
  await refreshWorkspaceFiles();
  appState.activeView = modeForPreset(appState.session.app_preset);
  appState.viewerOpen = hasViewerContent();
  appState.viewerTab = appState.activeView === "code" ? "code" : "preview";
  const draft = [...appState.session.staged_edits].reverse().find((edit) => previewableDraft(edit));
  appState.viewerFile = draft?.path || detectViewerForPreset(appState.session.app_preset, appState.workspaceFiles);
  restoreDraft();
  renderAll();
  autoSizePromptInput();
}

async function refreshWorkspaceFiles() {
  const ws = activeWorkspacePath();
  if (!ws) {
    appState.workspaceFiles = [];
    return;
  }
  try {
    appState.workspaceFiles = await invoke("list_workspace_files_cmd", {
      workspacePath: ws,
    });
    renderViewerOptions();
  } catch {
    appState.workspaceFiles = [];
  }
}

async function openWorkspace({ sample = false, creation = null, carryDraft = false, folderPath = null } = {}) {
  if (appState.choosingWorkspace || appState.streaming) return false;
  appState.choosingWorkspace = true;
  try {
    let path = folderPath;
    if (!path) {
      if (creation) path = await invoke("prepare_creation_workspace", { preset: creation });
      else if (sample) path = await invoke("prepare_sample_workspace");
      else path = await invoke("pick_workspace_folder", { currentPath: appState.workspacePath });
    }
    if (!path) return false;
    const session = appState.session;
    const mode = modeForPreset(session?.app_preset);
    const editingThread = mode !== "chat" && appState.activeView === mode;
    const hasHistory = Boolean(session?.messages.length || session?.staged_edits.length);
    const next = await invoke("set_workspace_folder", { path, sessionId: editingThread && !hasHistory ? session.id : null });
    if (editingThread && hasHistory && session.workspace_path !== next) {
      const text = els.promptInput.value;
      const documents = appState.pendingDocuments;
      await createNewSession(session.app_preset, next);
      if (carryDraft) {
        els.promptInput.value = text;
        appState.pendingDocuments = documents;
        saveDraft();
        autoSizePromptInput();
        renderAttachmentChips();
      }
    } else {
      appState.workspacePath = next;
      if (editingThread) appState.session.workspace_path = next;
      await refreshBootstrap();
      appState.viewerFile = detectViewerForPreset(appState.session?.app_preset, appState.workspaceFiles);
      appState.viewerOpen = hasViewerContent();
      renderAll();
    }
    return true;
  } catch (error) {
    showNotice(`Couldn’t open the folder. ${String(error)}`);
    return false;
  } finally {
    appState.choosingWorkspace = false;
    if (MODES[appState.activeView]) els.promptInput.focus();
  }
}

async function importKeelSession() {
  if (appState.streaming || appState.choosingWorkspace) return;
  if (!appState.workspacePath && !await openWorkspace()) return;
  try {
    const imported = await invoke("import_keel_session", { workspacePath: appState.workspacePath });
    if (imported) { await refreshBootstrap(); await loadSession(imported.id); }
  } catch (error) {
    showNotice(`Couldn’t open the CLI session. ${String(error)}`);
  }
}

async function revealKeelSessionLog() {
  const id = appState.session?.id;
  if (!id) return;
  try {
    const path = await invoke("reveal_keel_session_log", { sessionId: id });
    try {
      await navigator.clipboard.writeText(path);
      showToast(`Opened folder. Path copied: ${path}`);
    } catch {
      showToast(`Opened journal folder for ${path.split(/[/\\]/).pop() || "session"}`);
    }
  } catch (error) {
    showNotice(String(error));
  }
}

async function exportKeelSessionLog() {
  const id = appState.session?.id;
  if (!id) return;
  try {
    const path = await invoke("export_keel_session_log", { sessionId: id });
    showToast(`The terminal can continue this thread: keel tui, or keel run --resume ${path}`);
  } catch (error) {
    showNotice(String(error));
  }
}

function renderHomeView() {
  const request = appState.streaming && [...(appState.session?.messages || [])].reverse()
    .find((message) => message.role === "user");
  renderHome(els.viewHome, {
    sessions: appState.bootstrap?.sessions || [],
    activeRun: appState.streaming && appState.session ? {
      id: appState.session.id,
      title: request?.content.replace(/\s+/g, " ").trim().slice(0, 100) || appState.session.title,
      needsApproval: !!els.approvalSlot.childElementCount,
    } : null,
    open: (id) => appState.streaming && id === appState.session.id
      ? setActiveView(modeForPreset(appState.session.app_preset))
      : loadSession(id),
    stop: stopGeneration,
    apps: () => { images.showHub(); return setActiveView("tools"); },
    library: () => setActiveView("library"),
  });
}

function renderAll() {
  renderSidebar();
  renderHeader();
  renderViewVisibility();
  if (appState.activeView === "models") {
    renderModelsWorkspace();
  } else if (appState.activeView === "home") {
    renderHomeView();
  } else if (appState.activeView === "keelbot") {
    keelbot.render().catch((error) => showToast(String(error)));
  } else if (appState.activeView === "library") {
    everyday.renderLibrary(els.viewLibrary).catch((error) => showToast(String(error)));
  } else if (appState.activeView === "tools") {
    images.render(els.viewTools);
  } else if (appState.activeView === "arena") {
    arena.render(els.viewArena);
  } else if (appState.activeView === "connectors") {
    renderConnectorsWorkspace();
  } else {
    renderChat();
    renderViewerPane();
  }
}

function renderViewVisibility() {
  document.querySelectorAll(".mode-nav-item").forEach((btn) => {
    // Arena opens from Models, so Models stays lit while it is showing.
    const shown = appState.activeView === "arena" ? "models" : appState.activeView;
    btn.classList.toggle("active", btn.getAttribute("data-view") === shown);
  });
  const isChatOrCode = appState.activeView === "chat" || appState.activeView === "work" || appState.activeView === "code";
  els.viewChatCode.classList.toggle("hidden", !isChatOrCode);
  els.viewModels.classList.toggle("hidden", appState.activeView !== "models");
  els.viewTools.classList.toggle("hidden", appState.activeView !== "tools");
  els.viewArena.classList.toggle("hidden", appState.activeView !== "arena");
  els.viewLibrary.classList.toggle("hidden", appState.activeView !== "library");
  els.viewHome.classList.toggle("hidden", appState.activeView !== "home");
  els.viewKeelbot.classList.toggle("hidden", appState.activeView !== "keelbot");
  els.viewConnectors.classList.toggle("hidden", appState.activeView !== "connectors");
}

function renderSidebar() {
  const b = appState.bootstrap;
  if (!b) return;

  // Redrawing the list must not throw a keyboard user back to the top of the window.
  const focusedChat = els.sessionsList.contains(document.activeElement) ? document.activeElement.dataset.openChat : null;
  els.sessionsList.innerHTML = "";
  const projectsList = document.getElementById("projects-list");
  projectsList.innerHTML = `<button class="project-row ${!appState.activeProjectId ? "active" : ""}" data-project="">All conversations</button>` + (b.projects || []).map((project) => `<div class="project-row-wrap"><button class="project-row ${appState.activeProjectId === project.id ? "active" : ""}" data-project="${escapeHtml(project.id)}">${escapeHtml(project.name)}</button><button class="text-action" data-edit-project="${escapeHtml(project.id)}" aria-label="Edit ${escapeHtml(project.name)}">⋯</button></div>`).join("");
  projectsList.querySelectorAll("[data-project]").forEach((button) => { button.onclick = async () => {
    if (replyInTheWay()) return;
    appState.activeProjectId = button.dataset.project || null; appState.searchResults = null;
    const searchInput = document.getElementById("thread-search");
    if (searchInput) searchInput.value = "";
    const recent = chatsToOpen(b.sessions).find((session) => (session.project_id || null) === appState.activeProjectId);
    if (recent) await loadSession(recent.id);
    else {
      const project = b.projects?.find((p) => p.id === appState.activeProjectId);
      if (project?.workspace_path) appState.workspacePath = project.workspace_path;
      await createNewSession(project?.workspace_path ? "general" : "chat");
    }
  }; });
  projectsList.querySelectorAll("[data-edit-project]").forEach((button) => { button.onclick = () => everyday.editProject(button.dataset.editProject); });
  const visibleSessions = appState.searchResults || b.sessions.filter((session) => (!appState.activeProjectId || session.project_id === appState.activeProjectId) && (session.message_count > 0 || session.id === appState.session?.id || session.pinned));
  if (!visibleSessions.length) els.sessionsList.innerHTML = '<p class="sidebar-empty">No conversations found.</p>';
  for (const s of visibleSessions) {
    const row = document.createElement("div");
    row.className = `recent-item ${appState.session?.id === s.id ? "active" : ""}`;
    row.innerHTML = `
      <button class="recent-open" data-open-chat="${escapeHtml(s.id)}" ${appState.session?.id === s.id ? 'aria-current="true"' : ""}>
        <span class="recent-mode">${MODES[modeForPreset(s.app_preset)].title}</span><span class="recent-title">${s.pinned ? "⌑ " : ""}${escapeHtml(s.title)}</span>
        <span class="recent-age">${escapeHtml(formatRelativeTime(s.updated_at))}</span>
      </button>
      <button class="recent-del" title="Delete chat" aria-label="Delete chat ${escapeHtml(s.title)}">&times;</button>
    `;
    row.onclick = (e) => {
      if (e.target.closest(".recent-del")) return;
      loadSession(s.id);
    };
    row.querySelector(".recent-del").onclick = async (e) => {
      e.stopPropagation();
      if (replyInTheWay()) return;
      try {
        const remaining = await invoke("delete_session_cmd", { id: s.id });
        drafts.delete(s.id);
        try { localStorage.removeItem(`keel_draft_${s.id}`); } catch { /* Ignore storage errors. */ }
        if (appState.session?.id === s.id) {
          const visible = chatsToOpen(remaining);
          const sameProject = visible.find((item) => (item.project_id || null) === appState.activeProjectId);
          if (sameProject) {
            await loadSession(sameProject.id);
          } else if (!appState.activeProjectId && visible.length > 0) {
            await loadSession(visible[0].id);
          } else {
            await createNewSession("chat");
          }
        } else {
          await refreshBootstrap();
          renderSidebar();
        }
        showToast("Conversation deleted.");
        const undo = document.createElement("button"); undo.className = "text-action"; undo.textContent = "Undo";
        undo.onclick = async () => {
          try {
            await invoke("restore_thread", { id: s.id });
            await refreshBootstrap();
            await loadSession(s.id);
            showToast("Conversation restored.");
          } catch (err) {
            showToast(friendlyRuntimeError(err));
          }
        };
        document.getElementById("global-notice").appendChild(undo);
      } catch (err) {
        showToast(friendlyRuntimeError(err));
      }
    };
    els.sessionsList.appendChild(row);
    if (focusedChat === s.id) row.querySelector(".recent-open").focus({ preventScroll: true });
  }

  const rt = b.runtime;
  const setup = welcome.status();
  const status = assistantStatus({ runtime: rt, waking: appState.waking, setup });
  // The model's name is in the top bar, so this line says where it runs.
  const runningLabel =
    rt.state === "external"
      ? connectedExternalLocation(rt)
      : rt.state === "running" ? modelLocation(rt) : status.key === "setup" ? "Setting up your AI" : "No model loaded";
  const isLive = isRuntimeLive(rt);
  const fill = status.key === "setup" ? ` style="width:${Math.round(setup.fraction * 100)}%"` : "";
  const newThreadLabel = els.newAgentBtn?.querySelector("span");
  if (newThreadLabel) {
    newThreadLabel.textContent =
      appState.activeView === "code" ? "New code" : appState.activeView === "work" ? "New work" : "New chat";
  }
  const canOpenSetup = status.key === "setup" || status.key === "paused";
  els.sidebarRuntimeBox.classList.add("clickable");
  els.sidebarRuntimeBox.title = canOpenSetup ? "Open guided setup" : "Open Models";
  els.sidebarRuntimeBox.onclick = () => (canOpenSetup ? welcome.show() : setActiveView("models"));
  els.sidebarRuntimeBox.onkeydown = (ev) => {
    if (ev.key === "Enter" || ev.key === " ") {
      ev.preventDefault();
      els.sidebarRuntimeBox.click();
    }
  };
  els.sidebarRuntimeBox.innerHTML = `
    <span class="status-dot ${status.key === "setup" || status.key === "waking" ? "starting" : runtimeDotClass(rt)}"></span>
    <div class="sidebar-runtime-meta">
      <div class="sidebar-runtime-name">${escapeHtml(runningLabel)}</div>
      ${status.key === "setup" ? `<div class="sidebar-runtime-bar"><div class="sidebar-runtime-fill active"${fill}></div></div>` : ""}
    </div>
    <span class="sidebar-runtime-state">${escapeHtml(status.label)}</span>
  `;
  renderUpdateBanner();
}

function updateProgressLabel() {
  const p = appState.appUpdateProgress;
  if (!p) return "Downloading update…";
  if (p.needs_password) return "Waiting for your password…";
  if (p.done) return "Installing & restarting…";
  if (p.total_bytes > 0) {
    const pct = Math.min(100, Math.round((p.downloaded_bytes / p.total_bytes) * 100));
    return `Downloading… ${pct}%`;
  }
  return `Downloading… ${formatBytes(p.downloaded_bytes || 0)}`;
}

async function checkAppUpdate({ silent = false } = {}) {
  try {
    const info = await invoke("check_app_update");
    appState.appUpdate = info;
    if (info?.available) appState.appUpdateDismissed = false;
    renderUpdateBanner();
    return info;
  } catch (err) {
    if (!silent) showToast(friendlyRuntimeError(err));
    return null;
  }
}

async function installOrDownloadAppUpdate() {
  const info = appState.appUpdate;
  if (!info?.available || appState.appUpdateBusy) return;
  if (!info.can_install_in_place) {
    try {
      await invoke("open_external_link", { url: info.release_url });
    } catch (err) {
      showToast(friendlyRuntimeError(err));
    }
    return;
  }
  appState.appUpdateBusy = true;
  appState.appUpdateProgress = null;
  renderUpdateBanner();
  try {
    await invoke("install_app_update");
  } catch (err) {
    appState.appUpdateBusy = false;
    appState.appUpdateProgress = null;
    renderUpdateBanner();
    showToast(friendlyRuntimeError(err));
  }
}

function renderUpdateBanner() {
  const banner = els.updateBanner;
  if (!banner) return;
  const info = appState.appUpdate;
  if (!info?.available || appState.appUpdateDismissed) {
    banner.classList.add("hidden");
    banner.innerHTML = "";
    return;
  }
  const versionLabel = `v${String(info.version || "").replace(/^v/i, "")}`;
  const actionLabel = appState.appUpdateBusy
    ? updateProgressLabel()
    : info.can_install_in_place
      ? "Update & restart"
      : "Download update";
  banner.classList.remove("hidden");
  banner.innerHTML = `
    <div class="update-banner-head">
      <strong>Keel ${escapeHtml(versionLabel)} available</strong>
      ${appState.appUpdateBusy ? "" : '<button type="button" id="update-banner-dismiss" class="text-action" aria-label="Dismiss update notice">&times;</button>'}
    </div>
    <div class="update-banner-actions">
      <button type="button" id="update-banner-action" class="btn btn-primary btn-sm grow" ${appState.appUpdateBusy ? "disabled" : ""}>${escapeHtml(actionLabel)}</button>
    </div>
    ${appState.appUpdateBusy && appState.appUpdateProgress?.needs_password ? `<p class="muted" role="status">Your computer asks for your password to install the update. The command in that box is Keel's installer; it only installs the file Keel just checked.</p>` : ""}
  `;
  banner.querySelector("#update-banner-action")?.addEventListener("click", installOrDownloadAppUpdate);
  banner.querySelector("#update-banner-dismiss")?.addEventListener("click", () => {
    appState.appUpdateDismissed = true;
    renderUpdateBanner();
  });
}

function renderHeader() {
  const b = appState.bootstrap;
  if (!b) return;
  const rt = b.runtime;
  const isBusy = appState.waking || appState.busyModelAction === "starting";
  els.runtimeDot.className = `status-dot ${isBusy ? "starting" : runtimeDotClass(rt)}`;
  const selected = b.models.find(
    (m) => m.id === (rt.active_model_id || b.config.selected_model_id),
  );
  const setup = welcome.status();
  const location = rt.state === "external" ? connectedExternalLocation(rt) : modelLocation(rt);
  els.modelPillBtn.title = isRuntimeLive(rt) ? `${location} · Click to switch AI` : "Click to choose or start your AI";
  els.modelPillBtn.setAttribute("aria-expanded", String(appState.modelSwitcherOpen));
  els.modelPillLabel.textContent = setup.busy || setup.paused ? assistantStatus({ runtime: rt, setup }).label : isBusy ? "Waking up your AI…" : rt.state === "stopped" ? (b.models.some((m) => m.installed && !m.damaged) ? "Start your AI" : b.models.some((m) => m.damaged) ? "Repair your AI" : "Set up your AI") : rt.state === "error" ? "Model needs attention" :
    rt.state === "external"
      ? externalConnectedLabel(b, rt)
      : selected
        ? selected.name
        : b.config.selected_model_id || "Select model";
  renderModelSwitcher();

  const shortWs = shortPath(appState.workspacePath);
  const activeProj = b.projects?.find((p) => p.id === appState.activeProjectId);
  els.workspacePillLabel.textContent = appState.workspacePath
    ? activeProj ? `${activeProj.name} · ${shortWs}` : shortWs
    : activeProj ? activeProj.name : "Open folder";
  const attachBtn = document.getElementById("attach-docs-btn");
  if (attachBtn) {
    attachBtn.title =
      "Attach, drop or paste PDF, Word, Excel, PowerPoint, text, CSV, code, scans or photos. Keel reads the text on this computer; vision models also see the picture.";
  }

  const harness = b.harnesses.find((h) => h.id === b.config.harness_mode);
  const boundaryLimited = b.code_execution && !b.code_execution.can_run_commands;
  els.harnessPillLabel.textContent = boundaryLimited
    ? "Engine: Inspect & propose"
    : `Engine: ${harness ? harness.name.replace(" Harness", "") : "Keel"}`;
  els.harnessPillBtn.title = b.code_execution?.notice || "Agent harness";

  const counts = countStagedEdits(appState.session?.staged_edits ?? []);
  els.diffsPillLabel.textContent =
    counts.pending > 0
      ? `${counts.pending} pending`
      : `${counts.applied} applied`;
  els.diffsPillBtn.classList.toggle("has-pending", counts.pending > 0);
  els.telemetryRight.textContent = `Keel v${b.version}`;
  renderContextMeter();
  if (!appState.streaming) {
    const took = answerTimePhrase(appState.lastAnswerSeconds);
    const live = formatLiveTelemetry({
      location,
      messageCount: appState.session?.messages.length || 0,
      took,
      tokensPerSec: appState.lastTokensPerSec,
      completionTokens: appState.lastCompletionTokens,
    });
    els.telemetryLeft.textContent = appState.sendWhenReady ? "Your message sends as soon as your AI is ready" : isBusy ? "Waking up your AI. This takes a few seconds." : isRuntimeLive(rt) ? live : "Your AI is off. Send a message to start it.";
  }
  const mode = modeForPreset(appState.session?.app_preset);
  els.promptInput.placeholder = MODES[mode].placeholder;
  els.composerWsChip.textContent = appState.workspacePath ? shortWs : "Open folder";
  // Long folder names are cut with … in the pills; the full path is on hover.
  els.composerWsChip.title = appState.workspacePath || "Choose workspace folder";
  els.workspacePillLabel.parentElement.title = appState.workspacePath || "Choose workspace folder";
  // Once a folder is open the top bar shows it; here it is only a prompt to pick one.
  els.composerWsChip.classList.toggle("hidden", mode === "chat" || Boolean(appState.workspacePath));
  const show = topbarControls({
    view: appState.activeView,
    mode,
    hasFolder: Boolean(appState.workspacePath),
    hasEdits: counts.pending + counts.applied > 0,
  });
  els.workspacePillBtn.classList.toggle("hidden", !show.folder);
  els.harnessPillBtn.classList.toggle("hidden", !show.engine);
  document.getElementById("thread-settings-btn").classList.toggle("hidden", !show.threadSettings);
  els.toggleViewerBtn.classList.toggle("hidden", !show.inspector);
  els.diffsPillBtn.classList.toggle("hidden", !show.edits);
  els.publishPrBtn.classList.toggle("hidden", !show.publish);
  els.newChatBtn.disabled = appState.streaming;
  els.newAgentBtn.disabled = appState.streaming;
}

function activeContextBudget(b) {
  if (!b) return 0;
  const rt = b.runtime;
  if (rt?.active_context_size > 0) return rt.active_context_size;
  const selected = b.models?.find((m) => m.id === (rt?.active_model_id || b.config?.selected_model_id));
  const modelMax = selected?.context_size || 8192;
  const configured = b.config?.context_window || 0;
  const autoCtx = b.system_ram_gb >= 48 ? 32768 : b.system_ram_gb >= 16 ? 16384 : 8192;
  const desired = configured > 0 ? configured : autoCtx;
  return Math.min(desired, Math.max(modelMax, 2048));
}

function renderContextMeter() {
  const pill = els.contextMeterPill;
  const b = appState.bootstrap;
  if (!pill || !b) return;
  // Keel Code (CLI) reports its real context usage via `turn_summary` at turn end;
  // until then avoid summing raw saved transcripts (whole files from tool results)
  // which can wildly overcount compared to the CLI's compacted window.
  const cliCode = appState.session?.app_preset === "code" && b.config?.harness_mode === "keel-cli";
  const used = appState.lastContextTokens || (cliCode ? 0 : estimateSessionTokens(appState.session?.messages || []));
  const meter = formatContextMeter(used, activeContextBudget(b));
  if (!meter) {
    pill.textContent = "";
    pill.classList.add("hidden");
    pill.classList.remove("is-high");
    return;
  }
  pill.textContent = meter.label;
  pill.classList.remove("hidden");
  pill.classList.toggle("is-high", meter.isHigh);
  pill.title = meter.isHigh
    ? `Conversation memory is ${meter.percent}% full. Older turns summarize automatically when needed.`
    : `Conversation memory used (${meter.percent}%). Older turns summarize automatically when full.`;
}

function closeModelSwitcher() {
  if (!appState.modelSwitcherOpen) return;
  appState.modelSwitcherOpen = false;
  els.modelSwitcherMenu?.classList.add("hidden");
  els.modelPillBtn?.setAttribute("aria-expanded", "false");
}

async function switchToModel(modelId) {
  if (appState.busyModelId || appState.waking) return;
  closeModelSwitcher();
  return askBeforeStoppingWork("Switch to another model now?", "Switch model", () => startOtherModel(modelId));
}

async function startOtherModel(modelId) {
  appState.busyModelId = modelId;
  appState.busyModelAction = "starting";
  renderAll();
  try {
    await invoke("start_model", { modelId });
    await refreshBootstrap();
    const chosen = appState.bootstrap?.models?.find((m) => m.id === modelId);
    if (chosen) showToast(`${chosen.name} is ready.`);
  } catch (err) {
    await refreshBootstrap().catch(() => {});
    showToast(friendlyRuntimeError(err));
  } finally {
    appState.busyModelId = null;
    appState.busyModelAction = null;
    renderAll();
  }
}

async function downloadCatalogModel(modelId, { repair = false } = {}) {
  if (!repair) {
    try {
      const snap = await invoke("enqueue_model_download", { modelId });
      appState.downloadQueue = normalizeDownloadQueue(snap);
      renderModelsWorkspace();
      const item = downloadQueueItemForModel(appState.downloadQueue, modelId);
      if (item && item.status === "queued") {
        showToast(`Queued ${item.name} for background download.`);
      }
    } catch (err) {
      showToast(friendlyRuntimeError(err));
    }
    return;
  }
  if (appState.busyModelId) return;
  appState.busyModelId = modelId;
  appState.busyModelAction = "repairing";
  renderModelsWorkspace();
  try {
    await invoke("download_catalog_model", { modelId });
    await refreshBootstrap();
    const wasLive = isRuntimeLive(appState.bootstrap?.runtime);
    if (!wasLive) {
      appState.busyModelAction = "starting";
      renderAll();
      try {
        await invoke("start_model", { modelId });
        await refreshBootstrap();
        const chosen = appState.bootstrap?.models?.find((m) => m.id === modelId);
        showToast(`${chosen?.name || "Your AI"} is downloaded and ready.`);
      } catch (startErr) {
        showToast(`Downloaded, but couldn't start yet: ${friendlyRuntimeError(startErr)}`);
      }
    } else {
      showToast("Model repaired and ready to use.");
    }
  } catch (err) {
    await refreshBootstrap().catch(() => {});
    showToast(friendlyRuntimeError(err));
  } finally {
    appState.busyModelId = null;
    appState.busyModelAction = null;
    renderAll();
  }
}

async function cancelQueuedDownload(modelId) {
  try {
    const snap = await invoke("cancel_model_download", { modelId });
    appState.downloadQueue = normalizeDownloadQueue(snap);
    renderModelsWorkspace();
  } catch (err) {
    showToast(friendlyRuntimeError(err));
  }
}

async function prioritizeQueuedDownload(modelId) {
  try {
    const snap = await invoke("prioritize_model_download", { modelId });
    appState.downloadQueue = normalizeDownloadQueue(snap);
    renderModelsWorkspace();
  } catch (err) {
    showToast(friendlyRuntimeError(err));
  }
}

async function toggleDownloadQueuePaused() {
  try {
    const cmd = appState.downloadQueue?.paused ? "resume_download_queue" : "pause_download_queue";
    const snap = await invoke(cmd);
    appState.downloadQueue = normalizeDownloadQueue(snap);
    renderModelsWorkspace();
  } catch (err) {
    showToast(friendlyRuntimeError(err));
  }
}

/** Use this, not window.confirm: the app window blocks that one, and the answer counts as yes. */
function confirmAction(title, message, confirmLabel, onConfirm) {
  openModal(title, (body) => {
    body.innerHTML = `
      <p>${escapeHtml(message)}</p>
      <div class="row" style="justify-content:flex-end;margin-top:8px">
        <button id="confirm-cancel-btn" type="button" class="btn btn-ghost btn-sm">Cancel</button>
        <button id="confirm-ok-btn" type="button" class="btn btn-rust btn-sm">${escapeHtml(confirmLabel)}</button>
      </div>
    `;
    body.querySelector("#confirm-cancel-btn").onclick = closeModal;
    body.querySelector("#confirm-ok-btn").onclick = async () => {
      closeModal();
      await onConfirm();
    };
  });
}

/** Asks in place, for buttons inside Settings, where confirmAction would replace the window. */
function onSecondClick(btn, question, run) {
  const label = btn.dataset.label;
  if (label) {
    delete btn.dataset.label;
    btn.textContent = label;
    return run();
  }
  btn.dataset.label = btn.textContent;
  btn.textContent = question;
  setTimeout(() => {
    if (!btn.dataset.label) return;
    btn.textContent = btn.dataset.label;
    delete btn.dataset.label;
  }, 5000);
}

function modelIdForFile(path) {
  return appState.bootstrap?.models?.find((m) => m.local_path === String(path))?.id || null;
}

async function removeLocalModel(modelId) {
  if (appState.busyModelId) return;
  const model = appState.bootstrap?.models?.find((m) => m.id === modelId);
  const label = model ? `${model.name} (${formatBytes(model.bytes)})` : modelId;
  const linked = isLinkedModel(model, appState.bootstrap?.config);
  confirmAction(
    linked ? "Take this model off the list?" : "Remove model from this computer?",
    linked
      ? `Keel forgets ${label}. The file stays where it is: ${model.local_path}`
      : `This deletes ${label} from disk. You can download it again later.`,
    linked ? "Take off the list" : "Remove model",
    async () => {
      if (appState.busyModelId) return;
      appState.busyModelId = modelId;
      appState.busyModelAction = "removing";
      renderModelsWorkspace();
      try {
        await invoke("delete_model", { modelId });
        await refreshBootstrap();
        showToast(linked ? "Taken off the list. The file is still there." : "Model removed from this computer.");
      } catch (err) {
        showToast(friendlyRuntimeError(err));
      } finally {
        appState.busyModelId = null;
        appState.busyModelAction = null;
        renderAll();
      }
    },
  );
}

/** Connected external pill/sidebar label: remote keeps cost language; loopback stays local-only. */
function externalConnectedLabel(b, rt) {
  const location = connectedExternalLocation({
    state: "external",
    base_url: rt?.base_url || b.config.external_base_url || "",
  });
  const name = b.config.external_model_name;
  const remote = isRemoteModelServer(rt?.base_url || b.config.external_base_url || "");
  if (remote) return name ? `${name} · ${location}` : location;
  return name || location;
}

function tierLabel(model) {
  const b = appState.bootstrap;
  const failed = b?.model_checks?.[model.id]?.passed === false;
  return modelTierLabel(failed ? { ...model, checkPassed: false } : model, b?.offered_model_id);
}

function checkResultHtml(report) {
  if (!report) return `<p class="muted">${escapeHtml(modelCheckIntro())}</p>`;
  const items = (report.items || [])
    .map((item) => `<li>${escapeHtml(item.detail || item.name || "")}</li>`)
    .join("");
  const tone = report.slow ? ` class="check-slow"` : "";
  const speed = formatMeasuredSpeed(report.tokens_per_second);
  const speedHtml = speed
    ? `<p class="muted" style="margin-top:4px"><strong>Measured speed:</strong> ${escapeHtml(speed)}</p>`
    : "";
  return `<p${tone}>${escapeHtml(report.summary || "")}</p>${speedHtml}${items ? `<ul class="check-list">${items}</ul>` : ""}`;
}

function renderModelSwitcher() {
  const menu = els.modelSwitcherMenu;
  const b = appState.bootstrap;
  if (!menu || !b) return;
  menu.classList.toggle("hidden", !appState.modelSwitcherOpen);
  if (!appState.modelSwitcherOpen) return;

  const rt = b.runtime;
  const healthy = b.models.filter((m) => m.installed && !m.damaged);
  const damaged = b.models.filter((m) => m.damaged);
  const busy = Boolean(appState.busyModelId || appState.waking);

  let html = "";
  if (rt.state === "external") {
    const extUrl = rt.base_url || b.config.external_base_url || "";
    const extName = b.config.external_model_name || connectedExternalLocation({ state: "external", base_url: extUrl });
    html += `
      <div class="switcher-section-label">CONNECTED APP</div>
      <div class="switcher-item active">
        <span class="switcher-item-main">
          <strong>${escapeHtml(extName)}</strong>
          <span class="switcher-item-sub">${escapeHtml(serverDataNotice(extUrl))}</span>
        </span>
        <span class="switcher-check">✓</span>
      </div>
      ${billingNote(extUrl) ? `<div class="switcher-note">${billingNote(extUrl)}</div>` : ""}
      <button type="button" class="switcher-item" id="switcher-test-provider">
        <span class="switcher-item-main">
          <strong>Test connection</strong>
          <span class="switcher-item-sub" id="switcher-provider-status">Not checked yet</span>
        </span>
      </button>
      <button type="button" class="switcher-item" id="switcher-use-builtin" ${busy ? "disabled" : ""}>
        <span class="switcher-item-main">
          <strong>Switch back to built-in AI</strong>
          <span class="switcher-item-sub">Run locally inside Keel</span>
        </span>
      </button>
      <div class="switcher-divider"></div>
    `;
  }

  if (healthy.length > 0) {
    html += `<div class="switcher-section-label">ON THIS COMPUTER</div>`;
    for (const m of healthy) {
      const isActive = rt.state === "running" && rt.active_model_id === m.id;
      const tier = tierLabel(m);
      const ctxLabel = isActive && rt.active_context_size ? ` · ${formatTokenCount(rt.active_context_size)} context` : "";
      html += `
        <button type="button" class="switcher-item ${isActive ? "active" : ""}" data-switch-model="${escapeHtml(m.id)}" role="menuitem" ${busy ? "disabled" : ""}>
          <span class="switcher-item-main">
            <strong>${escapeHtml(m.name)}</strong>
            <span class="switcher-item-sub">${tier ? `${escapeHtml(tier)} · ` : ""}${formatBytes(m.bytes)}${escapeHtml(ctxLabel)}</span>
          </span>
          <span class="switcher-check">${isActive ? "✓" : ""}</span>
        </button>
      `;
    }
  }

  if (damaged.length > 0) {
    html += `<div class="switcher-section-label">NEEDS ATTENTION</div>`;
    for (const m of damaged) {
      html += `
        <button type="button" class="switcher-item damaged" data-inspect-damaged="${escapeHtml(m.id)}" role="menuitem">
          <span class="switcher-item-main">
            <strong>${escapeHtml(m.name)}</strong>
            <span class="switcher-item-sub">Damaged download · click to repair</span>
          </span>
          <span class="model-badge warn">Repair</span>
        </button>
      `;
    }
  }

  html += `<div class="switcher-divider"></div>`;
  if (isRuntimeLive(rt)) {
    html += `<button type="button" class="switcher-item" id="switcher-stop" role="menuitem"><span>Turn AI off</span></button>`;
  }
  html += `<button type="button" class="switcher-item" id="switcher-discover" role="menuitem"><span>Discover or add .gguf…</span></button>`;
  html += `<button type="button" class="switcher-item" id="switcher-browse" role="menuitem"><span>Browse &amp; manage models…</span></button>`;

  menu.innerHTML = html;
  menu.querySelectorAll("[data-switch-model]").forEach((btn) => {
    btn.onclick = () => switchToModel(btn.dataset.switchModel);
  });
  menu.querySelectorAll("[data-inspect-damaged]").forEach((btn) => {
    btn.onclick = () => {
      closeModelSwitcher();
      appState.selectedModelInspectorId = btn.dataset.inspectDamaged;
      setActiveView("models");
    };
  });
  menu.querySelector("#switcher-test-provider")?.addEventListener("click", async () => {
    const paint = (text) => {
      const slot = document.getElementById("switcher-provider-status");
      if (slot) slot.textContent = text;
    };
    paint("Checking…");
    try {
      const health = await invoke("check_external_provider");
      if (!health.reachable) {
        paint(`Not reachable: ${friendlyRuntimeError(health.error || "no answer")}`);
        return;
      }
      const count = health.models?.length || 0;
      const first = health.models?.[0];
      paint(
        `Reachable in ${health.latency_ms} ms${count ? ` · ${count} model${count === 1 ? "" : "s"}${first ? ` · ${first}` : ""}` : ""}`,
      );
    } catch (err) {
      paint(friendlyRuntimeError(err));
    }
  });
  menu.querySelector("#switcher-use-builtin")?.addEventListener("click", async () => {
    closeModelSwitcher();
    try {
      await invoke("clear_external_endpoint");
      forgetTyped(els.viewModels, EXTERNAL_SERVER_FIELDS);
      await refreshBootstrap();
      renderAll();
      if (modelToWake(appState.bootstrap)) await wakeAssistant();
    } catch (err) {
      showToast(friendlyRuntimeError(err));
    }
  });
  menu.querySelector("#switcher-stop")?.addEventListener("click", async () => {
    closeModelSwitcher();
    await turnAiOff();
  });
  menu.querySelector("#switcher-discover")?.addEventListener("click", () => {
    closeModelSwitcher();
    appState.modelFilter = "discover";
    setActiveView("models");
    if (!appState.discoverLoaded) loadDiscoverModels(appState.discoverQuery);
  });
  menu.querySelector("#switcher-browse")?.addEventListener("click", () => {
    closeModelSwitcher();
    setActiveView("models");
  });
}

async function turnAiOff() {
  await askBeforeStoppingWork("Turn the AI off now?", "Turn off", async () => {
    try {
      await invoke("stop_runtime");
      await refreshBootstrap();
      renderAll();
    } catch (err) {
      showToast(friendlyRuntimeError(err));
    }
  });
}

function renderChat() {
  const s = appState.session;
  const b = appState.bootstrap;
  if (!s || !b) return;

  if (s.messages.length === 0 && !appState.streaming) {
    const preset = b.presets.find((p) => p.id === s.app_preset) || b.presets[0];
    const project = b.projects?.find((p) => p.id === appState.activeProjectId);
    const starters = preset.starters
      .map(
        (st) =>
          `<button class="starter-card" data-starter="${escapeHtml(st)}">${escapeHtml(st)}</button>`,
      )
      .join("");
    const live = isRuntimeLive(b.runtime);
    const setup = welcome.status();
    const setupBusy = setup.busy;
    const canWake = Boolean(modelToWake(b));
    const mode = modeForPreset(preset.id);
    const needsFolder = mode !== "chat" && !appState.workspacePath;
    const creativePreset = mode === "work" && preset.id !== "general";
    const recentFolders = needsFolder
      ? (b.config?.recent_workspaces || []).slice(0, 4)
      : [];
    const recentFoldersHtml = recentFolders.length
      ? `<div class="recent-folders-row">${recentFolders.map((dir) => `<button type="button" class="btn btn-ghost btn-sm" data-recent-folder="${escapeHtml(dir)}" title="${escapeHtml(dir)}">${escapeHtml(shortPath(dir))}</button>`).join("")}</div>`
      : "";
    const action = needsFolder
      ? `${creativePreset ? '<button class="btn btn-primary" id="empty-create-folder">Start a new project</button> ' : ""}<button class="btn ${creativePreset ? "btn-ghost" : "btn-primary"}" id="empty-open-folder">${creativePreset ? "Use an existing folder" : "Open folder"}</button>${preset.id === "general" ? ' <button class="btn btn-ghost" id="empty-sample-folder">Try with sample files</button>' : ""}${recentFoldersHtml}`
      : live || appState.waking ? "" : setup.paused ? '<button class="btn btn-primary" id="chat-setup-btn">Resume setup</button>' : setupBusy ? '<button class="btn btn-primary" id="chat-setup-btn">See setup progress</button>' : canWake ? '<button class="btn btn-primary" id="chat-setup-btn">Start your AI</button>' : '<button class="btn btn-primary" id="chat-setup-btn">Set up my AI</button>';
    const status = appState.waking ? '<p class="empty-status" role="status">Waking up your AI. You can type your question now.</p>' : "";
    const openCli = preset.id === "code" && b.config.harness_mode === "keel-cli"
      ? '<button class="btn btn-ghost" id="empty-open-cli-session">Open CLI session</button>' : "";
    const journalBtns =
      preset.id === "code" && s.keel_session_log
        ? '<button class="btn btn-ghost" id="empty-reveal-cli-journal">Show journal</button><button class="btn btn-ghost" id="empty-export-cli-journal">Export journal</button>'
        : "";
    const boundaryNotice =
      preset.id === "code" && b.code_execution?.notice
        ? `<p id="code-boundary-notice" class="empty-status" role="status">${escapeHtml(b.code_execution.notice)}</p>`
        : "";
    const heading = preset.id === "chat" && !project ? "What can I help with?" : preset.title;
    els.chatScroll.innerHTML = `
      <div class="empty-state">
        ${project ? `<span class="eyebrow">${escapeHtml(project.name)}</span>` : ""}
        <h1>${escapeHtml(heading)}</h1>
        <p>${escapeHtml(preset.summary)}</p>
        ${action}${openCli}${journalBtns}${status}${boundaryNotice}
        ${creativePreset ? '<p class="muted">Pick an example to edit before sending.</p>' : ""}
        <div class="starters-grid">${starters}</div>
      </div>
    `;
    els.chatScroll.querySelector("#chat-setup-btn")?.addEventListener("click", () => (canWake && !setupBusy && !setup.paused ? wakeAssistant() : welcome.show()));
    els.chatScroll.querySelector("#empty-open-folder")?.addEventListener("click", () => openWorkspace());
    els.chatScroll.querySelector("#empty-create-folder")?.addEventListener("click", () => openWorkspace({ creation: preset.id }));
    els.chatScroll.querySelector("#empty-sample-folder")?.addEventListener("click", () => openWorkspace({ sample: true }));
    els.chatScroll.querySelectorAll("[data-recent-folder]").forEach((btn) => {
      btn.addEventListener("click", () => openWorkspace({ folderPath: btn.getAttribute("data-recent-folder") }));
    });
    els.chatScroll.querySelector("#empty-open-cli-session")?.addEventListener("click", importKeelSession);
    els.chatScroll.querySelector("#empty-reveal-cli-journal")?.addEventListener("click", () => revealKeelSessionLog());
    els.chatScroll.querySelector("#empty-export-cli-journal")?.addEventListener("click", () => exportKeelSessionLog());
    els.chatScroll.querySelectorAll("[data-starter]").forEach((btn) => {
      btn.onclick = async () => {
        els.promptInput.value = btn.dataset.starter;
        saveDraft();
        if (creativePreset) {
          if (needsFolder) await openWorkspace({ creation: preset.id, carryDraft: true });
          autoSizePromptInput();
          els.promptInput.focus();
        } else {
          await sendCurrentPrompt();
        }
      };
    });
    return;
  }

  const shouldStick = els.chatScroll.scrollHeight - els.chatScroll.scrollTop - els.chatScroll.clientHeight < 100;
  const oldTop = els.chatScroll.scrollTop;
  const details = new Map([...els.chatScroll.querySelectorAll("details[data-details-id]")].map((d) => [d.dataset.detailsId, d.open]));
  drawnEditLayout = editLayout();
  let html = "";
  for (const msg of s.messages) {
    html += renderMessageHtml(msg);
  }

  if (appState.streaming) {
    html += `<div id="streaming-msg" class="msg assistant">${renderStreamingInnerHtml()}</div>`;
  }

  els.chatScroll.innerHTML = html;
  els.chatScroll.querySelectorAll("details[data-details-id]").forEach((d) => { if (details.has(d.dataset.detailsId)) d.open = details.get(d.dataset.detailsId); });
  if (appState.streaming ? appState.followRun : shouldStick) scrollChatToEnd();
  else els.chatScroll.scrollTop = oldTop;
  updateJumpLatest();
}

/*
 * Following a running reply is a choice the person makes by scrolling, not a
 * distance check on every update: opening the Thinking box or a big tool result
 * used to push the view past "near the bottom" and it never followed again.
 */
let programmaticScroll = false;
function chatAtEnd() {
  return els.chatScroll.scrollHeight - els.chatScroll.scrollTop - els.chatScroll.clientHeight < 100;
}
function scrollChatToEnd() {
  programmaticScroll = true;
  els.chatScroll.scrollTop = els.chatScroll.scrollHeight;
  const release = () => { programmaticScroll = false; };
  if (typeof requestAnimationFrame === "function") requestAnimationFrame(release);
  else release();
}
function updateJumpLatest() {
  els.jumpLatestBtn?.classList.toggle("hidden", !(appState.streaming && !appState.followRun));
}

let streamingRafId = null;
let streamingStartedAt = 0;

/** The line under a running reply that has no words yet. */
function waitingLine() {
  if (els.approvalSlot.querySelector(".approval-card")) return "Waiting for your answer below…";
  return runProgress({
    tools: appState.streamingTools,
    plan: appState.streamingPlan,
    seconds: streamingStartedAt ? (Date.now() - streamingStartedAt) / 1000 : 0,
  });
}

/** The time moves even while a slow step sends nothing. */
setInterval(() => {
  const line = appState.streaming && document.getElementById("run-progress");
  if (line) line.textContent = waitingLine();
}, 1000);

function renderStreamingInnerHtml() {
  const subagents = appState.streamingSubagents || [];
  const subagentHtml = subagents.length
    ? `<div class="subagent-strip" role="status" aria-live="polite">${subagents
        .map(
          (label) =>
            `<span class="subagent-pill"><span class="subagent-dot" aria-hidden="true"></span>${escapeHtml(label)}</span>`
        )
        .join("")}</div>`
    : "";
  const toolsHtml = appState.streamingTools.map(renderToolOrEditHtml).join("");
  const elapsed = streamingStartedAt ? Math.max(1, Math.round((Date.now() - streamingStartedAt) / 1000)) : 0;
  const thinkingSummary = appState.streamingText
    ? "Thinking"
    : `Thinking…${elapsed ? ` (${elapsed}s)` : ""}`;
  const thinkingHtml = appState.streamingThinking
    ? `<details class="thinking-box" data-details-id="live-thought"><summary>${thinkingSummary}</summary><pre class="mono">${escapeHtml(appState.streamingThinking)}</pre></details>`
    : "";
  // Once steps have run, the line stays below the text until the reply is finished.
  const progress = !appState.streamingText || appState.streamingTools.length
    ? `<p class="muted" id="run-progress">${escapeHtml(waitingLine())}</p>`
    : "";
  const bodyContent = appState.streamingText
    ? renderMarkdown(appState.streamingText) + progress
    : appState.streamingThinking && !appState.streamingTools.length
      ? `<p class="muted">Reasoning locally…</p>`
      : progress;
  return `${thinkingHtml}${subagentHtml}${toolsHtml}<div class="bubble markdown-body">${bodyContent}</div>`;
}

function updateStreamingNode() {
  streamingRafId = null;
  if (!appState.streaming) return;
  const node = document.getElementById("streaming-msg");
  if (!node) {
    renderChat();
    return;
  }
  const oldTop = els.chatScroll.scrollTop;
  const details = new Map([...node.querySelectorAll("details[data-details-id]")].map((d) => [d.dataset.detailsId, d.open]));
  node.innerHTML = renderStreamingInnerHtml();
  node.querySelectorAll("details[data-details-id]").forEach((d) => { if (details.has(d.dataset.detailsId)) d.open = details.get(d.dataset.detailsId); });
  if (appState.followRun) scrollChatToEnd();
  else els.chatScroll.scrollTop = oldTop;
  updateJumpLatest();
}

function scheduleStreamingUpdate() {
  if (streamingRafId !== null) return;
  if (typeof requestAnimationFrame === "function") {
    streamingRafId = requestAnimationFrame(updateStreamingNode);
  } else {
    updateStreamingNode();
  }
}

/**
 * A reply that lands while the window is hidden should reach the user without
 * opening the app. Best-effort: notification support differs per desktop.
 */
function notifyHiddenReply() {
  try {
    if (typeof document === "undefined" || document.visibilityState !== "hidden") return;
    const reply = String(appState.streamingText || "").replace(/\s+/g, " ").trim();
    const title = appState.session?.title?.trim() || "Keel finished";
    const body = reply ? (reply.length > 180 ? `${reply.slice(0, 177)}…` : reply) : "Your reply is ready.";
    invoke("notify_turn_finished", { title, body }).catch(() => {});
  } catch {
    /* notifications are best-effort */
  }
}

/**
 * A run that stops for approval waits until someone answers. If the user is in
 * another window, tell them; otherwise a long Code run can sit idle unseen.
 */
function notifyApprovalNeeded(ev) {
  try {
    if (typeof document === "undefined" || document.hasFocus()) return;
    const what = String(ev?.summary || ev?.command || ev?.tool || ev?.name || "").replace(/\s+/g, " ").trim();
    const body = what ? `Keel wants to run: ${what.length > 160 ? `${what.slice(0, 157)}…` : what}` : "Keel is waiting for your approval.";
    invoke("notify_turn_finished", { title: "Approval needed", body }).catch(() => {});
  } catch {
    /* notifications are best-effort */
  }
}

let voiceRecorder = null;
let voiceTranscribing = false;
let readAloudAudio = null;
let readAloudMessageId = null;
let readAloudButton = null;
let readAloudLabel = "";

// null means "not known yet"; only a confirmed missing pack changes the click.
let voiceSttReady = null;
let voiceTtsReady = null;

async function refreshSpeechAvailability() {
  try {
    const [voice, packs] = await Promise.all([invoke("voice_status"), invoke("list_audio_packs")]);
    voiceSttReady = voice.installed || speechReady(packs, "stt");
    voiceTtsReady = voice.installed || speechReady(packs, "tts");
  } catch {
    voiceSttReady = null;
    voiceTtsReady = null;
  }
  paintMicAvailability();
}

function paintMicAvailability() {
  if (!els.micBtn) return;
  els.micBtn.classList.toggle("needs-setup", voiceSttReady === false);
  setMicState(voiceTranscribing ? "busy" : voiceRecorder ? "recording" : "idle");
}

/** Open Settings at the speech card instead of failing after a recording. */
function openSpeechSetup() {
  openCustomizeModal({ section: "voice" });
  requestAnimationFrame(() => {
    const card = document.getElementById("voice-card");
    if (!card) return;
    card.classList.add("highlight");
    card.scrollIntoView({ block: "center", behavior: "smooth" });
    setTimeout(() => card.classList.remove("highlight"), 2400);
  });
}

const VOICE_SAMPLES = {
  fi: "Hei! Minä olen Keel. Luen vastaukset ääneen tällä tietokoneella.",
  en: "Hello! I am Keel. I read answers aloud on this computer.",
};

/** The one-button Voice card. It may be redrawn while its download runs. */
async function renderVoiceCard() {
  const slot = () => document.getElementById("voice-card-body");
  if (!slot()) return;
  let status;
  try {
    status = await invoke("voice_status");
  } catch (error) {
    if (slot()) slot().textContent = friendlyRuntimeError(error);
    return;
  }
  if (!slot()) return;
  const size = formatBytes(status.bytes);
  if (!status.available) {
    slot().innerHTML = `<p class="muted">Voice is not ready for this kind of computer yet. You can use your own programs below.</p>`;
  } else if (appState.voiceInstalling) {
    const last = appState.downloadProgress.voice;
    const pct = last?.total_bytes ? Math.round((last.downloaded_bytes / last.total_bytes) * 100) : 0;
    slot().innerHTML = `
      <div class="row" style="gap:10px;align-items:center">
        <span class="grow" role="status">Setting up Voice · <span id="dl-prog-voice" class="muted">${last ? `${formatBytes(last.downloaded_bytes)} (${pct}%)` : "Starting…"}</span></span>
        <button type="button" class="btn btn-sm btn-ghost" id="voice-cancel">Cancel</button>
      </div>
      <div class="model-dl-track"><div id="dl-bar-voice" class="model-dl-fill" style="width:${pct}%"></div></div>`;
    slot().querySelector("#voice-cancel").onclick = async (event) => {
      event.target.disabled = true;
      await invoke("cancel_tool_download").catch((error) => showToast(friendlyRuntimeError(error)));
    };
  } else if (status.installed) {
    slot().innerHTML = `
      <p>Ready. Click the microphone next to the message box to speak, or <strong>Read aloud</strong> under an answer to listen.</p>
      <div class="row" style="gap:6px;flex-wrap:wrap">
        <button type="button" class="btn btn-sm btn-ghost" data-voice-sample="fi">Hear Finnish</button>
        <button type="button" class="btn btn-sm btn-ghost" data-voice-sample="en">Hear English</button>
        <button type="button" class="btn btn-sm btn-ghost" id="voice-remove">Remove</button>
      </div>`;
    slot().querySelectorAll("[data-voice-sample]").forEach((button) => {
      const language = button.dataset.voiceSample;
      const label = button.textContent;
      button.onclick = async () => {
        await toggleReadAloud({ id: `voice-sample-${language}`, content: VOICE_SAMPLES[language] }, button, label);
      };
    });
    const remove = slot().querySelector("#voice-remove");
    remove.onclick = () => onSecondClick(remove, `Click again to delete ${size}`, async () => {
      try {
        stopReadAloud();
        await invoke("remove_voice");
      } catch (error) {
        showToast(friendlyRuntimeError(error));
      }
      await refreshSpeechAvailability();
      await renderVoiceCard();
    });
  } else {
    slot().innerHTML = `<button type="button" class="btn btn-primary" id="voice-install">Set up Voice (${size})</button>`;
    slot().querySelector("#voice-install").onclick = installVoice;
  }
}

async function installVoice() {
  if (appState.voiceInstalling) return;
  appState.voiceInstalling = true;
  delete appState.downloadProgress.voice;
  renderVoiceCard();
  try {
    const status = await invoke("install_voice");
    showToast(status.installed ? "Voice is ready." : "Stopped. Setting up Voice again continues where it left off.");
  } catch (error) {
    showToast(friendlyRuntimeError(error));
  } finally {
    appState.voiceInstalling = false;
    await refreshSpeechAvailability();
    await renderVoiceCard();
  }
}

function setMicState(state) {
  if (!els.micBtn) return;
  els.micBtn.classList.toggle("recording", state === "recording");
  els.micBtn.classList.toggle("busy", state === "busy");
  els.micBtn.setAttribute("aria-pressed", state === "recording" ? "true" : "false");
  els.micBtn.title =
    state === "recording"
      ? "Stop and transcribe"
      : state === "busy"
        ? "Transcribing…"
        : voiceSttReady === false
          ? "Set up speech to record a message"
          : "Record and transcribe locally";
}

function insertTranscript(text) {
  const existing = els.promptInput.value;
  const joined = existing && !/\s$/.test(existing) ? `${existing} ${text}` : `${existing}${text}`;
  els.promptInput.value = joined;
  autoSizePromptInput();
  saveDraft();
  els.promptInput.focus();
}

async function toggleVoiceRecording() {
  if (voiceTranscribing) return;
  if (!voiceRecorder && voiceSttReady === false) {
    openSpeechSetup();
    return;
  }
  if (voiceRecorder) {
    const recorder = voiceRecorder;
    voiceRecorder = null;
    setMicState("busy");
    voiceTranscribing = true;
    try {
      const wav = await recorder.stop();
      if (!wav || wav.byteLength <= 44) {
        showToast("That recording was empty.");
        return;
      }
      const transcript = await invoke("transcribe_voice", { audioBase64: wavToBase64(wav) });
      const text = String(transcript || "").trim();
      if (!text) {
        showToast("Heard nothing to transcribe. Try again a little closer to the mic.");
        return;
      }
      insertTranscript(text);
    } catch (error) {
      showToast(voiceSetupHint(error) || friendlyRuntimeError(error) || "Could not transcribe that clip.");
    } finally {
      voiceTranscribing = false;
      setMicState("idle");
      renderHeader();
    }
    return;
  }
  try {
    voiceRecorder = await startVoiceCapture({
      maxSeconds: MAX_VOICE_SECONDS,
      onTick: (seconds) => {
        if (!els.micBtn) return;
        els.micBtn.dataset.elapsed = formatRecordingTime(seconds);
      },
      onLimit: () => {
        showToast(`Recording stopped at ${formatRecordingTime(MAX_VOICE_SECONDS)}.`);
        toggleVoiceRecording();
      },
    });
    setMicState("recording");
    showToast("Recording. Click the mic again to transcribe.");
  } catch (error) {
    voiceRecorder = null;
    setMicState("idle");
    showToast(voiceSetupHint(error) || "Could not start recording.");
  }
}

function stopReadAloud(restoreLabel = true) {
  if (readAloudAudio) {
    readAloudAudio.pause();
    readAloudAudio.removeAttribute("src");
    readAloudAudio.load?.();
    readAloudAudio = null;
  }
  if (readAloudButton && restoreLabel) {
    readAloudButton.textContent = readAloudLabel;
    readAloudButton.disabled = false;
  }
  readAloudMessageId = null;
  readAloudButton = null;
}

async function toggleReadAloud(message, button, label = "Read aloud") {
  if (!message) return;
  if (voiceTtsReady === false) {
    openSpeechSetup();
    return;
  }
  if (readAloudMessageId === message.id) {
    stopReadAloud();
    return;
  }
  stopReadAloud();
  readAloudMessageId = message.id;
  readAloudButton = button;
  readAloudLabel = label;
  button.textContent = "Speaking…";
  button.disabled = true;
  try {
    const src = await invoke("speak_reply", { text: message.content });
    if (readAloudMessageId !== message.id) return;
    const audio = new Audio(src);
    readAloudAudio = audio;
    audio.onended = () => stopReadAloud();
    audio.onerror = () => { stopReadAloud(); showToast("Could not play that speech file."); };
    button.textContent = "Stop";
    button.disabled = false;
    await audio.play();
  } catch (error) {
    stopReadAloud();
    showToast(
      voiceSetupHint(error) || friendlyRuntimeError(error),
    );
  }
}

function renderMessageHtml(msg) {
  const documents = (msg.attachments || []).map((doc) => `<button class="attachment-chip" data-message-source="${escapeHtml(doc.id)}">${attachmentThumbHtml(doc) || "▤ "}${escapeHtml(doc.name)}</button>`).join("");
  const disabled = appState.streaming ? "disabled" : "";
  if (msg.role === "user") {
    const editBtn = msg.unsent
      ? ""
      : `<div class="message-actions"><button class="text-action" data-edit-message="${escapeHtml(msg.id)}" ${disabled}>Edit</button></div>`;
    return `<div class="msg user" data-message-id="${escapeHtml(msg.id)}">${documents ? `<div class="message-sources">${documents}</div>` : ""}<div class="bubble">${escapeHtml(msg.content)}</div>${editBtn}</div>`;
  }
  const thinkingHtml = msg.thinking
    ? `<details class="thinking-box" data-details-id="thinking-${escapeHtml(msg.id)}"><summary>Thinking</summary><pre class="mono">${escapeHtml(msg.thinking)}</pre></details>` : "";
  const toolsHtml = (msg.tool_calls || []).map(renderToolOrEditHtml).join("");
  const lastUser = [...appState.session.messages].reverse().find((m) => m.role === "user");
  const isLastMsg = msg === appState.session.messages[appState.session.messages.length - 1];
  const canRetry = !msg.unsent && isLastMsg && !(msg.tool_calls?.length) && lastUser && !lastUser.unsent;
  const interrupted = msg.status === "failed" || msg.status === "stopped";
  const canContinue = !msg.unsent && isLastMsg && interrupted;
  const retrySendBtn = msg.unsent
    ? `<button class="text-action" data-retry-unsent ${disabled}>Retry send</button>`
    : "";
  const continueBtn = canContinue
    ? `<button class="text-action" data-continue-message ${disabled}>Continue</button>`
    : "";
  const speakBtn = String(msg.content || "").trim()
    ? `<button class="text-action" data-speak-message="${escapeHtml(msg.id)}">Read aloud</button>`
    : "";
  return `<div class="msg assistant" data-message-id="${escapeHtml(msg.id)}">${thinkingHtml}${toolsHtml}<div class="bubble markdown-body">${renderMarkdown(msg.content)}</div>
    ${interrupted ? `<span class="reply-status">${unfinishedReplyNote(msg)}</span>` : ""}
    <div class="message-actions"><button class="text-action" data-copy-message="${escapeHtml(msg.id)}">Copy</button>${speakBtn}${continueBtn}${retrySendBtn}${canRetry ? `<button class="text-action" data-retry-message="${escapeHtml(lastUser.id)}" ${disabled}>Try again</button>` : ""}</div></div>`;
}

function handleAgentEvent(ev) {
  if (!ev || !ev.type) return;
  if (ev.type === "thinking_delta") {
    if (appState.thoughtAfterTool) {
      appState.thoughtAfterTool = false;
      appState.streamingThinking = withParagraphBreak(appState.streamingThinking);
    }
    appState.streamingThinking += ev.text;
    scheduleStreamingUpdate();
    return;
  } else if (ev.type === "content_delta") {
    // Narration after a tool step starts a new paragraph (matches the saved reply).
    if (appState.streamingAfterTool) {
      appState.streamingAfterTool = false;
      appState.streamingText = withParagraphBreak(appState.streamingText);
    }
    appState.streamingText += ev.text;
    scheduleStreamingUpdate();
    return;
  } else if (ev.type === "compacted") {
    if (ev.note) showToast(ev.note);
    return;
  } else if (ev.type === "subagent_start" || ev.type === "subagent_end") {
    appState.streamingSubagents = reduceSubagentEvent(appState.streamingSubagents, ev);
    if (appState.streaming && els.telemetryLeft) {
      const summary = formatActiveSubagentsSummary(appState.streamingSubagents);
      els.telemetryLeft.textContent = summary ? `Working · ${summary}` : "Working";
    }
  } else if (ev.type === "tool_call_start") {
    appState.streamingAfterTool = true;
    appState.thoughtAfterTool = true;
    appState.streamingTools.push({
      name: ev.name,
      arguments: ev.arguments || {},
      result: null,
      is_error: false,
      edit_id: null,
    });
  } else if (ev.type === "plan_updated") {
    appState.streamingPlan = ev.steps || [];
  } else if (ev.type === "staged_edit_added") {
    if (appState.session) {
      upsertStagedEdit(appState.session.staged_edits, ev.edit);
      appState.selectedEditId = ev.edit.id;
      appState.viewerFile = ev.edit.path;
      renderHeader();
    }
  } else if (ev.type === "tool_call_result") {
    const last = [...appState.streamingTools]
      .reverse()
      .find((t) => t.name === ev.name && t.result === null);
    if (last) {
      last.result = ev.result;
      last.is_error = ev.is_error;
      last.edit_id = ev.edit_id || last.edit_id || null;
    }
  } else if (ev.type === "approval_required") {
    els.telemetryLeft.textContent = "Waiting for approval";
    renderApprovalCard(ev);
    notifyApprovalNeeded(ev);
    if (!MODES[appState.activeView]) showToast("Approval needed in your active conversation.");
    if (appState.activeView === "home") renderHomeView();
  } else if (ev.type === "turn_finished") {
    appState.streamingSubagents = [];
    const fromServer = Number(ev.elapsed_secs);
    const fromClock = streamingStartedAt ? (Date.now() - streamingStartedAt) / 1000 : 0;
    appState.lastAnswerSeconds = fromServer > 0 ? fromServer : fromClock;
    appState.lastTokensPerSec = Number(ev.tokens_per_sec) > 0 ? Number(ev.tokens_per_sec) : 0;
    appState.lastCompletionTokens = Number(ev.completion_tokens) > 0 ? Number(ev.completion_tokens) : 0;
    const totalUsed =
      Number(ev.context_tokens || 0) ||
      Number(ev.prompt_tokens || 0) + Number(ev.completion_tokens || 0);
    if (totalUsed > 0) appState.lastContextTokens = totalUsed;
    renderContextMeter();
    const tps = appState.lastTokensPerSec > 0 ? ` · ${appState.lastTokensPerSec.toFixed(1)} tok/s` : "";
    const toks = appState.lastCompletionTokens > 0 ? ` · ${appState.lastCompletionTokens} tokens` : "";
    const took = answerTimePhrase(appState.lastAnswerSeconds);
    els.telemetryLeft.textContent = `${modelLocation(appState.bootstrap.runtime)}${took ? ` · ${took}` : ""}${tps}${toks || " · Finished"}`;
    notifyHiddenReply();
  }
  updateStreamingNode();
  if (["staged_edit_added", "turn_finished"].includes(ev.type)) {
    if (!appState.viewerOpen && ev.type === "staged_edit_added") {
      appState.viewerOpen = true;
      appState.viewerTab = modeForPreset(appState.session?.app_preset) === "code" ? "diff" : "preview";
    }
    if (appState.viewerOpen) renderViewerPane();
  }
}

function approvalPreviewHtml({ tool, arguments: args }) {
  const lines = isConnectorTool(tool) ? connectorPreview(args) : approvalPreview(args);
  if (!lines.length) return "";
  const rows = lines
    .map((line) => `<div class="diff-line diff-${line.kind}">${escapeHtml(line.text) || "&nbsp;"}</div>`)
    .join("");
  return `<div class="diff-lines approval-preview">${rows}</div>`;
}

function renderApprovalCard(req) {
  els.approvalSlot.innerHTML = `
    <div class="approval-card">
      <div><strong>Approval required:</strong> ${escapeHtml(approvalTitle(req))}</div>
      ${approvalPreviewHtml(req)}
      <div class="approval-actions">
        <button id="appr-once" class="btn btn-primary btn-sm">Allow once</button>
        <button id="appr-always" class="btn btn-sm">Allow for this chat</button>
        <button id="appr-deny" class="btn btn-rust btn-sm">Deny</button>
      </div>
    </div>
  `;
  const decide = async (decision) => {
    els.approvalSlot.innerHTML = "";
    // The run carries on (or skips the tool): stop saying it waits for you.
    if (appState.streaming) els.telemetryLeft.textContent = decision === "deny" ? "Skipped that step · working" : "Working";
    updateStreamingNode();
    await invoke("respond_approval", { id: req.id, decision });
    if (appState.activeView === "home") renderHomeView();
  };
  document.getElementById("appr-once").onclick = () => decide("allow_once");
  document.getElementById("appr-always")?.addEventListener("click", () => decide("allow_always"));
  document.getElementById("appr-deny").onclick = () => decide("deny");
}

async function sendCurrentPrompt() {
  await sendPrompt();
}

/** With `text`, sends that and leaves what is in the message box alone. */
async function sendPrompt(text = null) {
  if (appState.streaming || appState.choosingWorkspace || !appState.session) return;
  const prompt = text || els.promptInput.value.trim() || (appState.pendingDocuments.length ? "Summarize the attached documents and highlight the key points." : "");
  if (!prompt) return;
  if (!appState.workspacePath && modeForPreset(appState.session.app_preset) !== "chat") {
    if (await openWorkspace({ carryDraft: true })) await sendPrompt(text);
    return;
  }
  const harnessMode = appState.bootstrap.config.harness_mode;
  const blocked = promptBlockReason(appState.session, appState.bootstrap.runtime,
    appState.workspacePath, harnessMode);
  if (blocked) {
    // A stopped model is not a dead end: start it (or finish setup) and send afterwards.
    const otherReason = promptBlockReason(appState.session, { state: "running" }, appState.workspacePath, harnessMode);
    if (otherReason) showNotice(otherReason);
    else waitForAssistant(text);
    return;
  }
  clearNotice();
  els.approvalSlot.innerHTML = "";

  const documents = text ? [] : appState.pendingDocuments;
  if (!text) {
    appState.pendingDocuments = [];
    els.promptInput.value = "";
    saveDraft();
    renderAttachmentChips();
    autoSizePromptInput();
  }
  // Remove any previous failed-to-send placeholder pair before appending the fresh attempt.
  appState.session.messages = appState.session.messages.filter((m) => !m.unsent);
  appState.session.messages.push({
    id: `local-${Date.now()}`,
    role: "user",
    content: prompt,
    attachments: documents,
    thinking: null,
    tool_calls: [],
    unsent: true,
    created_at: Math.floor(Date.now() / 1000),
  });

  appState.streaming = true;
  appState.followRun = true;
  streamingStartedAt = Date.now();
  appState.streamingText = "";
  appState.streamingAfterTool = false;
  appState.thoughtAfterTool = false;
  appState.streamingThinking = "";
  appState.streamingTools = [];
  appState.streamingPlan = [];
  appState.streamingSubagents = [];
  els.sendBtn.classList.add("hidden");
  els.stopBtn.classList.remove("hidden");
  els.telemetryLeft.textContent = "Working";
  renderChat();

  try {
    appState.session = await invoke("send_message", {
      input: {
        session_id: appState.session.id,
        prompt,
        enable_thinking: els.thinkingToggle.checked,
        attachments: documents,
        selected_file: modeForPreset(appState.session.app_preset) !== "chat" && appState.viewerOpen ? appState.viewerFile : null,
        workspace_path: appState.workspacePath,
      },
    });
    await refreshBootstrap();
    if (appState.session.staged_edits?.length > 0) {
      const latest = appState.session.staged_edits[appState.session.staged_edits.length - 1];
      appState.selectedEditId = latest.id;
      appState.viewerFile = latest.path;
      if (previewableDraft(latest)) {
        appState.viewerOpen = true;
        appState.viewerTab = "preview";
      }
    }
  } catch (err) {
    if (!text) {
      els.promptInput.value = prompt;
      appState.pendingDocuments = documents;
      saveDraft(); renderAttachmentChips(); autoSizePromptInput();
    }
    appState.session.messages.push({
      id: `err-${Date.now()}`,
      role: "assistant",
      content: friendlyRuntimeError(err),
      thinking: null,
      tool_calls: [],
      unsent: true,
      created_at: Math.floor(Date.now() / 1000),
    });
  } finally {
    appState.streaming = false;
    appState.streamingSubagents = [];
    updateJumpLatest();
    streamingStartedAt = 0;
    if (streamingRafId !== null && typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(streamingRafId);
      streamingRafId = null;
    }
    els.sendBtn.classList.remove("hidden");
    els.stopBtn.classList.add("hidden");
    els.approvalSlot.innerHTML = "";
    renderAll();
  }
}

function renderViewerPane() {
  els.viewerPane.classList.toggle("hidden", !appState.viewerOpen || appState.activeView === "chat");
  document.querySelectorAll("[data-viewer-tab]").forEach((tab) => {
    tab.classList.toggle("active", tab.getAttribute("data-viewer-tab") === appState.viewerTab);
  });
  if (editLayout() !== drawnEditLayout && appState.session) renderChat();
  if (!appState.viewerOpen) return;
  renderViewerOptions();
  loadViewerContent();
}

function renderViewerOptions() {
  const draftFiles = (appState.session?.staged_edits || []).filter(waitingFile).map((edit) => edit.path);
  const files = [...new Set([...appState.workspaceFiles.filter((f) => !f.endsWith("/")), ...draftFiles])];
  if (appState.viewerFile && !files.includes(appState.viewerFile)) {
    files.unshift(appState.viewerFile);
  } else if (!appState.viewerFile) {
    appState.viewerFile =
      detectViewerForPreset(appState.session?.app_preset || "general", files) || files[0] || null;
  }
  els.viewerFileSelect.innerHTML = files
    .map(
      (f) =>
        `<option value="${escapeHtml(f)}" ${f === appState.viewerFile ? "selected" : ""}>${escapeHtml(f)}</option>`,
    )
    .join("");
}

/** Reverse an applied change on disk (Keel CLI edits are written directly). */
async function undoEdit(editId, btn) {
  if (btn) btn.disabled = true;
  try {
    const sessionId = appState.session.id;
    const updated = await invoke("undo_staged_edit_cmd", { sessionId, editId });
    if (appState.session?.id !== sessionId) return;
    appState.session = updated;
    await refreshWorkspaceFiles();
    renderAll();
    showToast("Change undone.");
  } catch (err) {
    showToast(String(err).replace(/^Error:\s*/, ""));
    if (btn) btn.disabled = false;
  }
}

function diffViewCallbacks() {
  const edits = appState.session?.staged_edits || [];
  return {
    edits,
    onSelect: (editId) => {
      appState.selectedEditId = editId;
      loadViewerContent();
    },
    onApprove: async (editId, btn) => {
      if (btn) btn.disabled = true;
      try {
        const sessionId = appState.session.id;
        const updated = await invoke("apply_staged_edit_cmd", { sessionId, editId });
        if (appState.session?.id !== sessionId) return;
        appState.session = updated;
        await refreshWorkspaceFiles();
        renderAll();
      } catch (err) {
        showToast(friendlyRuntimeError(err));
        if (btn) btn.disabled = false;
      }
    },
    onUndo: undoEdit,
    onReject: async (editId, btn) => {
      if (btn) btn.disabled = true;
      try {
        appState.session = await invoke("discard_staged_edit_cmd", { sessionId: appState.session.id, editId });
        renderAll();
      } catch (err) {
        showToast(friendlyRuntimeError(err));
        if (btn) btn.disabled = false;
      }
    },
  };
}

/** Fill the message box instead of sending: the error text comes from the page. */
function askToFixPage(prompt) {
  els.promptInput.value = prompt;
  saveDraft();
  autoSizePromptInput();
  els.promptInput.focus();
}

// Files load at different speeds. Only the newest request may fill the panel,
// or a slow preview replaces what was opened after it, even in another chat.
let viewerRequest = 0;

async function loadViewerContent() {
  const request = ++viewerRequest;
  const outdated = () => request !== viewerRequest;
  if (appState.viewerTab === "diff") {
    const edits = appState.session?.staged_edits || [];
    const activeEdit =
      edits.find((e) => e.id === appState.selectedEditId) ||
      edits.find((e) => e.path === appState.viewerFile) ||
      edits[edits.length - 1] ||
      null;
    if (modeForPreset(appState.session?.app_preset) === "code") {
      await renderCodeWorktreePane(els.viewerContent, activeEdit, outdated);
      return;
    }
    renderDiffView(els.viewerContent, activeEdit, diffViewCallbacks());
    return;
  }

  const ws = activeWorkspacePath();
  if (!ws || !appState.viewerFile) {
    renderViewer(els.viewerContent, null, "");
    return;
  }
  const file = appState.viewerFile;
  const sessionId = appState.session?.id;
  const draft = appState.viewerTab === "preview" && [...(appState.session?.staged_edits || [])].reverse()
    .find((edit) => edit.path === file && waitingFile(edit));
  if (draft) {
    if (appState.streaming) {
      els.viewerContent.innerHTML = '<div class="viewer-empty" role="status">Preparing the draft for preview…</div>';
      return;
    }
    let sheets = null;
    let word = null;
    if (isWorkbook(file) || isWordFile(file)) {
      try {
        if (isWordFile(file)) word = await invoke("preview_word_draft", { sessionId, editId: draft.id });
        else sheets = await invoke("preview_workbook_draft", { sessionId, editId: draft.id });
      } catch (err) {
        if (!outdated()) els.viewerContent.innerHTML = `<div class="viewer-empty">${escapeHtml(String(err))}</div>`;
        return;
      }
    }
    const content = /\.html?$/i.test(file)
      ? await inlineWorkspaceImages(draft.new_content, file, (relPath) =>
        invoke(relPath.toLowerCase().endsWith(".png") ? "read_workspace_png" : "read_workspace_image", {
          workspacePath: ws, relPath,
        }))
      : draft.new_content;
    if (outdated() || appState.session?.id !== sessionId || appState.viewerFile !== file || appState.viewerTab !== "preview"
        || !appState.session.staged_edits.some((edit) => edit.id === draft.id && waitingFile(edit))) return;
    if (sheets) renderWorkbook(els.viewerContent, sheets);
    else if (word !== null) renderDocument(els.viewerContent, word);
    else renderViewer(els.viewerContent, file, content, { draft: true, onFixPage: askToFixPage });
    const bar = document.createElement("div");
    bar.className = "viewer-toolbar creative-draft-bar";
    bar.innerHTML = `
      <div class="grow">
        <strong>Ready to save</strong>
        <span class="muted" title="${escapeHtml(ws)}">${escapeHtml(shortPath(ws))}/${escapeHtml(file)}</span>
      </div>
      <button type="button" class="btn btn-primary btn-sm" id="save-creative-draft">
        ${CREATIVE_SAVE_LABELS[appState.session.app_preset] || "Save file"}
      </button>`;
    bar.querySelector("button").onclick = (event) => diffViewCallbacks().onApprove(draft.id, event.currentTarget);
    els.viewerContent.prepend(bar);
    return;
  }
  try {
    if (/\.(png|jpe?g|webp|gif|svg)$/i.test(appState.viewerFile)) {
      const cmd = appState.viewerFile.toLowerCase().endsWith(".png") ? "read_workspace_png" : "read_workspace_image";
      const src = await invoke(cmd, { workspacePath: ws, relPath: appState.viewerFile });
      if (outdated()) return;
      if (typeof src === "string" && src.startsWith("data:image/")) {
        els.viewerContent.innerHTML = `<img class="generated-image" alt="${escapeHtml(appState.viewerFile)}" src="${escapeHtml(src)}" />`;
      } else {
        els.viewerContent.innerHTML = `<div class="viewer-empty">Could not preview this image.</div>`;
      }
      return;
    }
    if (isWorkbook(appState.viewerFile)) {
      const sheets = await invoke("read_workspace_workbook", { workspacePath: ws, relPath: appState.viewerFile });
      if (!outdated()) renderWorkbook(els.viewerContent, sheets);
      return;
    }
    if (isWordFile(appState.viewerFile) || /\.(pdf|pptx|pptm|ppsx)$/i.test(appState.viewerFile)) {
      const text = await invoke("read_workspace_document", { workspacePath: ws, relPath: appState.viewerFile });
      if (!outdated()) renderDocument(els.viewerContent, text);
      return;
    }
    let content = await invoke("read_workspace_file_raw", {
      workspacePath: ws,
      relPath: appState.viewerFile,
    });
    if (outdated()) return;
    if (appState.viewerTab === "code") {
      renderCodeView(els.viewerContent, appState.viewerFile, content);
    } else {
      if (/\.html?$/i.test(appState.viewerFile)) {
        content = await inlineWorkspaceImages(content, appState.viewerFile, (relPath) =>
          invoke(relPath.toLowerCase().endsWith(".png") ? "read_workspace_png" : "read_workspace_image", { workspacePath: ws, relPath }));
        if (outdated()) return;
      }
      renderViewer(els.viewerContent, appState.viewerFile, content, {
        onFixPage: askToFixPage,
        onPrint: (sideways) => invoke("prepare_print", { sideways }).catch(() => {}),
        onExportHtml: async (name, html) => {
          try {
            const saved = await invoke("export_html_file", { fileName: name, html });
            if (saved) showToast(`Saved to ${saved}`);
          } catch (err) {
            showToast(friendlyRuntimeError(err));
          }
        },
      });
    }
  } catch (err) {
    if (outdated()) return;
    els.viewerContent.innerHTML = `<div class="viewer-empty">${escapeHtml(String(err))}</div>`;
  }
}

async function renderCodeWorktreePane(container, activeEdit, outdated) {
  const session = appState.session;
  const checkout = session?.code_checkout;
  const wrap = document.createElement("div");
  wrap.className = "viewer-scroll diff-pane-wrap";

  const card = document.createElement("div");
  card.id = "code-worktree-card";
  card.className = "worktree-card";

  if (!checkout) {
    // Once files were changed directly, a checkout no longer protects that work.
    const changed = (session?.staged_edits || []).some((edit) => edit.status === "applied");
    card.innerHTML = `
      <div class="worktree-head">
        <strong>Isolated checkout</strong>
        <span class="muted">${changed ? "Not used for the changes so far" : "Protects your working tree"}</span>
      </div>
      <p class="muted">${changed
        ? "This chat already changed files in your folder. You can still start a checkout for the next steps. It begins from your last commit, so changes you have not committed are not in it."
        : "Run Code edits and tests in a detached Git worktree from HEAD, review the full patch, and apply or undo cleanly."}</p>
      <div class="worktree-actions">
        <button id="code-worktree-create" class="btn ${changed ? "" : "btn-primary "}btn-sm" ${appState.workspacePath ? "" : "disabled"}>Start isolated checkout</button>
      </div>
    `;
    card.querySelector("#code-worktree-create").onclick = async (event) => {
      event.target.disabled = true;
      try {
        appState.session = await invoke("create_code_worktree", { sessionId: session.id });
        showToast("Isolated checkout ready.");
        await refreshWorkspaceFiles();
        await loadViewerContent();
      } catch (err) {
        showNotice(String(err));
        event.target.disabled = false;
      }
    };
  } else {
    let patch = null;
    let patchError = null;
    try {
      patch = await invoke("review_code_worktree", { sessionId: session.id });
    } catch (err) {
      patchError = String(err);
    }
    const testRun = session.last_code_test;
    const applied = session.applied_code_patch;
    const baseShort = (checkout.base || "").slice(0, 8);
    card.innerHTML = `
      <div class="worktree-head">
        <div>
          <strong>Isolated checkout</strong>
          <span class="worktree-badge mono">base ${escapeHtml(baseShort)}</span>
          ${applied ? '<span class="worktree-badge worktree-badge-ok">Applied</span>' : ""}
        </div>
        <button id="code-worktree-remove" class="btn btn-ghost btn-sm">Discard checkout</button>
      </div>
      <div class="worktree-test-row">
        <input id="code-test-cmd" class="input grow mono" value="${escapeHtml(testRun?.command || "")}" placeholder="Test command (e.g. pytest -q or cargo test)" />
        <button id="code-test-run" class="btn btn-sm">Run test</button>
      </div>
      ${
        testRun
          ? `<div class="worktree-test-result ${testRun.passed ? "passed" : "failed"}">
              <div class="worktree-test-meta">
                <strong>${testRun.passed ? "Passed" : "Failed"}</strong>
                <span class="mono">exit ${testRun.exit_code} · ${escapeHtml(testRun.command)}</span>
              </div>
              ${testRun.output ? `<pre class="worktree-test-out mono">${escapeHtml(testRun.output)}</pre>` : ""}
            </div>`
          : ""
      }
      <div class="worktree-patch-head">
        <span>${
          patchError
            ? escapeHtml(patchError)
            : patch?.paths?.length
              ? `Full patch (${patch.paths.length} file${patch.paths.length === 1 ? "" : "s"}): ${escapeHtml(patch.paths.join(", "))}`
              : "No changes in isolated checkout yet."
        }</span>
        <div class="worktree-actions">
          <button id="code-patch-apply" class="btn btn-primary btn-sm" ${patch?.paths?.length ? "" : "disabled"}>Apply patch to repo</button>
          ${applied ? '<button id="code-patch-undo" class="btn btn-rust btn-sm">Undo applied patch</button>' : ""}
        </div>
      </div>
      ${patch?.diff ? `<div class="worktree-diff-wrap">${renderDiffHtml(patch.diff)}</div>` : ""}
    `;
    card.querySelector("#code-test-cmd")?.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter") {
        ev.preventDefault();
        card.querySelector("#code-test-run")?.click();
      }
    });
    card.querySelector("#code-test-run").onclick = async () => {
      const cmd = card.querySelector("#code-test-cmd").value.trim();
      if (!cmd) return;
      card.querySelector("#code-test-run").disabled = true;
      try {
        appState.session = await invoke("run_code_test", { sessionId: session.id, command: cmd });
        await loadViewerContent();
      } catch (err) {
        showNotice(String(err));
        card.querySelector("#code-test-run").disabled = false;
      }
    };
    card.querySelector("#code-patch-apply").onclick = async (event) => {
      if (!patch) return;
      event.target.disabled = true;
      try {
        appState.session = await invoke("apply_code_worktree", { sessionId: session.id, patch });
        showToast("Reviewed patch applied to your repo.");
        await refreshWorkspaceFiles();
        await loadViewerContent();
      } catch (err) {
        showNotice(String(err));
        event.target.disabled = false;
      }
    };
    card.querySelector("#code-patch-undo")?.addEventListener("click", async (event) => {
      event.target.disabled = true;
      try {
        appState.session = await invoke("undo_code_worktree", { sessionId: session.id });
        showToast("Reverted Keel's applied patch.");
        await refreshWorkspaceFiles();
        await loadViewerContent();
      } catch (err) {
        showNotice(String(err));
        event.target.disabled = false;
      }
    });
    card.querySelector("#code-worktree-remove").onclick = (event) => {
      confirmAction(
        "Discard isolated checkout?",
        "This removes the temporary Git worktree and any unapplied changes inside it. Your original repository folder is not touched.",
        "Discard checkout",
        async () => {
          event.target.disabled = true;
          try {
            appState.session = await invoke("remove_code_worktree", { sessionId: session.id });
            showToast("Isolated checkout removed.");
            await refreshWorkspaceFiles();
            await loadViewerContent();
          } catch (err) {
            showNotice(String(err));
            event.target.disabled = false;
          }
        },
      );
    };
  }

  wrap.appendChild(card);
  if (activeEdit) {
    const stagedWrap = document.createElement("div");
    renderDiffView(stagedWrap, activeEdit, diffViewCallbacks());
    wrap.appendChild(stagedWrap);
  }
  if (outdated()) return;
  container.innerHTML = "";
  container.appendChild(wrap);
}

async function loadDiscoverModels(query = appState.discoverQuery) {
  if (appState.discoverLoading) return;
  appState.discoverLoading = true;
  appState.discoverError = null;
  appState.discoverLoaded = true;
  renderModelsWorkspace();
  try {
    const trimmed = (query || "").trim();
    const list = await invoke("discover_models_cmd", {
      query: trimmed || null,
      limit: 24,
    });
    appState.discoverModels = Array.isArray(list) ? list : [];
  } catch (err) {
    appState.discoverError = friendlyRuntimeError(err);
  } finally {
    appState.discoverLoading = false;
    if (appState.activeView === "models") renderModelsWorkspace();
  }
}

async function cancelLinkDownload() {
  const download = appState.linkDownload;
  if (!download) return;
  download.cancelled = true;
  download.progress = "Cancelling…";
  renderModelsWorkspace();
  try {
    await invoke("cancel_huggingface_download");
  } catch (err) {
    download.cancelled = false;
    showToast(friendlyRuntimeError(err));
  }
}

async function downloadHuggingFaceModel(url, label = "model") {
  if (appState.busyModelId) return;
  const trimmed = (url || "").trim();
  if (!trimmed) {
    showToast("Paste a Hugging Face model link or owner/repo name first.");
    return;
  }
  appState.busyModelId = "hf-custom";
  appState.busyModelAction = "downloading";
  const download = { url: trimmed, name: label, progress: "Starting…", cancelled: false };
  appState.linkDownload = download;
  renderModelsWorkspace();
  try {
    const beforeIds = new Set((appState.bootstrap?.models || []).map((m) => m.id));
    await invoke("download_huggingface_gguf", { url: trimmed });
    if (document.getElementById("ws-hf-url")?.value.trim() === trimmed) forgetTyped(els.viewModels, ["ws-hf-url"]);
    appState.linkDownload = null;
    await refreshBootstrap();
    const added = (appState.bootstrap?.models || []).find((m) => !beforeIds.has(m.id));
    if (added) {
      appState.selectedModelInspectorId = added.id;
      appState.modelFilter = "all";
      if (!isRuntimeLive(appState.bootstrap?.runtime)) {
        appState.busyModelAction = "starting";
        renderAll();
        try {
          await invoke("start_model", { modelId: added.id });
          await refreshBootstrap();
          showToast(`${added.name} is downloaded and ready.`);
        } catch (startErr) {
          showToast(`Downloaded, but couldn't start yet: ${friendlyRuntimeError(startErr)}`);
        }
      } else {
        showToast(`${added.name} downloaded. Click Use to switch to it.`);
      }
    } else {
      showToast("Model downloaded. Click Use to start it.");
    }
  } catch (err) {
    showToast(download.cancelled ? "Download cancelled." : friendlyRuntimeError(err));
  } finally {
    appState.linkDownload = null;
    appState.busyModelId = null;
    appState.busyModelAction = null;
    renderAll();
  }
}

const EXTERNAL_SERVER_FIELDS = ["ws-ext-url", "ws-ext-name", "ws-ext-key", "ws-ext-remote"];
const CUSTOM_TOOL_FIELDS = ["mcp-name", "mcp-cmd", "mcp-args", "mcp-env", "mcp-scope"];

function renderModelsWorkspace() {
  const b = appState.bootstrap;
  if (!b) return;
  const rt = b.runtime;
  const isDiscover = appState.modelFilter === "discover";
  const filtered = isDiscover ? [] : filterModels(b.models, appState.modelSearchQuery, appState.modelFilter);
  const inspected =
    b.models.find((m) => m.id === appState.selectedModelInspectorId) ||
    b.models.find((m) => m.id === rt.active_model_id) ||
    b.models.find((m) => m.id === b.config.selected_model_id) ||
    b.models[0];
  const anyBusy = Boolean(appState.busyModelId || appState.waking);
  const installedFileNames = new Set(
    b.models.filter((m) => m.installed).map((m) => (m.file_name || "").toLowerCase()),
  );

  const queue = normalizeDownloadQueue(
    appState.downloadQueue?.items?.length ? appState.downloadQueue : b.download_queue,
  );
  const queueSummaryText = downloadQueueSummary(queue);
  const queueCardHtml = queue.items.length
    ? `
      <div class="card" id="models-download-queue">
        <div class="row" style="justify-content:space-between;align-items:center">
          <strong style="font-size:calc(13px * var(--text-scale))">${escapeHtml(queueSummaryText)}</strong>
          <button id="dl-queue-toggle-pause" type="button" class="btn btn-ghost btn-sm">${queue.paused ? "Resume queue" : "Pause queue"}</button>
        </div>
        <div class="stack" style="gap:6px;margin-top:8px">
          ${queue.items
            .map((item, idx) => {
              const statusLabel =
                item.status === "downloading"
                  ? "Downloading"
                  : item.status === "paused"
                    ? "Paused"
                    : item.status === "failed"
                      ? `Failed${item.error ? `: ${item.error}` : ""}`
                      : "Queued";
              const canMoveUp = item.status === "queued" && idx > (queue.active_model_id ? 1 : 0);
              return `
                <div class="row" style="justify-content:space-between;font-size:calc(12.5px * var(--text-scale));gap:8px">
                  <span class="grow"><strong>${escapeHtml(item.name)}</strong> · <span class="muted">${escapeHtml(statusLabel)}</span></span>
                  <div class="row" style="gap:4px">
                    ${canMoveUp ? `<button type="button" class="btn btn-ghost btn-sm" data-queue-up="${escapeHtml(item.model_id)}">Next</button>` : ""}
                    ${item.status === "failed" ? `<button type="button" class="btn btn-ghost btn-sm" data-dl-model="${escapeHtml(item.model_id)}">Retry</button>` : ""}
                    <button type="button" class="btn btn-ghost btn-sm" data-queue-cancel="${escapeHtml(item.model_id)}">Cancel</button>
                  </div>
                </div>
              `;
            })
            .join("")}
        </div>
      </div>
    `
    : "";

  const linkDownload = appState.linkDownload;
  const linkDownloadHtml = linkDownload
    ? `
      <div class="card" id="link-download">
        <div class="row" style="justify-content:space-between;font-size:calc(12.5px * var(--text-scale));gap:8px">
          <span class="grow">Downloading <strong>${escapeHtml(linkDownload.name)}</strong> · <span id="link-download-progress" class="muted">${escapeHtml(linkDownload.progress)}</span></span>
          <button id="link-download-cancel" type="button" class="btn btn-ghost btn-sm" ${linkDownload.cancelled ? "disabled" : ""}>Cancel</button>
        </div>
      </div>
    `
    : "";

  const rowsHtml = filtered
    .map((m) => {
      const isRunning = rt.active_model_id === m.id && rt.state === "running";
      const isSelected = inspected?.id === m.id;
      const isThisBusy = appState.busyModelId === m.id;
      const queueItem = downloadQueueItemForModel(queue, m.id);
      const isQueuedActive = queueItem?.status === "downloading";
      const isQueuedWaiting = queueItem?.status === "queued";
      const isQueuedPaused = queueItem?.status === "paused";
      const tier = tierLabel(m);
      const badgeClass = m.damaged ? "model-badge warn" : isRunning ? "model-badge live" : "model-badge";
      const badgeText = m.damaged ? "Needs repair" : isRunning ? "In use" : tier;
      const fitOpts = {
        vramTotalMib: b.computer?.vram_total_mib || 0,
        vramKind: b.computer?.vram_kind || "",
        target: rt.external_backend === "fastflowlm" ? "npu" : b.config?.run_where || "auto",
      };
      const fitBadge = !m.damaged ? modelFitBadge(m.bytes, b.system_ram_gb, fitOpts) : null;
      const fitBadgeClass =
        fitBadge?.tone === "good"
          ? "model-badge live"
          : fitBadge?.tone === "warn" || fitBadge?.tone === "bad"
            ? "model-badge warn"
            : "model-badge";
      const measuredTps = formatMeasuredSpeed(b.model_checks?.[m.id]?.tokens_per_second);
      const subText = m.damaged
        ? m.damage_reason || "This download looks incomplete or damaged."
        : `${m.detail} · ${formatBytes(m.bytes)}${measuredTps ? ` · ${measuredTps}` : ""}`;
      const isDownloading = isQueuedActive || (isThisBusy && ["downloading", "repairing"].includes(appState.busyModelAction));
      let actionHtml = "";
      if (m.damaged) {
        actionHtml = `
          <div class="model-row-actions">
            <button class="pill-action-get" data-repair-model="${escapeHtml(m.id)}" ${anyBusy ? "disabled" : ""}>${isThisBusy && appState.busyModelAction === "repairing" ? "Repairing…" : "Repair"}</button>
            <button class="btn btn-ghost btn-sm" data-del-model="${escapeHtml(m.id)}" ${anyBusy ? "disabled" : ""}>Remove</button>
          </div>
        `;
      } else if (m.installed) {
        const label = isThisBusy && appState.busyModelAction === "starting" ? "Starting…" : isRunning ? "In use" : "Use";
        actionHtml = `<button class="pill-action-use" data-start-model="${escapeHtml(m.id)}" ${anyBusy || isRunning ? "disabled" : ""}>${label}</button>`;
      } else if (isQueuedActive || isQueuedWaiting || isQueuedPaused) {
        const statusText = isQueuedActive ? "Downloading…" : isQueuedPaused ? "Paused" : "Queued";
        actionHtml = `
          <div class="model-row-actions">
            <span class="model-badge">${statusText}</span>
            <button class="btn btn-ghost btn-sm" data-queue-cancel="${escapeHtml(m.id)}">Cancel</button>
          </div>
        `;
      } else {
        const label = queueItem?.status === "failed" ? "Retry" : "Download";
        actionHtml = `<button class="pill-action-get" data-dl-model="${escapeHtml(m.id)}">${label}</button>`;
      }
      const prog = appState.downloadProgress[m.id];
      const progPct = prog?.total_bytes ? Math.round((prog.downloaded_bytes / prog.total_bytes) * 100) : 0;
      const progLabel =
        isDownloading && prog
          ? prog.done
            ? "Downloaded"
            : `${formatBytes(prog.downloaded_bytes)}${progPct ? ` (${progPct}%)` : ""}`
          : "";
      const progWidth = isDownloading && prog ? (prog.done ? 100 : progPct) : 0;
      return `
        <div class="model-clean-row ${isSelected ? "active" : ""} ${m.damaged ? "damaged" : ""}" data-select-model="${escapeHtml(m.id)}">
          <div class="grow">
            <div class="model-clean-title">
              <button type="button" class="model-name-btn" aria-pressed="${isSelected}">${escapeHtml(m.name)}</button>
              ${badgeText ? `<span class="${badgeClass}">${escapeHtml(badgeText)}</span>` : ""}
              ${fitBadge ? `<span class="${fitBadgeClass}" title="${escapeHtml(fitBadge.detail)}">${escapeHtml(fitBadge.status)}</span>` : ""}
            </div>
            <div class="model-clean-sub">
              ${escapeHtml(subText)}
              <span id="dl-prog-${escapeHtml(m.id)}" style="color:var(--accent);margin-left:6px">${escapeHtml(progLabel)}</span>
            </div>
            ${
              isDownloading
                ? `<div class="model-dl-track"><div id="dl-bar-${escapeHtml(m.id)}" class="model-dl-fill" style="width:${progWidth}%"></div></div>`
                : ""
            }
          </div>
          ${actionHtml}
        </div>
      `;
    })
    .join("");

  let discoverHtml = "";
  if (isDiscover) {
    const visibleDiscover = appState.discoverModels.filter((item) => {
      if (!appState.discoverOnlyFitting) return true;
      if (!item.bytes) return true;
      const badge = modelFitBadge(item.bytes, b.system_ram_gb, {
        vramTotalMib: b.computer?.vram_total_mib || 0,
        vramKind: b.computer?.vram_kind || "",
        target: rt.external_backend === "fastflowlm" ? "npu" : b.config?.run_where || "auto",
      });
      return badge?.status !== "Won't fit";
    });
    if (appState.discoverLoading) {
      discoverHtml = `<div class="card"><span class="muted">Checking trending GGUF models on Hugging Face…</span></div>`;
    } else if (appState.discoverError) {
      discoverHtml = `<div class="card"><div class="muted">${escapeHtml(appState.discoverError)}</div><div><button id="discover-retry-btn" class="btn btn-sm">Try again</button></div></div>`;
    } else if (!visibleDiscover.length) {
      discoverHtml = `<div class="card"><span class="muted">${
        appState.discoverOnlyFitting && appState.discoverModels.length
          ? "No trending models fit this computer's memory with the fit filter on."
          : "No GGUF models found. Try another search."
      }</span></div>`;
    } else {
      discoverHtml = visibleDiscover
        .map((item) => {
          const fitBadge = item.bytes
            ? modelFitBadge(item.bytes, b.system_ram_gb, {
                vramTotalMib: b.computer?.vram_total_mib || 0,
                vramKind: b.computer?.vram_kind || "",
                target: rt.external_backend === "fastflowlm" ? "npu" : b.config?.run_where || "auto",
              })
            : null;
          const already = installedFileNames.has((item.file_name || "").toLowerCase());
          const sizeText = item.bytes ? formatBytes(item.bytes) : "Size unknown";
          const metaParts = [
            item.author,
            item.quantization,
            sizeText,
            fitBadge ? fitBadge.detail : null,
            item.likes ? `${item.likes} likes` : null,
          ].filter(Boolean);
          return `
            <div class="model-clean-row">
              <div class="grow">
                <div class="model-clean-title">
                  <span>${escapeHtml(item.name)}</span>
                  <span class="model-badge">${escapeHtml(item.quantization)}</span>
                </div>
                <div class="model-clean-sub">${escapeHtml(metaParts.join(" · "))}</div>
                <div class="model-clean-sub mono" style="font-size:calc(11px * var(--text-scale))">${escapeHtml(item.file_name)}</div>
              </div>
              ${
                already
                  ? `<span class="model-badge live">Installed</span>`
                  : `<button class="pill-action-get" data-discover-dl="${escapeHtml(item.resolve_url)}" data-discover-name="${escapeHtml(item.name)}" ${anyBusy ? "disabled" : ""}>${linkDownload?.url === item.resolve_url ? "Downloading…" : "Download"}</button>`
              }
            </div>
          `;
        })
        .join("");
    }
  }

  const isRunningExternal = rt.state === "external";
  const isRunningLocal = rt.state === "running";
  const inspectedStatus = !inspected
    ? ""
    : inspected.damaged
      ? "Needs repair"
      : inspected.installed
        ? `${formatBytes(inspected.bytes)} · on this computer`
        : `${formatBytes(inspected.bytes)} download`;

  const totalDownloadedBytes = b.models
    .filter((m) => m.installed)
    .reduce((acc, m) => acc + (m.bytes || 0), 0);
  const storageText = [
    b.system_ram_gb ? `${b.system_ram_gb} GB RAM detected` : null,
    totalDownloadedBytes > 0 ? `${formatBytes(totalDownloadedBytes)} on disk` : "No models downloaded yet",
  ]
    .filter(Boolean)
    .join(" · ");

  redrawKeepingText(els.viewModels, `
    <div class="models-main-col">
      <div class="model-setup-row"><div><strong>Not sure which one?</strong><p class="muted">Keel picks the right model for this computer and sets everything up automatically.</p></div><button id="models-setup-btn" class="btn ${isRunningLocal || isRunningExternal ? "" : "btn-primary "}btn-sm">Set it up for me</button></div>

      <div class="models-storage-bar">
        <span>${escapeHtml(storageText)}</span>
        <button id="models-open-folder" type="button" class="btn btn-ghost btn-sm">Open folder</button>
        <button id="models-open-arena" type="button" class="btn btn-ghost btn-sm" title="Compare saved Keel Arena test runs">Compare test runs</button>
      </div>
      ${linkDownloadHtml}
      ${queueCardHtml}
      <div class="models-search-bar">
        ${
          isDiscover
            ? `<input id="discover-search-in" class="input grow" value="${escapeHtml(appState.discoverQuery)}" placeholder="Search Hugging Face GGUF models (e.g. bonsai 2.5, inkling, qwen)…" />
               <button id="discover-search-btn" type="button" class="btn btn-sm" ${appState.discoverLoading ? "disabled" : ""}>Search</button>`
            : `<input id="models-search-in" class="input grow" value="${escapeHtml(appState.modelSearchQuery)}" placeholder="Search models" />`
        }
        <div class="models-filter-pills">
          ${[
            ["all", "All"],
            ["installed", "Downloaded"],
            ["discover", "Discover"],
          ]
            .map(
              ([f, label]) =>
                `<button class="viewer-tab ${appState.modelFilter === f ? "active" : ""}" data-mfilter="${f}">${label}</button>`,
            )
            .join("")}
        </div>
      </div>

      ${
        isDiscover
          ? `<div class="row" style="justify-content:space-between;font-size:calc(12.5px * var(--text-scale))">
               <label class="row" style="gap:6px;cursor:pointer;color:var(--muted)">
                 <input id="discover-only-fit" type="checkbox" ${appState.discoverOnlyFitting ? "checked" : ""} />
                 <span>Only show models that fit this computer</span>
               </label>
               <button id="discover-refresh-btn" type="button" class="btn btn-ghost btn-sm" ${appState.discoverLoading ? "disabled" : ""}>Refresh trending</button>
             </div>`
          : ""
      }

      <div class="model-list-clean">
        ${
          isDiscover
            ? discoverHtml
            : rowsHtml || `<div class="card">No models match "${escapeHtml(appState.modelSearchQuery)}".</div>`
        }
      </div>

      <details class="card models-drop-zone" id="models-own" ${appState.ownModelOpen ? "open" : ""}>
        <summary class="import-gguf-toggle">Use a model file you already have</summary>
        <p class="muted" style="margin:8px 0;font-size:calc(12px * var(--text-scale))">Drop a .gguf file anywhere on this window, look through the Models folder in your home folder, or paste a Hugging Face link. Your own files stay where they are.</p>
        <div class="row">
          <button id="ws-local-pick" type="button" class="btn btn-sm">Choose a file…</button>
          <button id="ws-scan-models" type="button" class="btn btn-sm">Look in my Models folder</button>
        </div>
        <div class="row" style="margin-top:8px">
          <input id="ws-hf-url" data-keep class="input grow" placeholder="Paste a Hugging Face link (e.g. prism-ml/Ternary-Bonsai-2.5-27B-GGUF)" />
          <button id="ws-hf-dl" class="btn btn-sm" ${anyBusy ? "disabled" : ""}>Download</button>
        </div>
      </details>

      <details class="card" id="models-external">
        <summary class="import-gguf-toggle">Connect an external server (Ollama, LM Studio, FastFlowLM NPU, llama.cpp, or local file path)</summary>
        <div class="row" style="margin-top:8px">
          <span class="muted">Quick fill:</span>
          <button type="button" class="btn btn-sm" data-ext-preset="http://127.0.0.1:11434/v1">Ollama</button>
          <button type="button" class="btn btn-sm" data-ext-preset="http://127.0.0.1:1234/v1">LM Studio</button>
          <button type="button" class="btn btn-sm" data-ext-preset="http://127.0.0.1:52625/v1">FastFlowLM (NPU)</button>
          <button type="button" class="btn btn-sm" data-ext-preset="http://127.0.0.1:8080/v1">llama.cpp</button>
          ${isRunningExternal ? '<button type="button" id="ws-ext-clear" class="btn btn-ghost btn-sm">Switch back to built-in AI</button>' : ""}
        </div>
        <div class="row">
          <input id="ws-ext-url" data-keep class="input grow mono" value="${escapeHtml(b.config.external_base_url || "")}" placeholder="http://127.0.0.1:11434/v1" />
          <input id="ws-ext-name" data-keep class="input" style="max-width:160px" value="${escapeHtml(b.config.external_model_name || "")}" placeholder="Model name (optional)" />
          <button id="ws-ext-use" class="btn btn-primary btn-sm">Connect</button>
        </div>
        <div class="row" style="margin-top:6px">
          <input id="ws-ext-key" data-keep class="input grow mono" type="password" autocomplete="off" placeholder="API key (optional)" />
        </div>
        <label class="row" style="margin-top:6px;align-items:flex-start;gap:8px;font-size:calc(12.5px * var(--text-scale));color:var(--muted)">
          <input id="ws-ext-remote" data-keep type="checkbox" style="margin-top:2px" ${isRemoteModelServer(b.config.external_base_url || "") ? "checked" : ""} />
          <span>This server is not on this computer</span>
        </label>
        <p class="muted" id="ws-ext-notice">${serverDataNotice(b.config.external_base_url || "")}</p>
        <div class="row">
          <input id="ws-local-gguf" data-keep class="input grow mono" placeholder="Or paste a local .gguf file path" />
          <button id="ws-local-imp" class="btn btn-sm">Import path</button>
        </div>
      </details>
    </div>

    <aside class="models-inspector-col">
      <div>
        <div class="sidebar-section-label">SELECTED</div>
        <h3 style="margin:6px 0 2px;font-size:calc(17px * var(--text-scale))">${escapeHtml(inspected ? inspected.name : "Built-in AI")}</h3>
        <div style="font-size:calc(12px * var(--text-scale));color:var(--muted)">${escapeHtml(inspectedStatus)}</div>
      </div>

      <p class="muted">${inspected ? escapeHtml(inspected.damaged ? inspected.damage_reason || "This model file is incomplete or damaged. Click Repair to download a clean copy." : inspected.detail) : ""}</p>
      ${(() => {
        const inspFit = inspected && !inspected.damaged
          ? modelFitBadge(inspected.bytes, b.system_ram_gb, {
              vramTotalMib: b.computer?.vram_total_mib || 0,
              vramKind: b.computer?.vram_kind || "",
              target: rt.external_backend === "fastflowlm" ? "npu" : b.config?.run_where || "auto",
            })
          : null;
        const inspCheckId = isRunningExternal ? rt.active_model_id : inspected?.id;
        const inspSpeed = formatMeasuredSpeed(b.model_checks?.[inspCheckId]?.tokens_per_second);
        const parts = [];
        if (inspFit) parts.push(`<strong>${escapeHtml(inspFit.status)}</strong> · ${escapeHtml(inspFit.detail.replace(/^(Fits|Tight|Won't fit)\s*·\s*/, ""))}`);
        if (inspSpeed) parts.push(`<strong>Measured speed:</strong> ${escapeHtml(inspSpeed)}`);
        return parts.length ? `<p class="muted" style="font-size:calc(12.5px * var(--text-scale))">${parts.join("<br/>")}</p>` : "";
      })()}
      <p class="muted">Chat, Work, and Code all use the model you pick here.</p>
      <div class="card">
        <div class="row" style="font-size:calc(12px * var(--text-scale));color:var(--accent)">
          <span class="status-dot ${runtimeDotClass(rt)}"></span>
          <span>${
            isRunningExternal && rt.error
              ? escapeHtml(rt.error)
              : isRunningExternal
              ? escapeHtml(serverDataNotice(rt.base_url || b.config.external_base_url || ""))
              : isRunningLocal
                ? escapeHtml(modelLocation(rt))
                : rt.state === "error" && rt.error
                  ? escapeHtml(rt.error)
                  : "Off"
          }</span>
        </div>
        ${
          rt.state === "error" && rt.error_details
            ? `<details style="margin-top:6px">
                 <summary class="import-gguf-toggle" style="font-size:calc(12px * var(--text-scale))">Engine log details</summary>
                 <pre class="mono" style="margin:6px 0 0;padding:8px;border-radius:8px;background:var(--ink);font-size:calc(11px * var(--text-scale));white-space:pre-wrap;max-height:180px;overflow:auto">${escapeHtml(rt.error_details)}</pre>
               </details>`
            : ""
        }
        <div class="row" style="margin-top:4px">
          ${
            isRunningLocal || isRunningExternal
              ? `<button id="insp-stop-rt" class="btn btn-sm grow" ${anyBusy ? "disabled" : ""}>Turn off</button>`
              : inspected?.damaged
                ? `<button id="insp-repair-rt" class="btn btn-primary btn-sm grow" ${anyBusy ? "disabled" : ""}>Repair download</button>`
                : inspected?.installed
                  ? `<button id="insp-start-rt" class="btn btn-primary btn-sm grow" ${anyBusy ? "disabled" : ""}>Start</button>`
                  : ""
          }
        </div>
        ${
          inspected && (inspected.installed || inspected.damaged)
            ? `<button id="insp-delete-model" class="btn btn-ghost btn-sm" ${anyBusy ? "disabled" : ""}>${isLinkedModel(inspected, b.config) ? "Take off the list" : "Remove from this computer"}</button>`
            : ""
        }
      </div>

    </aside>
  `);
  document.getElementById("ws-ext-notice").textContent = serverDataNotice(document.getElementById("ws-ext-url").value);

  const ownModel = document.getElementById("models-own");
  if (ownModel) ownModel.ontoggle = () => { appState.ownModelOpen = ownModel.open; };
  const modelsSetupBtn = document.getElementById("models-setup-btn");
  if (modelsSetupBtn) modelsSetupBtn.onclick = () => welcome.show();
  document.getElementById("models-open-arena")?.addEventListener("click", () => setActiveView("arena"));
  document.getElementById("models-open-folder")?.addEventListener("click", async () => {
    try { await invoke("open_models_folder"); }
    catch (err) { showToast(friendlyRuntimeError(err)); }
  });
  const searchIn = document.getElementById("models-search-in");
  if (searchIn) {
    searchIn.oninput = () => {
      const start = searchIn.selectionStart ?? searchIn.value.length;
      const end = searchIn.selectionEnd ?? start;
      appState.modelSearchQuery = searchIn.value;
      renderModelsWorkspace();
      const reFocus = document.getElementById("models-search-in");
      reFocus?.focus();
      reFocus?.setSelectionRange(start, end);
    };
  }
  const discoverSearchIn = document.getElementById("discover-search-in");
  if (discoverSearchIn) {
    discoverSearchIn.oninput = () => {
      appState.discoverQuery = discoverSearchIn.value;
    };
    discoverSearchIn.onkeydown = (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        loadDiscoverModels(discoverSearchIn.value);
      }
    };
  }
  document.getElementById("discover-search-btn")?.addEventListener("click", () => {
    loadDiscoverModels(appState.discoverQuery);
  });
  document.getElementById("discover-refresh-btn")?.addEventListener("click", () => {
    loadDiscoverModels(appState.discoverQuery);
  });
  document.getElementById("discover-retry-btn")?.addEventListener("click", () => {
    loadDiscoverModels(appState.discoverQuery);
  });
  document.getElementById("discover-only-fit")?.addEventListener("change", (e) => {
    appState.discoverOnlyFitting = Boolean(e.target.checked);
    renderModelsWorkspace();
  });
  els.viewModels.querySelectorAll("[data-discover-dl]").forEach((btn) => {
    btn.onclick = () =>
      downloadHuggingFaceModel(
        btn.getAttribute("data-discover-dl"),
        btn.getAttribute("data-discover-name") || "model",
      );
  });
  els.viewModels.querySelectorAll("[data-mfilter]").forEach((btn) => {
    btn.onclick = () => {
      appState.modelFilter = btn.getAttribute("data-mfilter");
      if (appState.modelFilter === "discover" && !appState.discoverLoaded) {
        loadDiscoverModels(appState.discoverQuery);
      } else {
        renderModelsWorkspace();
      }
    };
  });
  els.viewModels.querySelectorAll("[data-select-model]").forEach((row) => {
    row.onclick = (e) => {
      if (e.target.closest("button:not(.model-name-btn)")) return;
      const id = row.getAttribute("data-select-model");
      appState.selectedModelInspectorId = id;
      renderModelsWorkspace();
      els.viewModels.querySelector(`[data-select-model="${CSS.escape(id)}"] .model-name-btn`)?.focus({ preventScroll: true });
    };
  });
  els.viewModels.querySelectorAll("[data-start-model]").forEach((btn) => {
    btn.onclick = () => switchToModel(btn.getAttribute("data-start-model"));
  });
  els.viewModels.querySelectorAll("[data-dl-model]").forEach((btn) => {
    btn.onclick = () => downloadCatalogModel(btn.getAttribute("data-dl-model"));
  });
  els.viewModels.querySelectorAll("[data-repair-model]").forEach((btn) => {
    btn.onclick = () => downloadCatalogModel(btn.getAttribute("data-repair-model"), { repair: true });
  });
  els.viewModels.querySelectorAll("[data-del-model]").forEach((btn) => {
    btn.onclick = () => removeLocalModel(btn.getAttribute("data-del-model"));
  });
  els.viewModels.querySelectorAll("[data-queue-cancel]").forEach((btn) => {
    btn.onclick = () => cancelQueuedDownload(btn.getAttribute("data-queue-cancel"));
  });
  els.viewModels.querySelectorAll("[data-queue-up]").forEach((btn) => {
    btn.onclick = () => prioritizeQueuedDownload(btn.getAttribute("data-queue-up"));
  });
  document.getElementById("link-download-cancel")?.addEventListener("click", cancelLinkDownload);
  document.getElementById("dl-queue-toggle-pause")?.addEventListener("click", () => {
    toggleDownloadQueuePaused();
  });
  els.viewModels.querySelectorAll("[data-ext-preset]").forEach((btn) => {
    btn.onclick = () => {
      const urlInput = document.getElementById("ws-ext-url");
      urlInput.value = btn.getAttribute("data-ext-preset");
      document.getElementById("ws-ext-notice").textContent = serverDataNotice(urlInput.value);
      const remote = document.getElementById("ws-ext-remote");
      if (remote) remote.checked = isRemoteModelServer(urlInput.value);
    };
  });

  document.getElementById("insp-stop-rt")?.addEventListener("click", async () => {
    await turnAiOff();
  });
  document.getElementById("insp-start-rt")?.addEventListener("click", () => {
    if (inspected) switchToModel(inspected.id);
  });
  document.getElementById("insp-repair-rt")?.addEventListener("click", () => {
    if (inspected) downloadCatalogModel(inspected.id, { repair: true });
  });
  document.getElementById("insp-delete-model")?.addEventListener("click", () => {
    if (inspected) removeLocalModel(inspected.id);
  });
  document.getElementById("ws-ext-clear")?.addEventListener("click", async () => {
    try {
      await invoke("clear_external_endpoint");
      forgetTyped(els.viewModels, EXTERNAL_SERVER_FIELDS);
      await refreshBootstrap();
      renderAll();
      if (modelToWake(appState.bootstrap)) await wakeAssistant();
    } catch (err) {
      showToast(friendlyRuntimeError(err));
    }
  });


  document.getElementById("ws-hf-dl").onclick = async () => {
    const url = document.getElementById("ws-hf-url").value.trim();
    await downloadHuggingFaceModel(url, url.split(/[?#]/)[0].split("/").pop());
  };
  document.getElementById("ws-scan-models").onclick = async () => {
    try {
      const res = await invoke("scan_user_models_folder");
      await refreshBootstrap();
      if (res.added_ids?.length) {
        appState.modelFilter = "installed";
        renderAll();
        showToast(`Added ${res.added_ids.length} model${res.added_ids.length === 1 ? "" : "s"} from ${res.folder}.`);
      } else {
        showToast(`No new models found in ${res.folder}.`);
      }
    } catch (err) {
      showToast(friendlyRuntimeError(err));
    }
  };
  document.getElementById("ws-local-pick").onclick = async () => {
    try {
      const picked = await invoke("pick_model_file");
      if (!picked) return;
      await invoke("import_local_gguf", { path: picked });
      const base = String(picked).split(/[\\/]/).pop() || "model.gguf";
      await refreshBootstrap();
      appState.selectedModelInspectorId = modelIdForFile(picked);
      appState.modelFilter = "all";
      renderAll();
      showToast(`Added ${base.replace(/\.gguf$/i, "")}. Click Use to start it.`);
    } catch (err) {
      showToast(friendlyRuntimeError(err));
    }
  };
  document.getElementById("ws-local-imp").onclick = async () => {
    try {
      const rawPath = document.getElementById("ws-local-gguf").value.trim();
      await invoke("import_local_gguf", { path: rawPath });
      forgetTyped(els.viewModels, ["ws-local-gguf"]);
      const base = rawPath.split(/[\\/]/).pop() || "model.gguf";
      await refreshBootstrap();
      appState.selectedModelInspectorId = modelIdForFile(rawPath);
      appState.modelFilter = "all";
      renderAll();
      showToast(`Added ${base.replace(/\.gguf$/i, "")}. Click Use to start it.`);
    } catch (err) {
      showToast(friendlyRuntimeError(err));
    }
  };
  document.getElementById("ws-ext-use").onclick = async () => {
    try {
      const url = document.getElementById("ws-ext-url").value;
      const keyInput = document.getElementById("ws-ext-key");
      const apiKey = keyInput?.value ?? "";
      await invoke("set_external_endpoint", {
        baseUrl: url,
        modelName: document.getElementById("ws-ext-name").value || null,
        confirmRemote: !!document.getElementById("ws-ext-remote")?.checked,
        apiKey: apiKey.length ? apiKey : null,
      });
      forgetTyped(els.viewModels, EXTERNAL_SERVER_FIELDS);
      await refreshBootstrap();
      renderAll();
      showToast("Connected.");
    } catch (err) {
      showToast(friendlyRuntimeError(err));
    }
  };
  document.getElementById("ws-ext-url").oninput = (event) => {
    document.getElementById("ws-ext-notice").textContent = serverDataNotice(event.target.value);
    const remote = document.getElementById("ws-ext-remote");
    if (remote && isRemoteModelServer(event.target.value)) remote.checked = true;
  };
}

function renderConnectorsWorkspace() {
  const b = appState.bootstrap;
  if (!b) return;
  const servers = b.mcp_servers || [];
  const hasUntrustedWorkspace = servers.some((srv) => srv.scope === "workspace" && srv.trusted === false);
  const hasTrustedWorkspace = servers.some((srv) => srv.scope === "workspace" && srv.trusted !== false);

  const trustBannerHtml =
    appState.workspacePath && hasUntrustedWorkspace
      ? `
      <div class="card mcp-trust-banner">
        <div class="row">
          <strong class="grow">Review folder MCP tools before running</strong>
          <button id="mcp-trust-ws-btn" class="btn btn-primary btn-sm">Trust this folder</button>
        </div>
        <div style="font-size:calc(12.5px * var(--text-scale));color:var(--muted);margin-top:4px">
          This folder defines custom tools in <code>.keel/mcp.json</code>. Keel will not launch them until you inspect the commands below and trust this folder.
        </div>
      </div>
    `
      : appState.workspacePath && hasTrustedWorkspace
        ? `
      <div class="card">
        <div class="row">
          <strong class="grow">Folder MCP tools trusted</strong>
          <button id="mcp-revoke-ws-btn" class="btn btn-ghost btn-sm">Revoke trust</button>
        </div>
        <div style="font-size:calc(12.5px * var(--text-scale));color:var(--muted);margin-top:4px">
          Tools in <code>.keel/mcp.json</code> are allowed to run for this folder.
        </div>
      </div>
    `
        : "";

  const serversHtml = servers
    .map((srv) => {
      const scope = srv.scope === "workspace" ? "workspace" : "global";
      const scopeLabel = scope === "workspace" ? "This folder" : "All folders";
      const untrusted = scope === "workspace" && srv.trusted === false;
      const dotClass = untrusted ? "starting" : srv.error ? "error" : srv.enabled ? "ready" : "";
      const tools = Array.isArray(srv.tools) ? srv.tools : [];
      const toolsHtml = tools.length
        ? `
          <details class="mcp-tools-list">
            <summary>${tools.length} ${tools.length === 1 ? "tool" : "tools"} discovered</summary>
            <ul>
              ${tools
                .map(
                  (t) =>
                    `<li><span class="mono">${escapeHtml(t.name)}</span>${t.description ? ` — ${escapeHtml(t.description)}` : ""}</li>`,
                )
                .join("")}
            </ul>
          </details>
        `
        : "";
      const errorHtml = srv.error
        ? `<div class="mcp-error">${escapeHtml(srv.error)}</div>`
        : "";
      return `
      <div class="card">
        <div class="row">
          <span class="status-dot ${dotClass}"></span>
          <strong class="grow">${escapeHtml(srv.name)}</strong>
          <span class="mcp-badge ${untrusted ? "warn" : ""}">${escapeHtml(untrusted ? "This folder · Untrusted" : scopeLabel)}</span>
          <span class="mono" style="font-size:calc(12px * var(--text-scale));color:var(--muted)">${escapeHtml(srv.command)} ${escapeHtml((srv.args || []).join(" "))}</span>
          <button class="btn btn-ghost btn-sm" data-toggle-mcp="${escapeHtml(srv.name)}" data-toggle-scope="${scope}" data-toggle-next="${srv.enabled ? "false" : "true"}">${srv.enabled ? "Disable" : "Enable"}</button>
          <button class="btn btn-ghost btn-sm" data-rm-mcp="${escapeHtml(srv.name)}" data-rm-scope="${scope}">Remove</button>
        </div>
        ${errorHtml}
        ${toolsHtml}
      </div>
    `;
    })
    .join("");

  redrawKeepingText(els.viewConnectors, `
    <div class="connectors-inner">
      <div class="card">
        <div class="row">
          <strong class="grow">Your folder</strong>
          <span class="status-dot ${appState.workspacePath && !b.workspace_missing ? "ready" : ""}"></span>
          <button id="conn-pick-ws" class="btn btn-sm">Change folder</button>
        </div>
        <div class="mono" style="font-size:calc(12.5px * var(--text-scale));color:var(--muted)">${escapeHtml(appState.workspacePath || "No folder chosen. Work and Code can only read and change files inside the folder you pick.")}</div>
        ${b.workspace_missing ? `<div style="font-size:calc(12.5px * var(--text-scale));margin-top:4px">Keel can’t find this folder. It was moved or deleted, or its disk is not connected. Choose another folder.</div>` : ""}
      </div>

      <div class="card">
        <div class="row">
          <strong class="grow">Spreadsheets</strong>
          <span class="status-dot ready"></span>
          <span style="font-size:calc(12px * var(--text-scale));color:var(--accent)">On</span>
        </div>
        <div style="font-size:calc(12.5px * var(--text-scale));color:var(--muted)">Keel can read and analyse the CSV and Excel files in your folder.</div>
      </div>

      <div class="card account-card" id="search-card"></div>
      <div class="card account-card" id="gmail-card"></div>
      <div class="card account-card" id="github-card"></div>

      ${trustBannerHtml}

      <details class="card" id="mcp-add">
        <summary class="import-gguf-toggle">Developer: add a custom tool (MCP)</summary>
        <div class="row" style="margin-top:8px">
          <input id="mcp-name" data-keep class="input" placeholder="name (e.g. filesystem)" />
          <input id="mcp-cmd" data-keep class="input mono" placeholder="command (e.g. npx)" />
        </div>
        <input id="mcp-args" data-keep class="input mono" placeholder="space-separated args" />
        <textarea id="mcp-env" data-keep class="input mono" rows="2" placeholder="Optional env vars (one KEY=VALUE per line)" style="margin-top:6px"></textarea>
        <div class="row">
          <select id="mcp-scope" data-keep class="select-field grow">
            <option value="global">All folders</option>
            <option value="workspace" ${appState.workspacePath ? "" : "disabled"}>Only this folder${appState.workspacePath ? "" : " — pick a folder first"}</option>
          </select>
          <button id="mcp-refresh-btn" class="btn btn-ghost btn-sm" type="button">Refresh</button>
          <button id="mcp-add-btn" class="btn btn-primary btn-sm" type="button">Add</button>
        </div>
      </details>

      ${serversHtml}
    </div>
  `);

  renderSearchService({ invoke, confirmAction, card: document.getElementById("search-card"), toast: showToast });
  renderAccounts({ invoke, confirmAction, cards: { gmail: document.getElementById("gmail-card"), github: document.getElementById("github-card") }, toast: showToast });
  document.getElementById("conn-pick-ws").onclick = () => els.workspacePillBtn.click();
  const trustBtn = document.getElementById("mcp-trust-ws-btn");
  if (trustBtn) {
    trustBtn.onclick = async () => {
      try {
        trustBtn.disabled = true;
        const updated = await invoke("set_workspace_mcp_trust", {
          workspacePath: appState.workspacePath,
          trusted: true,
        });
        appState.bootstrap.mcp_servers = updated;
        renderConnectorsWorkspace();
      } catch (err) {
        showToast(friendlyRuntimeError(err));
        renderConnectorsWorkspace();
      }
    };
  }
  const revokeBtn = document.getElementById("mcp-revoke-ws-btn");
  if (revokeBtn) {
    revokeBtn.onclick = async () => {
      try {
        revokeBtn.disabled = true;
        const updated = await invoke("set_workspace_mcp_trust", {
          workspacePath: appState.workspacePath,
          trusted: false,
        });
        appState.bootstrap.mcp_servers = updated;
        renderConnectorsWorkspace();
      } catch (err) {
        showToast(friendlyRuntimeError(err));
        renderConnectorsWorkspace();
      }
    };
  }
  document.getElementById("mcp-refresh-btn").onclick = async () => {
    const btn = document.getElementById("mcp-refresh-btn");
    try {
      btn.disabled = true;
      const updated = await invoke("refresh_mcp_servers", {
        workspacePath: appState.workspacePath,
      });
      appState.bootstrap.mcp_servers = updated;
      renderConnectorsWorkspace();
    } catch (err) {
      showToast(friendlyRuntimeError(err));
      renderConnectorsWorkspace();
    }
  };
  document.getElementById("mcp-add-btn").onclick = async () => {
    const btn = document.getElementById("mcp-add-btn");
    try {
      btn.disabled = true;
      const args = document.getElementById("mcp-args").value.trim().split(/\s+/).filter(Boolean);
      const env = {};
      for (const rawLine of (document.getElementById("mcp-env")?.value || "").split("\n")) {
        const line = rawLine.trim();
        if (!line || line.startsWith("#")) continue;
        const eq = line.indexOf("=");
        if (eq > 0) {
          const key = line.slice(0, eq).trim();
          const val = line.slice(eq + 1).trim();
          if (key) env[key] = val;
        }
      }
      const updated = await invoke("save_mcp_server", {
        input: {
          name: document.getElementById("mcp-name").value,
          command: document.getElementById("mcp-cmd").value,
          args,
          env,
          enabled: true,
          scope: document.getElementById("mcp-scope").value,
          workspace_path: appState.workspacePath,
        },
        workspacePath: appState.workspacePath,
      });
      forgetTyped(els.viewConnectors, CUSTOM_TOOL_FIELDS);
      appState.bootstrap.mcp_servers = updated;
      renderConnectorsWorkspace();
    } catch (err) {
      showToast(friendlyRuntimeError(err));
      btn.disabled = false;
    }
  };
  els.viewConnectors.querySelectorAll("[data-toggle-mcp]").forEach((btn) => {
    btn.onclick = async () => {
      try {
        btn.disabled = true;
        const updated = await invoke("toggle_mcp_server", {
          name: btn.getAttribute("data-toggle-mcp"),
          scope: btn.getAttribute("data-toggle-scope") || "global",
          enabled: btn.getAttribute("data-toggle-next") === "true",
          workspacePath: appState.workspacePath,
        });
        appState.bootstrap.mcp_servers = updated;
        renderConnectorsWorkspace();
      } catch (err) {
        showToast(friendlyRuntimeError(err));
        btn.disabled = false;
      }
    };
  });
  els.viewConnectors.querySelectorAll("[data-rm-mcp]").forEach((btn) => {
    const name = btn.getAttribute("data-rm-mcp");
    const scope = btn.getAttribute("data-rm-scope") || "global";
    btn.onclick = () => confirmAction(
      `Remove “${name}”?`,
      "Its command and settings are deleted. To use it again, you have to enter them again. To stop it for now, choose Disable instead.",
      "Remove",
      async () => {
        try {
          const updated = await invoke("remove_mcp_server", { name, scope, workspacePath: appState.workspacePath });
          appState.bootstrap.mcp_servers = updated;
          renderConnectorsWorkspace();
        } catch (err) {
          showToast(friendlyRuntimeError(err));
        }
      },
    );
  });
}

let modalOnClose = null;
/** Set by a dialog that holds text somebody wrote: true while closing it would lose that text. */
let modalHasUnsaved = null;
let modalReturnFocus;
function openModal(title, builder) {
  if (els.modalBackdrop.classList.contains("hidden")) {
    modalReturnFocus = document.activeElement;
  }
  modalOnClose?.();
  modalOnClose = null;
  els.modalTitle.textContent = title;
  els.modalBody.innerHTML = "";
  els.modalBody.parentElement.classList.remove("modal-settings");
  modalHasUnsaved = null;
  askAboutUnsaved(false);
  const hasUnsaved = builder(els.modalBody);
  if (typeof hasUnsaved === "function") modalHasUnsaved = hasUnsaved;
  els.modalBackdrop.classList.remove("hidden");
  els.modalBody.querySelector("input, textarea, select, button")?.focus();
}

function askAboutUnsaved(show) {
  document.getElementById("modal-unsaved").classList.toggle("hidden", !show);
  if (show) document.getElementById("modal-keep-writing").focus();
}

/** The ways out that do not save: Esc, the cross, and a click beside the dialog. */
function dismissModal() {
  if (modalHasUnsaved?.()) askAboutUnsaved(true);
  else closeModal();
}

function closeModal() {
  modalHasUnsaved = null;
  askAboutUnsaved(false);
  modalOnClose?.();
  modalOnClose = null;
  els.modalBackdrop.classList.add("hidden");
  if (modalReturnFocus?.isConnected) modalReturnFocus.focus();
  modalReturnFocus = null;
}

async function openPublishModal() {
  if (!appState.session || !appState.workspacePath) return;
  let status;
  try {
    status = await invoke("inspect_publish_status", { sessionId: appState.session.id });
  } catch (err) {
    showNotice(String(err));
    return;
  }
  const testRun = appState.session.last_code_test || null;
  const testPassed = testRun ? Boolean(testRun.passed) : null;
  const suggestedBranch =
    status.branch && !["main", "master", "HEAD"].includes(status.branch)
      ? status.branch
      : `keel/${(appState.session.title || "changes").toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 32) || "update"}`;
  openModal("Publish changes to GitHub", (body) => {
    body.innerHTML = `
      <p class="muted">Branch: <span class="mono">${escapeHtml(status.branch)}</span> (${escapeHtml(status.head)})${status.remote_url ? ` · Remote: <span class="mono">${escapeHtml(status.remote_url)}</span>` : " · No remote configured"}</p>
      <p class="muted">${status.dirty_files.length ? `${status.dirty_files.length} changed file(s): <span class="mono">${escapeHtml(status.dirty_files.join(", "))}</span>` : "Working tree has no uncommitted changes."}</p>
      ${
        testRun
          ? `<p class="${testRun.passed ? "muted" : "welcome-error"}">Latest test check: <strong>${testRun.passed ? "Passed" : "Failed"}</strong> (exit ${testRun.exit_code}) — <span class="mono">${escapeHtml(testRun.command)}</span></p>`
          : ""
      }
      <label for="pub-branch">Feature branch</label>
      <input id="pub-branch" class="input mono" value="${escapeHtml(suggestedBranch)}" />
      <label for="pub-commit">Commit message</label>
      <input id="pub-commit" class="input" value="${escapeHtml(appState.session.title || "")}" placeholder="Describe your changes" />
      <label for="pub-title">Pull request title</label>
      <input id="pub-title" class="input" value="${escapeHtml(appState.session.title || "")}" />
      <label for="pub-body">Pull request description</label>
      <textarea id="pub-body" class="input" rows="4" placeholder="## Summary&#10;&#10;## Proof"></textarea>
      <label class="row"><input id="pub-push" type="checkbox" ${status.remote_name ? "checked" : "disabled"} /> Push branch to ${escapeHtml(status.remote_name || "remote")}</label>
      <label class="row"><input id="pub-open-pr" type="checkbox" ${status.remote_name && status.gh_authenticated ? "checked" : "disabled"} /> Open pull request with GitHub CLI (${status.gh_authenticated ? "signed in" : status.gh_available ? "run gh auth login" : "gh not installed"})</label>
      <p id="pub-status" class="muted" role="status"></p>
      <div class="row">
        <button id="pub-submit" class="btn btn-primary" ${testPassed === false ? "disabled" : ""}>Commit &amp; publish</button>
      </div>
    `;
    let published = false;
    body.querySelector("#pub-submit").onclick = async (event) => {
      const statusEl = body.querySelector("#pub-status");
      event.target.disabled = true;
      statusEl.textContent = "Publishing…";
      try {
        const res = await invoke("publish_code_changes", {
          sessionId: appState.session.id,
          plan: {
            branch_name: body.querySelector("#pub-branch").value,
            commit_message: body.querySelector("#pub-commit").value,
            pr_title: body.querySelector("#pub-title").value,
            pr_body: body.querySelector("#pub-body").value,
            push_remote: body.querySelector("#pub-push").checked,
            open_pr: body.querySelector("#pub-open-pr").checked,
          },
          testPassed,
        });
        statusEl.innerHTML = res.pr_url
          ? `Published <span class="mono">${escapeHtml(res.branch)}</span> (${escapeHtml(res.commit_sha)}) · <a href="#" data-external-link="${escapeHtml(res.pr_url)}">Open the pull request</a>`
          : `Committed <span class="mono">${escapeHtml(res.branch)}</span> (${escapeHtml(res.commit_sha)})${res.pushed ? " and pushed" : ""}.${res.next_command ? ` Next: <span class="mono">${escapeHtml(res.next_command)}</span>` : ""}`;
        published = true;
        showToast("Changes published.");
      } catch (err) {
        statusEl.textContent = String(err);
        event.target.disabled = false;
      }
    };
    return () => !published && hasTypedText(body);
  });
}

function openDiffsModal() {
  const edits = appState.session?.staged_edits ?? [];
  const pendingCount = edits.filter((e) => e.status === "pending").length;
  openModal("Workspace File Changes", (body) => {
    const top = document.createElement("div");
    top.className = "row";
    top.innerHTML = `
      <span class="grow" style="color:var(--muted)">Review proposed edits before writing them to disk.</span>
      <button id="reject-all-btn" class="btn btn-ghost btn-sm" ${pendingCount === 0 ? "disabled" : ""}>Reject all</button>
      <button id="apply-all-btn" class="btn btn-primary btn-sm" ${pendingCount === 0 ? "disabled" : ""}>Approve all${pendingCount ? ` (${pendingCount})` : ""}</button>
    `;
    body.appendChild(top);
    top.querySelector("#reject-all-btn").onclick = async (ev) => {
      ev.target.disabled = true;
      try {
        const pendingIds = (appState.session?.staged_edits || []).filter((e) => e.status === "pending").map((e) => e.id);
        for (const editId of pendingIds) {
          appState.session = await invoke("discard_staged_edit_cmd", { sessionId: appState.session.id, editId });
        }
        renderAll();
        openDiffsModal();
      } catch (err) {
        showToast(friendlyRuntimeError(err));
        ev.target.disabled = false;
      }
    };
    top.querySelector("#apply-all-btn").onclick = async (ev) => {
      ev.target.disabled = true;
      try {
        appState.session = await invoke("apply_all_staged_edits", { sessionId: appState.session.id });
        await refreshWorkspaceFiles();
        renderAll();
        openDiffsModal();
      } catch (err) {
        showToast(friendlyRuntimeError(err));
        ev.target.disabled = false;
      }
    };

    if (edits.length === 0) {
      const empty = document.createElement("div");
      empty.className = "card";
      empty.textContent = "No edits staged in this session yet.";
      body.appendChild(empty);
      return;
    }

    for (const edit of edits) {
      const card = document.createElement("div");
      card.className = "card";
      const counts = `${edit.added_lines ? `+${edit.added_lines}` : ""} ${edit.removed_lines ? `-${edit.removed_lines}` : ""}`.trim();
      card.innerHTML = `
        <div class="row">
          <strong class="grow mono">${escapeHtml(edit.summary)}</strong>
          ${counts ? `<span class="mono" style="font-size:calc(12px * var(--text-scale));color:var(--accent)">${escapeHtml(counts)}</span>` : ""}
          <span class="pill-btn">${escapeHtml(edit.status)}</span>
        </div>
        <div class="inline-edit-diff-wrap">${renderDiffHtml(edit.diff)}</div>
      `;
      if (edit.status === "pending") {
        const actions = document.createElement("div");
        actions.className = "row";
        const discBtn = document.createElement("button");
        discBtn.className = "btn btn-ghost btn-sm";
        discBtn.textContent = "Reject";
        discBtn.onclick = async () => {
          discBtn.disabled = true;
          try {
            appState.session = await invoke("discard_staged_edit_cmd", {
              sessionId: appState.session.id,
              editId: edit.id,
            });
            renderAll();
            openDiffsModal();
          } catch (err) {
            showToast(friendlyRuntimeError(err));
            discBtn.disabled = false;
          }
        };
        const applyBtn = document.createElement("button");
        applyBtn.className = "btn btn-primary btn-sm";
        applyBtn.textContent = "Approve";
        applyBtn.onclick = async () => {
          applyBtn.disabled = true;
          try {
            appState.session = await invoke("apply_staged_edit_cmd", {
              sessionId: appState.session.id,
              editId: edit.id,
            });
            await refreshWorkspaceFiles();
            renderAll();
            openDiffsModal();
          } catch (err) {
            showToast(friendlyRuntimeError(err));
            applyBtn.disabled = false;
          }
        };
        actions.appendChild(discBtn);
        actions.appendChild(applyBtn);
        card.appendChild(actions);
      } else if (edit.status === "applied" && edit.diff) {
        const undoBtn = document.createElement("button");
        undoBtn.className = "btn btn-ghost btn-sm";
        undoBtn.textContent = "Undo";
        undoBtn.onclick = async () => {
          await undoEdit(edit.id, undoBtn);
          openDiffsModal();
        };
        const actions = document.createElement("div");
        actions.className = "row";
        actions.appendChild(undoBtn);
        card.appendChild(actions);
      }
      body.appendChild(card);
    }
  });
}

function openCustomizeModal({ section = "general" } = {}) {
  const b = appState.bootstrap;
  let autosave;
  openModal("Settings", (body) => {
    body.parentElement.classList.add("modal-settings");
    const { panels } = mountSettingsSections(body, section);
    const speedCopy = speedSettingsCopy();
    let runWhere = b.config.run_where || "auto";
    let graphicsShare = b.config.graphics_share || "auto";
    const speedCard = document.createElement("div");
    speedCard.className = "card";
    const segButtons = (options, current, attr) =>
      options
        .map(
          ([id, label]) =>
            `<button type="button" class="seg-btn ${current === id ? "active" : ""}" data-${attr}="${id}">${label}</button>`,
        )
        .join("");
    const guideHtml = (speedCopy.runTargetGuide || [])
      .map((item) => {
        const npuTag =
          item.key === "npu" && b.computer?.amd_npu_ready
            ? ' <span class="model-badge live">Detected</span>'
            : "";
        return `<li><strong>${escapeHtml(item.title)}</strong>${npuTag} — ${escapeHtml(item.detail)}</li>`;
      })
      .join("");
    speedCard.innerHTML = `
      <strong>${speedCopy.where}</strong>
      <div class="seg-group">${segButtons(speedCopy.whereOptions, runWhere, "run-where")}</div>
      <strong>${speedCopy.share}</strong>
      <div class="seg-group">${segButtons(speedCopy.shareOptions, graphicsShare, "graphics-share")}</div>
      <ul class="check-list" style="margin:6px 0">${guideHtml}</ul>
      <p class="muted" id="speed-summary">${escapeHtml(b.computer?.summary || "Automatic chooses where the model runs on this computer.")}</p>
      <p class="muted">${speedCopy.later}</p>
    `;
    const paintSpeed = () => {
      speedCard.querySelectorAll("[data-run-where]").forEach((btn) => {
        btn.classList.toggle("active", btn.getAttribute("data-run-where") === runWhere);
      });
      const onProcessor = runWhere === "processor";
      speedCard.querySelectorAll("[data-graphics-share]").forEach((btn) => {
        btn.disabled = onProcessor;
        btn.classList.toggle("active", !onProcessor && btn.getAttribute("data-graphics-share") === graphicsShare);
      });
    };
    speedCard.querySelectorAll("[data-run-where]").forEach((btn) => {
      btn.onclick = () => {
        runWhere = btn.getAttribute("data-run-where");
        paintSpeed();
        autosave.schedule();
      };
    });
    speedCard.querySelectorAll("[data-graphics-share]").forEach((btn) => {
      btn.onclick = () => {
        if (runWhere === "processor") return;
        graphicsShare = btn.getAttribute("data-graphics-share");
        paintSpeed();
        autosave.schedule();
      };
    });
    paintSpeed();
    if (b.runtime?.state === "external") {
      // Graphics chip vs processor is decided by the user's own AI app, not by Keel.
      const address = b.runtime.base_url || b.config.external_base_url || "";
      speedCard.innerHTML = `
        <strong>Where your AI runs</strong>
        <p class="muted">${externalRunWhereNote(address)}</p>
      `;
    }
    panels.ai.appendChild(speedCard);

    const checkCard = document.createElement("div");
    checkCard.className = "card";
    const activeId = b.runtime?.active_model_id || b.config?.selected_model_id;
    const known = b.model_checks?.[activeId];
    checkCard.innerHTML = `
      <strong>Check this model</strong>
      <div id="model-check-result">${known ? checkResultHtml(known) : `<p class="muted">${escapeHtml(modelCheckIntro())}</p>`}</div>
      <button id="check-model" type="button" class="btn btn-sm">Check this model</button>
    `;
    checkCard.querySelector("#check-model").onclick = async () => {
      const button = checkCard.querySelector("#check-model");
      const slot = checkCard.querySelector("#model-check-result");
      button.disabled = true;
      slot.innerHTML = `<p class="muted">Checking… this usually takes under a minute.</p>`;
      try {
        const report = await invoke("check_current_model");
        await refreshBootstrap();
        slot.innerHTML = checkResultHtml(report);
      } catch (err) {
        slot.innerHTML = `<p class="muted">${escapeHtml(friendlyRuntimeError(err))}</p>`;
      } finally {
        button.disabled = false;
      }
    };
    panels.ai.appendChild(checkCard);

    const packsCard = document.createElement("div");
    packsCard.className = "card hidden";
    packsCard.innerHTML = `
      <strong>Capability packs</strong>
      <p class="muted">Optional local packs. Downloads are checksummed and stored on this computer.</p>
      <div id="capability-packs-list"><p class="muted">Loading…</p></div>
    `;
    panels.ai.appendChild(packsCard);
    const renderPacksList = async () => {
      const slot = packsCard.querySelector("#capability-packs-list");
      try {
        const allPacks = await invoke("list_capability_packs");
        const packs = (allPacks || []).filter(
          (pack) =>
            pack.capability_id !== "demo.capability" &&
            (Boolean(pack.download_url) || Boolean(pack.installed)),
        );
        if (!packs.length) {
          packsCard.classList.add("hidden");
          return;
        }
        packsCard.classList.remove("hidden");
        slot.innerHTML = packs
          .map((pack) => {
            const id = escapeHtml(pack.capability_id || "");
            const name = escapeHtml(pack.display_name || pack.capability_id || "Pack");
            const detail = escapeHtml(pack.detail || "");
            const vram =
              pack.min_vram_mib > 0
                ? `${Number(pack.min_vram_mib).toLocaleString()} MiB graphics`
                : "No graphics required";
            const status = pack.installed ? "Installed" : "Not installed";
            const canDownload = Boolean(pack.download_url) && !pack.installed;
            const actions = pack.installed
              ? `<button type="button" class="btn btn-ghost btn-sm" data-remove-pack="${id}">Remove</button>`
              : canDownload
                ? `<button type="button" class="btn btn-primary btn-sm" data-download-pack="${id}">Download</button>`
                : `<button type="button" class="btn btn-ghost btn-sm" disabled title="Download URL not pinned yet">Coming soon</button>`;
            return `<div class="row" style="align-items:flex-start;gap:0.75rem;margin:0.65rem 0;">
              <div class="grow">
                <div><strong>${name}</strong></div>
                <div class="muted">${detail}</div>
                <div class="muted">${escapeHtml(status)} · ${escapeHtml(vram)}</div>
              </div>
              <div>${actions}</div>
            </div>`;
          })
          .join("");
        slot.querySelectorAll("[data-download-pack]").forEach((btn) => {
          btn.onclick = async () => {
            const packId = btn.getAttribute("data-download-pack");
            btn.disabled = true;
            btn.textContent = "Downloading…";
            try {
              await invoke("download_capability_pack", { capabilityId: packId });
              showToast("Pack downloaded.");
              await renderPacksList();
            } catch (err) {
              showToast(friendlyRuntimeError(err));
              btn.disabled = false;
              btn.textContent = "Download";
            }
          };
        });
        slot.querySelectorAll("[data-remove-pack]").forEach((btn) => {
          btn.onclick = () => {
            const packId = btn.getAttribute("data-remove-pack");
            onSecondClick(btn, "Click again to remove", async () => {
              btn.disabled = true;
              try {
                await invoke("remove_capability_pack", { capabilityId: packId });
                showToast("Pack removed.");
                await renderPacksList();
              } catch (err) {
                showToast(friendlyRuntimeError(err));
                btn.disabled = false;
              }
            });
          };
        });
      } catch (err) {
        slot.innerHTML = `<p class="muted">${escapeHtml(friendlyRuntimeError(err))}</p>`;
      }
    };
    renderPacksList();

    const voiceCard = document.createElement("div");
    voiceCard.className = "card";
    voiceCard.id = "voice-card";
    voiceCard.innerHTML = `
      <strong>Talk to Keel, and have it read aloud</strong>
      <p class="muted">Works in Finnish and English. Everything happens on this computer: your voice is not sent anywhere.</p>
      <div id="voice-card-body"><p class="muted">Loading…</p></div>
      <p class="muted">Listening uses Parakeet TDT 0.6B v3 by NVIDIA (CC BY 4.0, converted to a smaller format). Reading aloud uses Piper and its voices Harri and Joe.</p>
    `;
    panels.voice.appendChild(voiceCard);

    const audioCard = document.createElement("details");
    audioCard.className = "advanced-drawer";
    audioCard.id = "audio-settings-card";
    audioCard.innerHTML = `
      <summary class="import-gguf-toggle">Use your own voice programs</summary>
      <p class="muted">For Whisper, Piper or another program you installed yourself. Keel uses these only when Voice above is not set up.</p>
      <div id="audio-packs-list"><p class="muted">Loading…</p></div>
      <details class="advanced-drawer">
      <summary class="import-gguf-toggle">Test voice, and saved recordings</summary>
      <div class="advanced-drawer-body">
      <p class="muted">${escapeHtml(AUDIO_TRY_STT_INPUT_HELP)} ${escapeHtml(AUDIO_TRY_TTS_INPUT_HELP)} Register a local runner before trying speech to text or text to speech.</p>
      <div class="row" style="gap:6px;margin-top:8px;flex-wrap:wrap">
        <button type="button" class="btn btn-sm btn-ghost" id="audio-try-stt">Try listening…</button>
        <button type="button" class="btn btn-sm btn-ghost" id="audio-try-tts">Try speaking</button>
      </div>
      <p id="audio-try-status" class="muted" role="status" style="margin-top:8px"></p>
      <strong style="display:block;margin-top:14px">Saved recordings</strong>
      
      <div id="audio-artifacts-list"><p class="muted">Loading…</p></div>
      <div class="row" style="gap:6px;margin-top:8px;flex-wrap:wrap">
        <button type="button" class="btn btn-sm btn-ghost" id="audio-artifacts-refresh">Refresh</button>
        <button type="button" class="btn btn-sm btn-ghost" id="audio-artifacts-clear">Clear</button>
      </div>
      </div>
      </details>
    `;
    panels.voice.appendChild(audioCard);

    const audioTryStatus = audioCard.querySelector("#audio-try-status");
    const setAudioTryStatus = (message, { ok = false } = {}) => {
      audioTryStatus.textContent = message || "";
      audioTryStatus.style.color = ok ? "var(--ok, inherit)" : "";
    };
    const wireAudioTryControls = () => {
      audioCard.querySelector("#audio-try-stt").addEventListener("click", async () => {
        const btn = audioCard.querySelector("#audio-try-stt");
        btn.disabled = true;
        setAudioTryStatus("Choose a local audio clip…");
        try {
          const picked = await invoke("pick_audio_file");
          if (!picked) {
            setAudioTryStatus("Try STT cancelled — no file selected.");
            return;
          }
          setAudioTryStatus(`Running STT on ${picked}…`);
          const transcript = await invoke("run_audio_stt", { audioPath: picked });
          const ok = formatAudioTrySttSuccess(transcript);
          setAudioTryStatus(ok, { ok: true });
          showToast(ok);
          await renderAudioArtifacts();
        } catch (err) {
          // Preserve core pack/runner messages (do not rewrite into model-runtime copy).
          const msg = String(err ?? "").replace(/^Error:\s*/i, "").trim() || "STT failed.";
          setAudioTryStatus(msg);
          showToast(msg);
        } finally {
          btn.disabled = false;
        }
      });
      audioCard.querySelector("#audio-try-tts").addEventListener("click", async () => {
        const btn = audioCard.querySelector("#audio-try-tts");
        btn.disabled = true;
        setAudioTryStatus(`Running TTS (“${AUDIO_TRY_TTS_SAMPLE}”)…`);
        try {
          const outputPath = await invoke("run_audio_tts", {
            text: AUDIO_TRY_TTS_SAMPLE,
            outputPath: null,
          });
          const ok = formatAudioTryTtsSuccess(outputPath);
          setAudioTryStatus(ok, { ok: true });
          showToast(ok);
          await renderAudioArtifacts();
        } catch (err) {
          const msg = String(err ?? "").replace(/^Error:\s*/i, "").trim() || "TTS failed.";
          setAudioTryStatus(msg);
          showToast(msg);
        } finally {
          btn.disabled = false;
        }
      });
    };

    const renderAudioArtifacts = async () => {
      const slot = audioCard.querySelector("#audio-artifacts-list");
      try {
        const artifacts = await invoke("list_audio_artifacts");
        if (!artifacts?.length) {
          slot.innerHTML = `<p class="muted">Nothing saved yet.</p>`;
          return;
        }
        const recent = artifacts.slice(0, 12);
        slot.innerHTML = recent
          .map((art) => {
            const kind =
              art.kind === "stt_transcript"
                ? "STT transcript"
                : art.kind === "tts_output"
                  ? "TTS output"
                  : String(art.kind || "Artifact");
            const preview = art.text_preview
              ? `<div class="muted" style="font-size:calc(12px * var(--text-scale))">${escapeHtml(art.text_preview)}</div>`
              : "";
            return `
              <div class="row" style="align-items:flex-start;gap:10px;margin-bottom:8px">
                <div class="grow">
                  <div class="muted" style="font-size:calc(12px * var(--text-scale))">${escapeHtml(kind)}</div>
                  <div class="mono" style="font-size:calc(12px * var(--text-scale));word-break:break-all">${escapeHtml(art.path || "")}</div>
                  ${preview}
                </div>
              </div>
            `;
          })
          .join("");
      } catch (err) {
        slot.innerHTML = `<p class="muted">${escapeHtml(friendlyRuntimeError(err))}</p>`;
      }
    };
    audioCard.querySelector("#audio-artifacts-refresh").addEventListener("click", () => {
      renderAudioArtifacts();
    });
    const clearBtn = audioCard.querySelector("#audio-artifacts-clear");
    clearBtn.addEventListener("click", () => {
      onSecondClick(clearBtn, "Click again to delete all", async () => {
        try {
          await invoke("clear_audio_artifacts");
          showToast("Audio artifacts cleared.");
          await renderAudioArtifacts();
        } catch (err) {
          showToast(friendlyRuntimeError(err));
        }
      });
    });
    renderVoiceCard();
    renderAudioArtifacts();
    wireAudioTryControls();
    const renderAudioPacks = async () => {
      const slot = audioCard.querySelector("#audio-packs-list");
      try {
        const packs = await invoke("list_audio_packs");
        if (!packs?.length) {
          slot.innerHTML = `<p class="muted">No audio packs listed yet.</p>`;
          return;
        }
        slot.innerHTML = packs
          .filter((pack) => pack.id !== "stt-demo-fixture")
          .map((pack) => {
            const kind =
              pack.capability === "stt"
                ? "Speech to text"
                : pack.capability === "tts"
                  ? "Text to speech"
                  : String(pack.capability || "Audio");
            const status = pack.runner_path
              ? `Ready · ${pack.runner_path}`
              : pack.installed
                ? "Model downloaded · choose the program that runs it"
                : "Not set up";
            const downloadable = Boolean(
              pack.sha256 && pack.download_url && !String(pack.download_url).startsWith("keel-pack:unpinned/"),
            );
            const id = escapeHtml(pack.id);
            return `
              <div class="row" style="align-items:flex-start;gap:6px 10px;margin-bottom:12px;flex-wrap:wrap" data-audio-pack="${id}">
                <div class="grow" style="flex:1 1 14rem;min-width:14rem">
                  <div>${escapeHtml(pack.display_name || pack.id)}</div>
                  <div class="muted" style="font-size:calc(12px * var(--text-scale))">${escapeHtml(kind)} · ${escapeHtml(status)}</div>
                </div>
                <div class="row" style="gap:6px;flex-wrap:wrap;justify-content:flex-end;flex:0 1 auto">
                  ${
                    pack.installed
                      ? `<button type="button" class="btn btn-sm btn-ghost" data-audio-remove="${id}">Remove</button>`
                      : downloadable
                        ? `<button type="button" class="btn btn-sm btn-ghost" data-audio-download="${id}">Download model</button>`
                        : ""
                  }
                  ${
                    pack.capability === "stt"
                      ? `<button type="button" class="btn btn-sm btn-ghost" data-audio-whisper="${id}">Choose Whisper…</button><button type="button" class="btn btn-sm btn-ghost" data-audio-cpp="${id}">audio.cpp…</button>`
                      : pack.capability === "tts"
                        ? `<button type="button" class="btn btn-sm btn-ghost" data-audio-piper="${id}">Choose Piper…</button><button type="button" class="btn btn-sm btn-ghost" data-audio-cpp="${id}">audio.cpp…</button>`
                        : ""
                  }
                  <button type="button" class="btn btn-sm btn-ghost" data-audio-runner="${id}">Other…</button>
                </div>
              </div>
            `;
          })
          .join("");

        refreshSpeechAvailability();
        slot.querySelectorAll("[data-audio-download]").forEach((btn) => {
          btn.addEventListener("click", async () => {
            btn.disabled = true;
            try {
              await invoke("download_audio_pack", { packId: btn.getAttribute("data-audio-download") });
              showToast("Audio pack downloaded.");
              await renderAudioPacks();
            } catch (err) {
              showToast(friendlyRuntimeError(err));
              btn.disabled = false;
            }
          });
        });
        slot.querySelectorAll("[data-audio-remove]").forEach((btn) => {
          btn.addEventListener("click", () => {
            onSecondClick(btn, "Click again to remove", async () => {
              btn.disabled = true;
              try {
                await invoke("remove_audio_pack", { packId: btn.getAttribute("data-audio-remove") });
                showToast("Audio pack removed.");
                await renderAudioPacks();
              } catch (err) {
                showToast(friendlyRuntimeError(err));
                btn.disabled = false;
              }
            });
          });
        });
        const openAudioRunnerForm = ({
          packId,
          description,
          cmdLabel,
          cmdValue,
          cmdPlaceholder,
          emptyCmdToast,
          modelLabel = "",
          modelPlaceholder = "",
          requireModel = false,
          emptyModelToast = "",
          onSave,
        }) => {
          slot.querySelectorAll("[data-audio-runner-form]").forEach((el) => el.remove());
          const card = [...slot.querySelectorAll("[data-audio-pack]")].find(
            (el) => el.getAttribute("data-audio-pack") === packId,
          );
          if (!card) return;
          const form = document.createElement("div");
          form.setAttribute("data-audio-runner-form", packId);
          form.style.cssText = "flex:1 1 100%;width:100%;display:flex;flex-direction:column;gap:6px;padding:8px 10px;border:1px solid var(--border);border-radius:8px;background:var(--surface)";
          form.innerHTML = `
            <p class="muted" style="margin:0;font-size:calc(12px * var(--text-scale))">${escapeHtml(description)}</p>
            <label style="font-size:calc(12px * var(--text-scale))">${escapeHtml(cmdLabel)}</label>
            <input type="text" class="input" data-audio-form-cmd value="${escapeHtml(cmdValue)}" placeholder="${escapeHtml(cmdPlaceholder)}" />
            ${modelLabel ? `<label style="font-size:calc(12px * var(--text-scale))">${escapeHtml(modelLabel)}</label><input type="text" class="input" data-audio-form-model value="" placeholder="${escapeHtml(modelPlaceholder)}" />` : ""}
            <div class="row" style="gap:6px;justify-content:flex-end">
              <button type="button" class="btn btn-ghost btn-sm" data-audio-form-cancel>Cancel</button>
              <button type="button" class="btn btn-primary btn-sm" data-audio-form-save>Save</button>
            </div>
          `;
          card.appendChild(form);
          const cmdInput = form.querySelector("[data-audio-form-cmd]");
          const modelInput = form.querySelector("[data-audio-form-model]");
          const saveBtn = form.querySelector("[data-audio-form-save]");
          const cancelBtn = form.querySelector("[data-audio-form-cancel]");
          const submit = async () => {
            const trimmedCmd = cmdInput.value.trim();
            if (!trimmedCmd) {
              showToast(emptyCmdToast);
              cmdInput.focus();
              return;
            }
            const trimmedModel = modelInput ? modelInput.value.trim() : "";
            if (requireModel && !trimmedModel) {
              showToast(emptyModelToast);
              modelInput?.focus();
              return;
            }
            saveBtn.disabled = true;
            cancelBtn.disabled = true;
            try {
              await onSave(trimmedCmd, trimmedModel);
              await renderAudioPacks();
            } catch (err) {
              showToast(friendlyRuntimeError(err));
              saveBtn.disabled = false;
              cancelBtn.disabled = false;
            }
          };
          saveBtn.addEventListener("click", submit);
          cancelBtn.addEventListener("click", () => form.remove());
          const onKey = (ev) => {
            if (ev.key === "Enter") {
              ev.preventDefault();
              submit();
            } else if (ev.key === "Escape") {
              ev.preventDefault();
              ev.stopPropagation();
              form.remove();
            }
          };
          cmdInput.addEventListener("keydown", onKey);
          modelInput?.addEventListener("keydown", onKey);
          cmdInput.focus();
        };
        slot.querySelectorAll("[data-audio-runner]").forEach((btn) => {
          btn.addEventListener("click", () => {
            const packId = btn.getAttribute("data-audio-runner");
            openAudioRunnerForm({
              packId,
              description: "Local binary or script for this pack (absolute path or PATH name). STT: command <audio_path> → transcript on stdout. TTS: command --text <text> --output <path>. For Whisper.cpp / Piper use those dedicated buttons instead.",
              cmdLabel: "Runner command",
              cmdValue: "",
              cmdPlaceholder: "/path/to/runner or command name",
              emptyCmdToast: "Provide a runner path.",
              onSave: async (trimmed) => {
                await invoke("register_audio_pack_runner", { packId, command: trimmed });
                showToast("Runner registered.");
              },
            });
          });
        });
        slot.querySelectorAll("[data-audio-whisper]").forEach((btn) => {
          btn.addEventListener("click", () => {
            const packId = btn.getAttribute("data-audio-whisper");
            openAudioRunnerForm({
              packId,
              description: "Whisper.cpp binary (absolute path or PATH name). Invokes: command …args… -m <model> -f <audio_path> → transcript on stdout.",
              cmdLabel: "Whisper.cpp binary",
              cmdValue: "whisper-cli",
              cmdPlaceholder: "whisper-cli",
              emptyCmdToast: "Provide a Whisper.cpp binary.",
              modelLabel: "Model file (optional — leave blank to use this pack's downloaded model)",
              modelPlaceholder: "Path to local Whisper model file",
              onSave: async (trimmedCmd, trimmedModel) => {
                await invoke("register_whisper_cpp_runner", {
                  packId,
                  command: trimmedCmd,
                  model: trimmedModel,
                });
                showToast("Whisper.cpp runner registered.");
              },
            });
          });
        });
        slot.querySelectorAll("[data-audio-piper]").forEach((btn) => {
          btn.addEventListener("click", () => {
            const packId = btn.getAttribute("data-audio-piper");
            openAudioRunnerForm({
              packId,
              description: "Piper binary (absolute path or PATH name). Invokes: command …args… --model <onnx> -f <path> with text on stdin.",
              cmdLabel: "Piper binary",
              cmdValue: "piper",
              cmdPlaceholder: "piper",
              emptyCmdToast: "Provide a Piper binary.",
              modelLabel: "ONNX voice file (optional — leave blank to use this pack's downloaded voice)",
              modelPlaceholder: "Path to local Piper .onnx file",
              onSave: async (trimmedCmd, trimmedModel) => {
                await invoke("register_piper_runner", {
                  packId,
                  command: trimmedCmd,
                  model: trimmedModel,
                });
                showToast("Piper runner registered.");
              },
            });
          });
        });
        slot.querySelectorAll("[data-audio-cpp]").forEach((btn) => {
          btn.addEventListener("click", async () => {
            const packId = btn.getAttribute("data-audio-cpp");
            let detectedCmd = "audiocpp_cli";
            try {
              const tools = await invoke("detect_local_media_tools");
              if (tools?.audio_cpp) detectedCmd = tools.audio_cpp;
            } catch { /* fallback to PATH name */ }
            openAudioRunnerForm({
              packId,
              description: "audio.cpp CLI binary (Vulkan/Metal/CPU GGUF engine). Supports VoxCPM2, Qwen3-TTS, and Whisper GGUF models.",
              cmdLabel: "audio.cpp CLI binary",
              cmdValue: detectedCmd,
              cmdPlaceholder: "audiocpp_cli",
              emptyCmdToast: "Provide an audio.cpp binary path.",
              modelLabel: "GGUF model file",
              modelPlaceholder: "~/Models/audio/voxcpm2-q8_0.gguf",
              requireModel: true,
              emptyModelToast: "Provide a GGUF model path for audio.cpp.",
              onSave: async (trimmedCmd, trimmedModel) => {
                const lowerModel = trimmedModel.toLowerCase();
                const family = lowerModel.includes("voxcpm")
                  ? "voxcpm2"
                  : lowerModel.includes("qwen")
                    ? "qwen3_tts"
                    : lowerModel.includes("whisper")
                      ? "whisper"
                      : packId.startsWith("stt-")
                        ? "whisper"
                        : "voxcpm2";
                await invoke("register_audio_cpp_runner", {
                  packId,
                  command: trimmedCmd,
                  model: trimmedModel,
                  family,
                  backend: "best",
                });
                showToast("audio.cpp runner registered.");
              },
            });
          });
        });
      } catch (err) {
        slot.innerHTML = `<p class="muted">${escapeHtml(friendlyRuntimeError(err))}</p>`;
      }
    };
    renderAudioPacks();

    const ap = appState.appearance;
    const appearanceCard = document.createElement("div");
    appearanceCard.className = "card";

    const accentButtons = ACCENT_MODES.map(
      (a) =>
        `<button type="button" class="seg-btn ${ap.accent === a ? "active" : ""}" data-accent-pick="${a}">${a[0].toUpperCase() + a.slice(1)}</button>`,
    ).join("");
    const toneButtons = TONE_MODES.map(
      (t) =>
        `<button type="button" class="seg-btn ${ap.tone === t ? "active" : ""}" data-tone-pick="${t}">${t[0].toUpperCase() + t.slice(1)}</button>`,
    ).join("");
    const densityButtons = DENSITY_MODES.map(
      (d) =>
        `<button type="button" class="seg-btn ${ap.density === d ? "active" : ""}" data-density-pick="${d}">${d[0].toUpperCase() + d.slice(1)}</button>`,
    ).join("");
    const textButtons = TEXT_SIZES.map(
      (sz) =>
        `<button type="button" class="seg-btn ${ap.textSize === sz ? "active" : ""}" data-size-pick="${sz}">${sz[0].toUpperCase() + sz.slice(1)}</button>`,
    ).join("");

    appearanceCard.innerHTML = `
      <strong>Accent</strong>
      <div class="seg-group">${accentButtons}</div>
      <strong>Tone</strong>
      <div class="seg-group">${toneButtons}</div>
      <strong>Density</strong>
      <div class="seg-group cols-2">${densityButtons}</div>
      <strong>Sidebar</strong>
      <div class="seg-group cols-2">
        <button type="button" class="seg-btn ${ap.sidebar ? "active" : ""}" data-sidebar-pick="true">On</button>
        <button type="button" class="seg-btn ${!ap.sidebar ? "active" : ""}" data-sidebar-pick="false">Off</button>
      </div>
      <strong>Text size</strong>
      <div class="seg-group">${textButtons}</div>
    `;

    const syncAppearanceButtons = () => {
      const cur = appState.appearance;
      appearanceCard.querySelectorAll("[data-accent-pick]").forEach((b) => b.classList.toggle("active", b.getAttribute("data-accent-pick") === cur.accent));
      appearanceCard.querySelectorAll("[data-tone-pick]").forEach((b) => b.classList.toggle("active", b.getAttribute("data-tone-pick") === cur.tone));
      appearanceCard.querySelectorAll("[data-density-pick]").forEach((b) => b.classList.toggle("active", b.getAttribute("data-density-pick") === cur.density));
      appearanceCard.querySelectorAll("[data-sidebar-pick]").forEach((b) => b.classList.toggle("active", (b.getAttribute("data-sidebar-pick") === "true") === cur.sidebar));
      appearanceCard.querySelectorAll("[data-size-pick]").forEach((b) => b.classList.toggle("active", b.getAttribute("data-size-pick") === cur.textSize));
    };

    appearanceCard.querySelectorAll("[data-accent-pick]").forEach((btn) => {
      btn.onclick = () => {
        applyAppearance({ ...appState.appearance, accent: btn.getAttribute("data-accent-pick") });
        syncAppearanceButtons();
      };
    });
    appearanceCard.querySelectorAll("[data-tone-pick]").forEach((btn) => {
      btn.onclick = () => {
        applyAppearance({ ...appState.appearance, tone: btn.getAttribute("data-tone-pick") });
        syncAppearanceButtons();
      };
    });
    appearanceCard.querySelectorAll("[data-density-pick]").forEach((btn) => {
      btn.onclick = () => {
        applyAppearance({ ...appState.appearance, density: btn.getAttribute("data-density-pick") });
        syncAppearanceButtons();
      };
    });
    appearanceCard.querySelectorAll("[data-sidebar-pick]").forEach((btn) => {
      btn.onclick = () => {
        applyAppearance({
          ...appState.appearance,
          sidebar: btn.getAttribute("data-sidebar-pick") === "true",
        });
        syncAppearanceButtons();
      };
    });
    appearanceCard.querySelectorAll("[data-size-pick]").forEach((btn) => {
      btn.onclick = () => {
        applyAppearance({ ...appState.appearance, textSize: btn.getAttribute("data-size-pick") });
        syncAppearanceButtons();
      };
    });
    panels.appearance.appendChild(appearanceCard);

    const harnessOptions = b.harnesses
      .map((h) => {
        const recommended = h.id === "keel" ? " — default" : "";
        const missing = h.available ? "" : " (not installed)";
        return `<option value="${escapeHtml(h.id)}" ${h.id === b.config.harness_mode ? "selected" : ""}>${escapeHtml(h.name)}${recommended}${missing}</option>`;
      })
      .join("");
    const harnessHint = b.config.harness_mode === "keel-cli"
      ? `<p class="muted">Code uses Keel Code (<code>keel</code>). Finish the current turn before resuming the same journal in a terminal.</p>`
      : `<p class="muted">Select Keel Code (CLI) to share Code journals with a current <code>keel</code> binary installed on PATH.</p>`;
    const makeCard = (panel, html) => {
      const el = document.createElement("div");
      el.className = "card";
      el.innerHTML = html;
      panel.appendChild(el);
      return el;
    };
    const memoryCard = makeCard(panels.ai, `
      <strong>Memory</strong>
      <p class="muted">What Keel should always know. For example your name, your language, or how you like answers.</p>
      <div class="row"><button id="cust-memory" type="button" class="btn btn-sm">Open Memory</button></div>
    `);
    memoryCard.querySelector("#cust-memory").onclick = () => everyday.preferences();
    panels.ai.prepend(memoryCard);
    makeCard(panels.ai, `
      <details class="advanced-drawer">
        <summary class="import-gguf-toggle">Advanced</summary>
        <div class="advanced-drawer-body">
          <label for="cust-ctx"><strong>How much Keel keeps in mind</strong></label>
          <p class="muted">Longer needs more memory and answers more slowly.</p>
          <select id="cust-ctx" class="select-field">
            <option value="0" ${!b.config.context_window ? "selected" : ""}>Auto (${b.system_ram_gb >= 48 ? "32K" : b.system_ram_gb >= 16 ? "16K" : "8K"} for this computer)</option>
            <option value="4096" ${b.config.context_window === 4096 ? "selected" : ""}>4,096 tokens (smallest RAM, coolest)</option>
            <option value="8192" ${b.config.context_window === 8192 ? "selected" : ""}>8,192 tokens (lighter RAM)</option>
            <option value="16384" ${b.config.context_window === 16384 ? "selected" : ""}>16,384 tokens (longer docs)</option>
            <option value="32768" ${b.config.context_window === 32768 ? "selected" : ""}>32,768 tokens (high RAM)</option>
            <option value="65536" ${b.config.context_window === 65536 ? "selected" : ""}>65,536 tokens (64K · large repos)</option>
            <option value="131072" ${b.config.context_window === 131072 ? "selected" : ""}>131,072 tokens (128K · 64 GB+ RAM)</option>
          </select>
          <label for="cust-llama"><strong>Custom local engine path</strong></label>
          <input id="cust-llama" class="input mono" value="${escapeHtml(b.config.llama_server_path || "")}" placeholder="Leave blank to use Keel's built-in engine" />
        </div>
      </details>
    `);
    makeCard(panels.code, `
      <label class="row"><input id="cust-auto" type="checkbox" ${b.config.auto_apply_edits ? "checked" : ""} /> <strong>Apply file changes without asking me first</strong></label>
      <p class="muted">Off: Keel shows each change and waits for you.</p>
    `);
    makeCard(panels.code, `
      <label for="cust-harness"><strong>Coding engine</strong></label>
      <div class="row" style="gap:6px;align-items:center">
        <select id="cust-harness" class="select-field grow">${harnessOptions}</select>
        <button type="button" id="cust-find-keel" class="btn btn-sm btn-ghost" title="Pick the keel executable and keep a private copy">Find Keel Code…</button>
      </div>
      ${harnessHint}
      <label for="cust-profile"><strong>Code tools</strong></label>
      <select id="cust-profile" class="select-field">${codeProfileOptions(b.config.code_profile)}</select>
      <p class="muted">Smaller sets leave more of a small model's memory for your code. Used with Keel Code (CLI).</p>
    `);
    const updateCard = document.createElement("div");
    updateCard.className = "card";
    const renderSettingsUpdate = () => {
      const info = appState.appUpdate;
      const statusHtml = !info
        ? `<p class="muted">You are running Keel Desktop v${escapeHtml(b.version)}.</p>`
        : info.available
          ? `<p class="muted">Keel Desktop <strong>v${escapeHtml(String(info.version || "").replace(/^v/i, ""))}</strong> is available (current: v${escapeHtml(info.current_version)}). ${
              info.can_install_in_place
                ? "Updates download, verify their signature, and restart right inside Keel. On Linux packages Keel asks for your password once."
                : "In-app updates are not available for this build — open the release page to download the updated package."
            }</p>`
          : `<p class="muted">Keel Desktop v${escapeHtml(info.current_version)} is up to date.</p>`;
      const installBtn = info?.available
        ? `<button id="install-app-update-btn" type="button" class="btn btn-primary btn-sm" ${appState.appUpdateBusy ? "disabled" : ""}>${
            appState.appUpdateBusy
              ? escapeHtml(updateProgressLabel())
              : info.can_install_in_place
                ? "Update & restart"
                : "Download installer"
          }</button>`
        : "";
      updateCard.innerHTML = `
        <strong>App updates</strong>
        ${statusHtml}
        <div class="row" style="gap:8px;flex-wrap:wrap">
          <button id="check-app-update-btn" type="button" class="btn btn-sm" ${appState.appUpdateBusy ? "disabled" : ""}>Check for updates</button>
          ${installBtn}
          ${info?.available && info.release_url ? `<a class="btn btn-ghost btn-sm" href="#" data-external-link="${escapeHtml(info.release_url)}">Release notes</a>` : ""}
        </div>
      `;
      updateCard.querySelector("#check-app-update-btn")?.addEventListener("click", async (ev) => {
        ev.target.disabled = true;
        ev.target.textContent = "Checking…";
        await checkAppUpdate({ silent: false });
        renderSettingsUpdate();
      });
      updateCard.querySelector("#install-app-update-btn")?.addEventListener("click", async () => {
        await installOrDownloadAppUpdate();
        renderSettingsUpdate();
      });
    };
    renderSettingsUpdate();
    panels.general.appendChild(updateCard);

    const mobileHostCard = document.createElement("div");
    mobileHostCard.className = "card";
    mobileHostCard.innerHTML = `<strong>Connect Keel Mobile</strong><p class="muted">Loading pairing status…</p>`;
    panels.devices.appendChild(mobileHostCard);
    const phoneIds = (phones) => phones.map((phone) => phone.id).join();
    let shownPhones = "";
    const renderMobileHostCard = async () => {
      try {
        const st = await invoke("get_mobile_host_status");
        const urlsHtml = (st.urls || [])
          .map((u) => `<code style="display:inline-block;margin-right:6px">${escapeHtml(u)}</code>`)
          .join("");
        const fw = st.firewall || {};
        const firewallNeedsAttention = st.running && fw.kind && fw.port_open !== true;
        const firewallBlock = firewallNeedsAttention
          ? `<div id="mobile-firewall-warning" role="alert" style="margin:4px 0 8px;padding:10px 12px;border-radius:10px;border:1px solid rgba(240,180,60,0.45);background:rgba(240,180,60,0.10);font-size:calc(12.5px * var(--text-scale))">
              <p style="margin:0 0 8px"><strong>Phones may not be able to connect.</strong> ${escapeHtml(fw.message || "")}</p>
              ${
                fw.can_allow
                  ? `<button id="allow-mobile-firewall-btn" type="button" class="btn btn-primary btn-sm">Allow phones to connect</button>
                     <span class="muted" style="margin-left:6px">Asks for your computer password once. Opens only your home network and Tailscale.</span>`
                  : `<span class="muted">Open port ${escapeHtml(String(st.port))}/tcp in your firewall settings.</span>`
              }
            </div>`
          : "";
        const qrBlock =
          st.running && st.qr_svg
            ? `<div style="display:flex;gap:14px;align-items:center;flex-wrap:wrap;margin:10px 0">
                <div style="background:#fff;padding:10px;border-radius:12px;line-height:0;box-shadow:0 1px 4px rgba(0,0,0,0.12)">${st.qr_svg}</div>
                <div style="flex:1;min-width:190px;font-size:calc(12.5px * var(--text-scale))">
                  <p style="margin:0 0 6px">Open <strong>Keel Mobile → Connections → Pair a computer</strong> and scan this QR code. Each code pairs one phone; the next one appears by itself.</p>
                  <p class="muted" style="margin:0 0 6px">Your phone stays free to run its own tiny model while this computer handles heavy or scheduled work in the background.</p>
                  <div style="margin:6px 0">${urlsHtml}</div>
                  <div class="muted">Active tasks: ${st.active_turns || 0} · Waiting approval: ${st.pending_approvals || 0} · 24/7 schedules: ${st.schedule_count || 0}</div>
                </div>
              </div>${firewallBlock}`
            : `<p class="muted">Turn this on to pair your iPhone with a single QR scan. Uses pinned HTTPS on your home Wi-Fi (and Tailscale automatically if installed). Nothing goes through a third-party server.</p>`;
        mobileHostCard.innerHTML = `
          <div class="row" style="gap:8px;align-items:center">
            <strong class="grow">Connect Keel Mobile</strong>
            <button id="toggle-mobile-host-btn" type="button" class="btn ${st.running ? "" : "btn-primary"} btn-sm">${st.running ? "Turn off" : "Turn on & show QR"}</button>
          </div>
          ${qrBlock}
          ${
            st.running
              ? `<div class="row" style="gap:8px;flex-wrap:wrap;margin-top:6px">
                  <button id="copy-mobile-pair-btn" type="button" class="btn btn-sm">Copy pairing link</button>
                  <button id="rotate-mobile-pair-btn" type="button" class="btn btn-ghost btn-sm">New QR code</button>
                </div>`
              : ""
          }
          ${st.error ? `<p role="alert">${escapeHtml(st.error)}</p>` : ""}
          ${phonesHtml(st.phones || [], st.commands_available)}
        `;
        shownPhones = phoneIds(st.phones || []);
        bindPhones(mobileHostCard, { invoke, toast: showToast, refresh: renderMobileHostCard });
        mobileHostCard.querySelector("#toggle-mobile-host-btn").onclick = async (ev) => {
          ev.target.disabled = true;
          try {
            await invoke("set_mobile_host_enabled", { enabled: !st.running, port: null });
            await renderMobileHostCard();
            showToast(st.running ? "Keel Mobile host turned off." : "Ready to scan from Keel Mobile.");
          } catch (err) {
            showToast(friendlyRuntimeError(err));
            ev.target.disabled = false;
          }
        };
        const allowFwBtn = mobileHostCard.querySelector("#allow-mobile-firewall-btn");
        if (allowFwBtn) {
          allowFwBtn.onclick = async () => {
            allowFwBtn.disabled = true;
            allowFwBtn.textContent = "Waiting for password…";
            try {
              await invoke("allow_mobile_host_firewall");
              await renderMobileHostCard();
              showToast("Phones can now connect. Scan the QR code from Keel Mobile.");
            } catch (err) {
              showToast(String(err));
              allowFwBtn.disabled = false;
              allowFwBtn.textContent = "Allow phones to connect";
            }
          };
        }
        const copyBtn = mobileHostCard.querySelector("#copy-mobile-pair-btn");
        if (copyBtn && st.pairing_uri) {
          copyBtn.onclick = async () => {
            try {
              await navigator.clipboard.writeText(st.pairing_uri);
              showToast("Pairing link copied.");
            } catch {
              showToast("Could not access clipboard.");
            }
          };
        }
        const rotateBtn = mobileHostCard.querySelector("#rotate-mobile-pair-btn");
        if (rotateBtn) {
          rotateBtn.onclick = async () => {
            rotateBtn.disabled = true;
            try {
              await invoke("new_phone_code");
              await renderMobileHostCard();
              showToast("The old QR code no longer works. Paired phones stay connected.");
            } catch (err) {
              showToast(friendlyRuntimeError(err));
              rotateBtn.disabled = false;
            }
          };
        }
      } catch (err) {
        mobileHostCard.innerHTML = `<strong>Connect Keel Mobile</strong><p class="muted">${escapeHtml(String(err))}</p>`;
      }
    };
    renderMobileHostCard();
    // A phone that just scanned the code shows up here, with a fresh code for the next one.
    const watchPhones = setInterval(async () => {
      if (!mobileHostCard.isConnected || els.modalBackdrop.classList.contains("hidden")) {
        clearInterval(watchPhones);
        return;
      }
      const phones = await invoke("list_phones").catch(() => null);
      if (phones && phoneIds(phones) !== shownPhones) await renderMobileHostCard();
    }, 2000);

    const consoleHostCard = document.createElement("div");
    consoleHostCard.className = "card";
    panels.devices.appendChild(consoleHostCard);
    const renderConsoleHostCard = async () => {
      try {
        const st = await invoke("get_lan_host_status");
        consoleHostCard.innerHTML = `
          <div class="row" style="gap:8px;align-items:center">
            <strong class="grow">Connect Keel Console (Xbox)</strong>
            <button id="toggle-console-host-btn" type="button" class="btn ${st.running ? "" : "btn-primary"} btn-sm">${st.running ? "Turn off" : "Turn on"}</button>
          </div>
          ${
            st.running
              ? `<p style="margin:8px 0 4px">On your Xbox, open <strong>Keel Console → Models → Scan home LAN</strong>. It finds <strong>${escapeHtml(st.hostName || "this computer")}</strong> by itself; enter this PIN when asked:</p>
                 <div class="mono" style="font-size:calc(22px * var(--text-scale));letter-spacing:4px;margin:6px 0">${escapeHtml(st.pairingPin || "")}</div>
                 <p class="muted" style="margin:0">Address: <code>${escapeHtml(st.lanUrl)}</code> · Model: ${escapeHtml(st.activeModel || "start a model in Keel first")}</p>
                 <div class="row" style="gap:8px;margin-top:8px"><button id="new-console-pin-btn" type="button" class="btn btn-ghost btn-sm">New PIN</button></div>`
              : `<p class="muted">Let Keel Console on your Xbox use the model running on this computer, over your home Wi-Fi. Bigger models than the console can hold. Protected by a PIN; nothing leaves your home network.</p>`
          }
        `;
        consoleHostCard.querySelector("#toggle-console-host-btn").onclick = async (ev) => {
          ev.target.disabled = true;
          try {
            await invoke("set_lan_host_enabled", { enabled: !st.running, requirePin: true });
            await renderConsoleHostCard();
            showToast(st.running ? "Keel Console sharing turned off." : "Your Xbox can now find this computer.");
          } catch (err) {
            showToast(friendlyRuntimeError(err));
            ev.target.disabled = false;
          }
        };
        const pinBtn = consoleHostCard.querySelector("#new-console-pin-btn");
        if (pinBtn) {
          pinBtn.onclick = async () => {
            pinBtn.disabled = true;
            try {
              await invoke("regenerate_lan_pairing_pin");
              await renderConsoleHostCard();
              showToast("New PIN made. Enter it on the Xbox again.");
            } catch (err) {
              showToast(friendlyRuntimeError(err));
              pinBtn.disabled = false;
            }
          };
        }
      } catch (err) {
        consoleHostCard.innerHTML = `<strong>Connect Keel Console (Xbox)</strong><p class="muted">${escapeHtml(String(err))}</p>`;
      }
    };
    renderConsoleHostCard();

    const backgroundCard = document.createElement("div");
    backgroundCard.className = "card";
    const renderBackgroundCard = () => {
      const enabled = Boolean(appState.bootstrap?.config?.run_in_background);
      backgroundCard.innerHTML = `
        <div class="row" style="gap:8px;align-items:center">
          <div class="grow">
            <strong>Keep Keel running</strong>
            <p class="muted" style="margin:4px 0 0">Start Keel when you log in and keep schedules and phone access alive after you close the window. Reopen it from the tray icon; Quit from the tray stops it.</p>
          </div>
          <button id="toggle-background-btn" type="button" class="btn btn-sm ${enabled ? "" : "btn-primary"}">${enabled ? "Turn off" : "Turn on"}</button>
        </div>`;
      backgroundCard.querySelector("#toggle-background-btn").onclick = async (ev) => {
        ev.target.disabled = true;
        try {
          const cfg = await invoke("set_run_in_background", { enabled: !enabled });
          if (appState.bootstrap) appState.bootstrap.config = cfg;
          renderBackgroundCard();
          showToast(enabled ? "Keel will quit when its window closes." : "Keel stays in the tray and starts at login.");
        } catch (err) {
          showToast(friendlyRuntimeError(err));
          ev.target.disabled = false;
        }
      };
    };
    renderBackgroundCard();
    panels.general.appendChild(backgroundCard);

    const trashCard = document.createElement("div");
    trashCard.className = "card hidden";
    trashCard.innerHTML = `
      <div class="row">
        <strong class="grow">Recently deleted chats</strong>
        <button id="empty-trash-btn" type="button" class="btn btn-ghost btn-sm">Empty trash</button>
      </div>
      <div id="trash-threads-list" style="margin-top:8px"></div>
    `;
    panels.general.appendChild(trashCard);
    const renderTrashList = async () => {
      try {
        const trashed = await invoke("list_trashed_threads");
        if (!trashed?.length) {
          trashCard.classList.add("hidden");
          return;
        }
        trashCard.classList.remove("hidden");
        const slot = trashCard.querySelector("#trash-threads-list");
        slot.innerHTML = trashed
          .map(
            (t) => `<div class="row" style="gap:8px;margin:4px 0">
              <span class="grow" style="font-size:calc(12.5px * var(--text-scale))">${escapeHtml(t.title || "Untitled")} <span class="muted">(${t.message_count || 0} msgs)</span></span>
              <button type="button" class="btn btn-sm" data-restore-trash="${escapeHtml(t.id)}">Restore</button>
            </div>`,
          )
          .join("");
        slot.querySelectorAll("[data-restore-trash]").forEach((btn) => {
          btn.onclick = async () => {
            btn.disabled = true;
            try {
              const restored = await invoke("restore_thread", { id: btn.getAttribute("data-restore-trash") });
              await refreshBootstrap();
              await loadSession(restored.id);
              showToast(`Restored "${restored.title}".`);
              await renderTrashList();
            } catch (err) {
              showToast(friendlyRuntimeError(err));
              btn.disabled = false;
            }
          };
        });
      } catch {
        trashCard.classList.add("hidden");
      }
    };
    const emptyTrashBtn = trashCard.querySelector("#empty-trash-btn");
    emptyTrashBtn.onclick = () => {
      onSecondClick(emptyTrashBtn, "Click again to empty trash", async () => {
        emptyTrashBtn.disabled = true;
        try {
          await invoke("empty_trash");
          showToast("Trash emptied.");
          await renderTrashList();
        } catch (err) {
          showToast(friendlyRuntimeError(err));
          emptyTrashBtn.disabled = false;
        }
      });
    };
    renderTrashList();
    makeCard(panels.general, `
      <strong>Keyboard shortcuts</strong>
      <div class="shortcuts-grid">
          <kbd>Ctrl/Cmd + N</kbd><span>New conversation</span>
          <kbd>Ctrl/Cmd + K</kbd><span>Search conversations</span>
          <kbd>Ctrl/Cmd + B</kbd><span>Toggle sidebar</span>
          <kbd>Ctrl/Cmd + 1 / 2 / 3</kbd><span>Switch Chat / Work / Code</span>
          <kbd>Ctrl/Cmd + ,</kbd><span>Open Settings</span>
          <kbd>Esc</kbd><span>Stop streaming or close dialog</span>
        </div>
      <div class="row"><button id="cust-reset-welcome" type="button" class="btn btn-ghost btn-sm">Show the welcome screen again</button></div>
    `);
    body.querySelector("#cust-reset-welcome").onclick = () => {
      try {
        localStorage.removeItem(WELCOME_STORAGE_KEY);
      } catch {
        // Ignore storage errors.
      }
      closeModal();
      welcome.show();
    };
    body.querySelector("#cust-find-keel").onclick = async (ev) => {
      ev.target.disabled = true;
      try {
        const list = await invoke("install_keel_cli");
        const installed = (list || []).find((h) => h.id === "keel-cli");
        if (!installed || !installed.available) return; // dialog cancelled
        const select = body.querySelector("#cust-harness");
        const option = [...select.options].find((o) => o.value === "keel-cli");
        if (option) {
          option.textContent = installed.name;
          select.value = "keel-cli";
        }
        autosave.schedule();
        showToast("Keel Code installed and selected for Code.");
      } catch (err) {
        showToast(String(err));
      } finally {
        ev.target.disabled = false;
      }
    };
    const field = (id) => body.querySelector(id);
    autosave = createAutosave(
      () => ({
        auto_apply_edits: field("#cust-auto").checked,
        harness_mode: field("#cust-harness").value,
        llama_server_path: field("#cust-llama").value || null,
        context_window: Number(field("#cust-ctx").value || 0),
        run_where: runWhere,
        graphics_share: graphicsShare,
        code_profile: field("#cust-profile").value,
      }),
      async (update) => {
        try {
          const saved = await invoke("save_customize_settings", { update });
          if (appState.bootstrap) appState.bootstrap.config = saved;
          renderHeader();
        } catch (err) {
          showToast(friendlyRuntimeError(err));
        }
      },
    );
    for (const id of ["#cust-auto", "#cust-harness", "#cust-llama", "#cust-ctx", "#cust-profile"]) {
      field(id).addEventListener("input", () => autosave.schedule());
    }
  });
  modalOnClose = () => autosave.flush();
  // After the window is visible, so the first-button focus can't undo it: the
  // engine button leads to the tool choice, anything else to its open section.
  const focusTarget = section === "code" ? "#cust-profile" : ".settings-tab.active";
  els.modalBody.querySelector(focusTarget)?.focus();
}

let toastTimer;
function showToast(message) {
  const toast = document.getElementById("global-notice");
  toast.textContent = message;
  toast.classList.remove("hidden");
  readingShown = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => toast.classList.add("hidden"), 8000);
}

// Most files are read at once. A long scan is not, so say what is going on.
let readingTimer = null;
let readingShown = false;
function showReading(name) {
  clearTimeout(readingTimer);
  const toast = document.getElementById("global-notice");
  if (!name) {
    if (readingShown) toast.classList.add("hidden");
    readingShown = false;
    return;
  }
  readingTimer = setTimeout(() => {
    showToast(`Reading ${name}… Scanned pages take about a second each.`);
    clearTimeout(toastTimer);
    readingShown = true;
  }, readingShown ? 0 : 700);
}

function clearNotice() {
  if (els.noticeSlot) els.noticeSlot.innerHTML = "";
}

function showNotice(message) {
  const slot = els.noticeSlot || els.approvalSlot;
  slot.innerHTML = `<div class="approval-card notice-card" role="status"><span class="notice-text">${escapeHtml(message)}</span><button type="button" class="icon-btn notice-dismiss" aria-label="Dismiss notice">&times;</button></div>`;
  slot.querySelector(".notice-dismiss")?.addEventListener("click", clearNotice);
}

function autoSizePromptInput() {
  els.promptInput.style.height = "auto";
  // On a hidden screen everything measures 0, which would squash the box flat.
  const needed = els.promptInput.scrollHeight;
  if (needed > 0) els.promptInput.style.height = `${Math.min(needed, 140)}px`;
}

async function importBrowserFiles(fileList) {
  if (appState.streaming || !fileList?.length) return;
  const files = [...fileList];
  if (appState.pendingDocuments.length + files.length > 8) {
    showToast("Attach up to 8 documents per message.");
    return;
  }
  const readBase64 = (file) =>
    new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => {
        const res = String(reader.result || "");
        const comma = res.indexOf(",");
        resolve(comma >= 0 ? res.slice(comma + 1) : res);
      };
      reader.onerror = () => reject(new Error(`Could not read ${file.name}`));
      reader.readAsDataURL(file);
    });
  const MAX_DROP_BYTES = 20 * 1024 * 1024;
  for (const file of files) {
    if (file.size > MAX_DROP_BYTES) {
      showToast(`${file.name || "File"} is larger than the 20 MB attachment limit.`);
      continue;
    }
    try {
      const base64Data = await readBase64(file);
      const name = file.name || `pasted-${Date.now()}.${(file.type || "image/png").split("/")[1] || "png"}`;
      const doc = await invoke("import_document_from_bytes", { name, base64Data });
      appState.pendingDocuments.push(doc);
    } catch (err) {
      showToast(friendlyRuntimeError(err));
    }
  }
  saveDraft();
  renderAttachmentChips();
}

async function stopGeneration() {
  if (!appState.streaming) return;
  els.telemetryLeft.textContent = "Stopping…";
  await invoke("stop_generation");
}

function wireUi() {
  try {
    const savedThink = localStorage.getItem(THINKING_STORAGE_KEY);
    if (savedThink !== null) els.thinkingToggle.checked = savedThink === "1";
  } catch {
    // Ignore storage errors.
  }
  els.thinkingToggle.addEventListener("change", () => {
    try { localStorage.setItem(THINKING_STORAGE_KEY, els.thinkingToggle.checked ? "1" : "0"); }
    catch { /* Ignore storage errors. */ }
  });

  els.toggleSidebarBtn.onclick = () => {
    applyAppearance({ ...appState.appearance, sidebar: !appState.appearance.sidebar });
  };
  els.newChatBtn.onclick = () => createNewSession(MODES[appState.activeView]?.preset || "chat");
  els.newAgentBtn.onclick = els.newChatBtn.onclick;
  document.getElementById("thread-settings-btn").onclick = everyday.threadSettings;
  document.getElementById("new-project-btn").onclick = () => everyday.editProject();
  document.getElementById("memory-btn").onclick = () => everyday.preferences();
  let searchTimer;
  document.getElementById("thread-search").oninput = (event) => { clearTimeout(searchTimer); searchTimer = setTimeout(() => everyday.search(event.target.value), 200); };
  document.getElementById("attach-conversation-btn").onclick = () => {
    if (appState.streaming || !appState.session) return;
    const target = appState.session.id;
    everyday.chooseConversationContext((document) => {
      if (appState.session?.id !== target || appState.streaming) return false;
      if (appState.pendingDocuments.some((source) => source.id === document.id)) {
        showToast("That conversation is already attached.");
        return false;
      }
      if (appState.pendingDocuments.length >= 8) {
        showToast("Attach up to 8 sources per message.");
        return false;
      }
      appState.pendingDocuments.push(document);
      saveDraft();
      renderAttachmentChips();
      requestAnimationFrame(() => els.promptInput.focus());
      return true;
    });
  };
  document.getElementById("attach-docs-btn").onclick = async () => {
    if (appState.streaming) return;
    try {
      const { documents, errors } = await invoke("pick_documents");
      if (appState.pendingDocuments.length + documents.length > 8) { showToast("Attach up to 8 documents per message."); return; }
      appState.pendingDocuments.push(...documents); saveDraft(); renderAttachmentChips();
      if (errors.length) showToast(errors.join(" · "));
    } catch (err) {
      showToast(friendlyRuntimeError(err));
    }
  };
  if (els.micBtn) {
    els.micBtn.onclick = () => { toggleVoiceRecording(); };
    refreshSpeechAvailability();
  }
  const chatCol = document.querySelector(".chat-column");
  if (chatCol) {
    let dragDepth = 0;
    chatCol.addEventListener("dragenter", (e) => {
      if (!e.dataTransfer?.types?.includes("Files")) return;
      e.preventDefault();
      dragDepth += 1;
      chatCol.classList.add("drop-active");
    });
    chatCol.addEventListener("dragover", (e) => {
      if (!e.dataTransfer?.types?.includes("Files")) return;
      e.preventDefault();
    });
    chatCol.addEventListener("dragleave", () => {
      dragDepth = Math.max(0, dragDepth - 1);
      if (dragDepth === 0) chatCol.classList.remove("drop-active");
    });
    chatCol.addEventListener("drop", async (e) => {
      e.preventDefault();
      dragDepth = 0;
      chatCol.classList.remove("drop-active");
      if (e.dataTransfer?.files?.length) await importBrowserFiles(e.dataTransfer.files);
    });
  }
  els.promptInput.addEventListener("paste", async (e) => {
    const files = [...(e.clipboardData?.files || [])];
    if (!files.length) return;
    e.preventDefault();
    await importBrowserFiles(files);
  });
  document.addEventListener("click", (event) => {
    if (appState.modelSwitcherOpen && !event.target.closest(".model-pill-wrap")) {
      closeModelSwitcher();
    }
    const link = event.target.closest("[data-external-link]");
    if (link) { event.preventDefault(); invoke("open_external_link", { url: link.dataset.externalLink }).catch((error) => showToast(String(error))); }
  });
  document.addEventListener("keydown", (event) => {
    const mod = (event.ctrlKey || event.metaKey) && !event.altKey;
    const key = event.key.toLowerCase();
    const modalOpen = !els.modalBackdrop.classList.contains("hidden");
    const overlayOpen = modalOpen || welcome.isOpen();
    if (mod && key === "k" && !overlayOpen) {
      event.preventDefault();
      if (!appState.appearance.sidebar) {
        applyAppearance({ ...appState.appearance, sidebar: true });
      }
      document.getElementById("thread-search")?.focus();
      return;
    }
    if (mod && key === "b" && !overlayOpen) {
      event.preventDefault();
      applyAppearance({ ...appState.appearance, sidebar: !appState.appearance.sidebar });
      return;
    }
    if (mod && key === "n" && !overlayOpen) {
      event.preventDefault();
      createNewSession(MODES[appState.activeView]?.preset || "chat");
      return;
    }
    if (mod && event.key === "," && !overlayOpen) {
      event.preventDefault();
      openCustomizeModal();
      return;
    }
    if (mod && !event.shiftKey && ["1", "2", "3"].includes(event.key) && !overlayOpen) {
      event.preventDefault();
      setActiveView(event.key === "1" ? "chat" : event.key === "2" ? "work" : "code");
      return;
    }
    if (event.key === "Escape") {
      if (appState.modelSwitcherOpen) { closeModelSwitcher(); return; }
      if (modalOpen) { dismissModal(); return; }
      if (welcome.isOpen()) return;
      // Only where the reply is on screen, so that nobody ends it without seeing it.
      if (appState.streaming && MODES[appState.activeView]) {
        els.stopBtn.click();
      }
    }
    if (event.key === "Tab" && modalOpen) {
      const focusable = [...els.modalBackdrop.querySelectorAll("button, input, textarea, select, a[href], summary, [tabindex]:not([tabindex='-1'])")].filter((el) => !el.disabled && el.tabIndex >= 0 && el.getClientRects().length);
      const first = focusable[0], last = focusable[focusable.length - 1];
      if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last?.focus(); }
      else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first?.focus(); }
    }
  });

  document.querySelectorAll(".mode-nav-item").forEach((btn) => {
    btn.onclick = () => {
      closeModelSwitcher();
      if (btn.getAttribute("data-view") === "tools") images.showHub();
      setActiveView(btn.getAttribute("data-view"));
    };
  });

  document.querySelectorAll("[data-viewer-tab]").forEach((tab) => {
    tab.onclick = () => {
      appState.viewerTab = tab.getAttribute("data-viewer-tab");
      renderViewerPane();
    };
  });

  els.modelPillBtn.onclick = (event) => {
    event.stopPropagation();
    const b = appState.bootstrap;
    if (!b) return;
    if (welcome.status().paused) {
      closeModelSwitcher();
      welcome.show();
      return;
    }
    const hasAnyLocal = b.models.some((m) => m.installed || m.damaged);
    if (!isRuntimeLive(b.runtime) && !hasAnyLocal && !appState.waking) {
      closeModelSwitcher();
      welcome.show();
      return;
    }
    appState.modelSwitcherOpen = !appState.modelSwitcherOpen;
    els.modelPillBtn.setAttribute("aria-expanded", String(appState.modelSwitcherOpen));
    renderModelSwitcher();
  };
  document.getElementById("open-customize-btn").onclick = () => openCustomizeModal();
  els.harnessPillBtn.onclick = () => openCustomizeModal({ section: "code" });
  els.diffsPillBtn.onclick = openDiffsModal;
  els.publishPrBtn.onclick = openPublishModal;
  document.getElementById("modal-close-btn").onclick = dismissModal;
  document.getElementById("modal-discard").onclick = closeModal;
  document.getElementById("modal-keep-writing").onclick = () => {
    askAboutUnsaved(false);
    els.modalBody.querySelector("textarea, input")?.focus();
  };
  els.modalBackdrop.addEventListener("click", (event) => {
    if (event.target === els.modalBackdrop) dismissModal();
  });

  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && welcome.isOpen()) welcome.handleEscape();
  });

  els.chatScroll.addEventListener("click", async (e) => {
    const copyCode = e.target.closest("[data-copy-code]");
    if (copyCode) {
      try {
        await navigator.clipboard.writeText(copyCode.closest(".code-block").querySelector("code").textContent);
        copyCode.textContent = "Copied";
        setTimeout(() => { if (copyCode.isConnected) copyCode.textContent = "Copy code"; }, 1800);
      } catch {
        showToast("Could not access clipboard.");
      }
      return;
    }
    const copyMessage = e.target.closest("[data-copy-message]");
    if (copyMessage) {
      const msg = appState.session.messages.find((m) => m.id === copyMessage.dataset.copyMessage);
      try {
        await navigator.clipboard.writeText(msg?.content || "");
        copyMessage.textContent = "Copied";
        setTimeout(() => { if (copyMessage.isConnected) copyMessage.textContent = "Copy"; }, 1800);
      } catch {
        showToast("Could not access clipboard.");
      }
      return;
    }
    const speakMessage = e.target.closest("[data-speak-message]");
    if (speakMessage) {
      const msg = appState.session.messages.find((m) => m.id === speakMessage.dataset.speakMessage);
      await toggleReadAloud(msg, speakMessage);
      return;
    }
    const continueBtn = e.target.closest("[data-continue-message]");
    if (continueBtn && !appState.streaming) {
      await sendPrompt("Continue where you left off. Keep the partial answer and the proposed edits that are already staged, and finish the task from there.");
      return;
    }
    const retryUnsent = e.target.closest("[data-retry-unsent]");
    if (retryUnsent && !appState.streaming) {
      if (!els.promptInput.value.trim()) {
        const unsentUser = [...(appState.session?.messages || [])]
          .reverse()
          .find((m) => m.role === "user" && m.unsent);
        if (unsentUser) {
          els.promptInput.value = unsentUser.content || "";
          if (!appState.pendingDocuments.length && unsentUser.attachments?.length) {
            appState.pendingDocuments = unsentUser.attachments;
            renderAttachmentChips();
          }
          autoSizePromptInput();
        }
      }
      await sendCurrentPrompt();
      return;
    }
    const source = e.target.closest("[data-message-source]");
    if (source) { const doc = appState.session.messages.flatMap((m) => m.attachments || []).find((d) => d.id === source.dataset.messageSource); if (doc) everyday.previewSource(doc); return; }
    const editMessage = e.target.closest("[data-edit-message], [data-retry-message]");
    if (editMessage && !appState.streaming) {
      const id = editMessage.dataset.editMessage || editMessage.dataset.retryMessage;
      const message = appState.session.messages.find((m) => m.id === id);
      if (!message || message.unsent) return;
      try {
        const fork = await invoke("fork_thread", { id: appState.session.id, beforeMessageId: id });
        await refreshBootstrap(); await loadSession(fork.id);
        els.promptInput.value = message.content; appState.pendingDocuments = message.attachments || []; saveDraft(); renderAttachmentChips(); autoSizePromptInput();
        showToast("Editing a copy. Your original conversation is kept.");
        if (editMessage.dataset.retryMessage) await sendCurrentPrompt(); else els.promptInput.focus();
      } catch (err) {
        showToast(friendlyRuntimeError(err));
      }
      return;
    }
    const previewButton = e.target.closest("[data-edit-preview]");
    if (previewButton) {
      const draft = appState.session?.staged_edits.find((edit) => edit.id === previewButton.dataset.editPreview);
      if (draft && previewableDraft(draft)) {
        appState.viewerFile = draft.path;
        appState.selectedEditId = draft.id;
        appState.viewerOpen = true;
        appState.viewerTab = "preview";
        renderViewerPane();
      }
      return;
    }
    const showButton = e.target.closest("[data-edit-show]");
    if (showButton) {
      showEditInPane(showButton.dataset.editShow);
      return;
    }
    const undoBtn = e.target.closest("[data-edit-undo]");
    if (undoBtn) {
      e.preventDefault();
      e.stopPropagation();
      if (appState.session) await undoEdit(undoBtn.getAttribute("data-edit-undo"), undoBtn);
      return;
    }
    const approveBtn = e.target.closest("[data-edit-approve]");
    const rejectBtn = e.target.closest("[data-edit-reject]");
    if (!approveBtn && !rejectBtn) return;
    e.preventDefault();
    e.stopPropagation();
    if (!appState.session) return;

    if (approveBtn) {
      const editId = approveBtn.getAttribute("data-edit-approve");
      approveBtn.disabled = true;
      try {
        appState.session = await invoke("apply_staged_edit_cmd", {
          sessionId: appState.session.id,
          editId,
        });
        await refreshWorkspaceFiles();
        renderAll();
      } catch (err) {
        showToast(friendlyRuntimeError(err));
        approveBtn.disabled = false;
      }
    } else if (rejectBtn) {
      const editId = rejectBtn.getAttribute("data-edit-reject");
      rejectBtn.disabled = true;
      try {
        appState.session = await invoke("discard_staged_edit_cmd", {
          sessionId: appState.session.id,
          editId,
        });
        renderAll();
      } catch (err) {
        showToast(friendlyRuntimeError(err));
        rejectBtn.disabled = false;
      }
    }
  });

  els.workspacePillBtn.onclick = () => openWorkspace();
  els.composerWsChip.onclick = () => openWorkspace();
  // The whole box looks like the text field, so a click on its edge must type there too.
  document.querySelector(".composer-box").addEventListener("mousedown", (event) => {
    if (event.target.closest("button, input, select, textarea, label, a, .attachment-chips > *")) return;
    event.preventDefault();
    els.promptInput.focus();
  });
  els.chatScroll.addEventListener("scroll", () => {
    if (programmaticScroll || !appState.streaming) return;
    appState.followRun = chatAtEnd();
    updateJumpLatest();
  });
  els.jumpLatestBtn.onclick = () => {
    appState.followRun = true;
    scrollChatToEnd();
    updateJumpLatest();
  };

  els.toggleViewerBtn.onclick = () => {
    appState.viewerOpen = !appState.viewerOpen;
    if (appState.viewerOpen && !MODES[appState.activeView]) {
      appState.activeView = "code";
    }
    renderAll();
  };
  els.closeViewerBtn.onclick = () => {
    appState.viewerOpen = false;

    renderAll();
  };
  els.refreshViewerBtn.onclick = () => refreshWorkspaceFiles().then(loadViewerContent);
  els.viewerFileSelect.onchange = () => {
    appState.viewerFile = els.viewerFileSelect.value;
    loadViewerContent();
  };

  els.sendBtn.onclick = sendCurrentPrompt;
  els.stopBtn.onclick = stopGeneration;
  els.promptInput.addEventListener("input", () => { autoSizePromptInput(); saveDraft(); });
  els.promptInput.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      sendCurrentPrompt();
    }
  });
}

window.addEventListener("unhandledrejection", (event) => {
  showToast(friendlyRuntimeError(event.reason));
  event.preventDefault();
});

init().catch((err) => {
  window.__KEEL_STARTUP_ERROR__ = String(err);
  els.chatScroll.innerHTML = `<div class="empty-state"><h1>Keel Desktop</h1><p>${escapeHtml(String(err))}</p></div>`;
});
