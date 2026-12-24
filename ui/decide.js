import { escapeHtml } from "./markdown.js";

export const CHECK_STARTER_PACKS = [
  {
    id: "bills",
    label: "Bills & receipts",
    questions: [
      { id: "q-pay", kind: "yes_no", prompt: "Do I have to pay money because of this document?", options: [] },
      { id: "q-kind", kind: "choice", prompt: "What kind of document is this?", options: ["Bill", "Receipt", "Contract", "Letter", "Other"] },
      { id: "q-when", kind: "scale", prompt: "How soon must I act on it?", options: ["No action needed", "Some time later", "Within a few weeks", "Now — urgent or overdue"] },
    ],
  },
  {
    id: "contracts",
    label: "Contracts & leases",
    questions: [
      { id: "q-renew", kind: "yes_no", prompt: "Does this renew automatically if I do nothing?", options: [] },
      { id: "q-fee", kind: "yes_no", prompt: "Are there early cancellation fees or penalties?", options: [] },
      { id: "q-risk", kind: "scale", prompt: "How strict or risky are the terms?", options: ["Low", "Medium", "High"] },
    ],
  },
  {
    id: "applications",
    label: "Job applications",
    questions: [
      { id: "q-fit", kind: "yes_no", prompt: "Does the candidate meet the main requirements?", options: [] },
      { id: "q-level", kind: "choice", prompt: "What experience level fits best?", options: ["Entry", "Mid-level", "Senior"] },
      { id: "q-next", kind: "scale", prompt: "Recommend for an interview?", options: ["No", "Maybe", "Yes"] },
    ],
  },
];

const MAX_QUESTIONS = 10;
const STARTER_IDS = new Set(CHECK_STARTER_PACKS.flatMap((pack) => pack.questions.map((q) => q.id)));

export function formatConfidencePercent(confidence) {
  const pct = Math.round(Math.max(0, Math.min(1, Number(confidence || 0))) * 100);
  return `${pct}%`;
}

export function sanitizeCsvCell(text = "") {
  let clean = String(text || "").replace(/\r\n/g, " ").replace(/[\r\n]/g, " ");
  if (/^[=+\-@]/.test(clean)) clean = `'${clean}`;
  if (clean.includes(",") || clean.includes('"')) {
    return `"${clean.replace(/"/g, '""')}"`;
  }
  return clean;
}

export function resultsToCsv(questions = [], results = []) {
  const hasPartialImport = results.some((doc) => doc.truncated);
  const header = ["Document", ...questions.map((q) => q.prompt)];
  if (hasPartialImport) header.push("Source coverage");
  const rows = results.map((doc) => {
    const cells = questions.map((q) => {
      const ans = (doc.answers || []).find((a) => a.question_id === q.id);
      if (ans?.evidence) {
        const part = ans.total_parts > 1 && ans.part ? ` (part ${ans.part}/${ans.total_parts})` : "";
        const review = ans.unsure ? " [Review]" : "";
        return `${ans.answer} (${formatConfidencePercent(ans.confidence)})${review}${part} - ${ans.evidence}`;
      }
      if (ans) return `Unsure - ${ans.reason}`;
      if (doc.error) return `Error: ${doc.error}`;
      return "";
    });
    if (hasPartialImport) cells.push(doc.truncated ? "Partial import" : "");
    return [doc.document_name, ...cells].map(sanitizeCsvCell).join(",");
  });
  return [header.map(sanitizeCsvCell).join(","), ...rows].join("\n");
}

export function createDocumentCheckStudio({ invoke, getWorkspace, notice }) {
  const state = {
    documents: [], // { id, name, text, truncated? }
    questions: CHECK_STARTER_PACKS[0].questions.map((q) => ({ ...q, options: [...q.options] })),
    results: [],
    // The questions the results answer. They can differ from the ones on screen.
    checkedQuestions: [],
    outdated: false,
    pasting: false,
    pasteText: "",
    newQPrompt: "",
    newQKind: "yes_no",
    newQOptions: "",
    runId: null,
    progress: "",
    get busy() { return this.runId !== null; },
    stopping: false,
    importing: false,
    importErrors: [],
  };

  let mountedHost;

  async function addDocuments(loadDocuments) {
    if (state.busy || state.importing) {
      notice("Wait for the current check or import before adding files.");
      return;
    }
    if (state.documents.length >= 50) {
      notice("Remove a document before adding more files.");
      return;
    }
    state.importing = true;
    if (mountedHost?.isConnected) renderInto(mountedHost);
    try {
      const { documents, errors } = await loadDocuments();
      if (documents.length || errors.length) state.importErrors = errors;
      const added = documents.slice(0, 50 - state.documents.length);
      if (added.length) {
        state.documents.push(...added.map((doc) => ({
          id: doc.id || crypto.randomUUID(), name: doc.name, text: doc.image_only ? "" : doc.text, truncated: doc.truncated, image_only: doc.image_only,
        })));
        state.outdated = state.results.length > 0;
      }
    } catch (error) {
      notice(String(error));
    } finally {
      state.importing = false;
      if (mountedHost?.isConnected) renderInto(mountedHost);
    }
  }

  function renderInto(host) {
    if (!host) return;
    mountedHost = host;
    const total = state.results.length;
    const failedCount = state.results.filter((doc) => doc.error).length;
    const checkLabel = state.stopping ? "Stopping…" : state.progress || "Checking documents…";
    const resultStatus = failedCount
      ? (total === 1 ? "Couldn’t finish checking this document." : `Couldn’t finish checking ${failedCount} of ${total} documents.`)
      : `Checked ${total} document${total === 1 ? "" : "s"}.`;
    const restoreToolbarFocus = host.querySelector(".document-check-toolbar")?.contains(document.activeElement);
    host.innerHTML = `
      <div class="image-workspace document-check-workspace">
        <header class="document-check-toolbar" tabindex="-1">
          <h2>Check Documents</h2>
          <div class="row">
            ${state.busy ? `
              <span id="check-progress" class="muted" role="status">${escapeHtml(checkLabel)}</span>
              <button type="button" id="check-stop" class="btn" ${state.stopping ? "disabled" : ""}>Stop check</button>
            ` : `
              <button type="button" id="check-run" class="btn btn-primary" ${state.importing || !state.documents.length || !state.questions.length ? "disabled" : ""}>${state.documents.length ? `Check ${state.documents.length} document${state.documents.length === 1 ? "" : "s"}` : "Check documents"}</button>
            `}
          </div>
        </header>
        <section class="image-controls card">
          <p class="muted">Drop in bills, receipts, contracts, PDFs, or photos of letters. Ask the same questions about every file and review the answers alongside quotes from the files.</p>

          <label style="font-weight:600;color:var(--text)">1. Add files to check (${state.documents.length})</label>
          <div class="row" style="gap:8px;flex-wrap:wrap">
            <button type="button" id="check-pick-files" class="btn btn-sm" ${state.busy || state.importing || state.documents.length >= 50 ? "disabled" : ""}>Add PDFs, Word docs, or photos</button>
            <button type="button" id="check-toggle-paste" class="btn btn-sm btn-ghost" ${state.busy ? "disabled" : ""}>${state.pasting ? "Hide paste box" : "Paste text"}</button>
            ${state.documents.length ? `<button type="button" id="check-clear-docs" class="btn btn-sm btn-ghost" ${state.busy ? "disabled" : ""}>Clear all</button>` : ""}
          </div>
          ${state.importErrors.length ? `
            <div role="status" class="muted">
              <strong>Couldn’t import ${state.importErrors.length === 1 ? "this file" : "these files"}</strong>
              <ul>${state.importErrors.map((error) => `<li>${escapeHtml(error)}</li>`).join("")}</ul>
            </div>
          ` : ""}
          ${state.pasting ? `
            <div class="video-scene-card">
              <textarea id="check-paste-text" class="input" rows="4" placeholder="Paste the text of a bill, email, or contract here…">${escapeHtml(state.pasteText)}</textarea>
              <button type="button" id="check-add-paste" class="btn btn-sm" ${state.busy || state.documents.length >= 50 ? "disabled" : ""}>Add pasted text</button>
            </div>
          ` : ""}
          ${state.documents.length ? `<div class="video-scene-list">${state.documents.map((doc, idx) => `
            <div class="row" style="justify-content:space-between;align-items:center;padding:6px 10px;border:1px solid var(--border);border-radius:8px">
              <span style="font-size:calc(13px * var(--text-scale))">${escapeHtml(doc.name)} <span class="muted">${doc.image_only ? "· No text extracted" : `(${doc.text.trim().split(/\s+/).filter(Boolean).length} words)${doc.truncated ? " · Partial import" : ""}`}</span></span>
              <button type="button" class="btn btn-sm btn-ghost" data-remove-doc="${idx}" ${state.busy ? "disabled" : ""}>Remove</button>
            </div>`).join("")}</div>` : '<p class="muted">No files added yet.</p>'}

          <label style="font-weight:600;color:var(--text);margin-top:4px">2. What do you want to check? (${state.questions.length})</label>
          <div class="row" style="gap:6px;flex-wrap:wrap">
            <span class="muted" style="font-size:calc(12px * var(--text-scale))">Starter question packs:</span>
            ${CHECK_STARTER_PACKS.map((pack) => `<button type="button" class="btn btn-sm btn-ghost" data-pack="${pack.id}" ${state.busy ? "disabled" : ""}>${escapeHtml(pack.label)}</button>`).join("")}
          </div>
          <div class="video-scene-list">
            ${state.questions.map((q, idx) => `
              <div class="video-scene-card">
                <div class="row" style="justify-content:space-between;align-items:center">
                  <strong style="font-size:calc(13px * var(--text-scale))">${idx + 1}. ${escapeHtml(q.prompt)}</strong>
                  <button type="button" class="btn btn-sm btn-ghost" data-remove-q="${idx}" ${state.busy ? "disabled" : ""}>×</button>
                </div>
                <span class="muted" style="font-size:calc(12px * var(--text-scale))">${q.kind === "yes_no" ? "Answer: Yes or No" : q.kind === "choice" ? `Pick one: ${escapeHtml(q.options.join(", "))}` : `Rating: ${escapeHtml(q.options.join(" → "))}`}</span>
              </div>`).join("")}
          </div>

          <div class="video-scene-card">
            <strong style="font-size:calc(12px * var(--text-scale))">Add your own question</strong>
            <input id="check-new-prompt" class="input" value="${escapeHtml(state.newQPrompt)}" placeholder="e.g. Does this mention a late fee?" />
            <div class="image-options">
              <label>Answer type
                <select id="check-new-kind" class="input">
                  <option value="yes_no" ${state.newQKind === "yes_no" ? "selected" : ""}>Yes or No</option>
                  <option value="choice" ${state.newQKind === "choice" ? "selected" : ""}>Pick one category</option>
                  <option value="scale" ${state.newQKind === "scale" ? "selected" : ""}>Rating scale</option>
                </select>
              </label>
              ${state.newQKind !== "yes_no" ? `<label>Options (comma-separated)<input id="check-new-options" class="input" value="${escapeHtml(state.newQOptions)}" placeholder="Low, Medium, High" /></label>` : "<div></div>"}
            </div>
            <button type="button" id="check-add-q" class="btn btn-sm" ${state.busy || state.questions.length >= MAX_QUESTIONS || !state.newQPrompt.trim() ? "disabled" : ""}>+ Add question</button>
          </div>

        </section>

        <section class="image-results" aria-live="polite">
          <h2>Results</h2>
          ${state.results.length ? `
            <p class="muted">${resultStatus}</p>
            ${state.outdated ? '<p id="check-outdated" class="muted" role="status">You changed the files or questions after this check. These answers are from before the change.</p>' : ""}
            <div class="row" style="gap:8px;margin-bottom:12px;flex-wrap:wrap">
              <button type="button" id="check-copy-csv" class="btn btn-sm">Copy table for spreadsheets</button>
              ${getWorkspace() ? '<button type="button" id="check-save-csv" class="btn btn-sm btn-ghost">Save spreadsheet to folder</button>' : ""}
            </div>
            <div class="video-scene-list">
              ${state.results.map((doc) => `
                <article class="card" style="display:flex;flex-direction:column;gap:8px">
                  <strong>${escapeHtml(doc.document_name)}</strong>
                  ${doc.truncated ? '<p class="muted">Only part of this document was imported. Answers use the extracted text.</p>' : ""}
                  ${doc.error ? `<p class="muted">${escapeHtml(doc.error)}</p>` : ""}
                  ${(doc.answers || []).map((ans) => {
                    const q = state.checkedQuestions.find((item) => item.id === ans.question_id);
                    return `
                      <div style="border-top:1px solid var(--border);padding-top:8px">
                        <div class="row" style="justify-content:space-between;align-items:baseline;gap:8px">
                          <span class="muted" style="font-size:calc(12px * var(--text-scale))">${escapeHtml(q?.prompt || ans.question_id)}</span>
                          <span><strong>${escapeHtml(ans.answer)}</strong> ${ans.evidence ? `<span class="capability-badge" title="Model-reported confidence">${formatConfidencePercent(ans.confidence)}${ans.unsure ? " · Review" : ""}</span>` : ""}</span>
                        </div>
                        ${ans.evidence ? `
                          <p class="muted" style="margin:4px 0 0;font-size:calc(12px * var(--text-scale))">
                            Source${ans.part ? ` · Part ${ans.part} of ${ans.total_parts}` : ""} · “${escapeHtml(ans.evidence)}”
                          </p>` : ""}
                        ${ans.reason ? `<p class="muted" style="margin:4px 0 0;font-size:calc(12px * var(--text-scale))">${escapeHtml(ans.reason)}</p>` : ""}
                      </div>`;
                  }).join("")}
                </article>`).join("")}
            </div>
          ` : '<div class="image-empty"><p>Answers and source quotes appear here after a check.</p></div>'}
        </section>
      </div>`;

    if (restoreToolbarFocus) {
      const focusTarget = host.querySelector("#check-run:enabled, #check-stop:enabled")
        ?? host.querySelector(".document-check-toolbar");
      focusTarget.focus({ preventScroll: true });
    }

    const inputsChanged = () => {
      state.outdated = state.results.length > 0;
      renderInto(host);
    };

    host.querySelector("#check-pick-files").onclick = () =>
      addDocuments(() => invoke("pick_documents"));

    host.querySelector("#check-toggle-paste").onclick = () => {
      state.pasting = !state.pasting;
      renderInto(host);
    };

    const clearDocs = host.querySelector("#check-clear-docs");
    if (clearDocs) {
      clearDocs.onclick = () => {
        state.documents = [];
        state.importErrors = [];
        inputsChanged();
      };
    }

    const pasteBox = host.querySelector("#check-paste-text");
    if (pasteBox) pasteBox.oninput = (ev) => { state.pasteText = ev.target.value; };
    const addPaste = host.querySelector("#check-add-paste");
    if (addPaste) {
      addPaste.onclick = () => {
        const txt = state.pasteText.trim();
        if (!txt) return;
        const firstLine = txt.split("\n")[0].trim().slice(0, 40) || "Pasted note";
        state.documents.push({ id: crypto.randomUUID(), name: firstLine, text: txt });
        state.pasteText = "";
        state.pasting = false;
        inputsChanged();
      };
    }

    host.querySelectorAll("[data-remove-doc]").forEach((btn) => {
      btn.onclick = () => {
        state.documents.splice(Number(btn.dataset.removeDoc), 1);
        inputsChanged();
      };
    });

    host.querySelectorAll("[data-pack]").forEach((btn) => {
      btn.onclick = () => {
        const pack = CHECK_STARTER_PACKS.find((p) => p.id === btn.dataset.pack);
        if (!pack) return;
        // Questions somebody wrote stay; only the ready-made ones change.
        const own = state.questions.filter((q) => !STARTER_IDS.has(q.id));
        const room = MAX_QUESTIONS - own.length;
        if (room < pack.questions.length) notice(`There is room for ${MAX_QUESTIONS} questions. Remove some of your own to add all of these.`);
        state.questions = [...pack.questions.slice(0, room).map((q) => ({ ...q, options: [...q.options] })), ...own];
        inputsChanged();
      };
    });

    host.querySelectorAll("[data-remove-q]").forEach((btn) => {
      btn.onclick = () => {
        state.questions.splice(Number(btn.dataset.removeQ), 1);
        inputsChanged();
      };
    });

    const newPrompt = host.querySelector("#check-new-prompt");
    if (newPrompt) {
      newPrompt.oninput = (ev) => {
        state.newQPrompt = ev.target.value;
        const btn = host.querySelector("#check-add-q");
        if (btn) btn.disabled = state.busy || state.questions.length >= MAX_QUESTIONS || !state.newQPrompt.trim();
      };
    }
    const newKind = host.querySelector("#check-new-kind");
    if (newKind) {
      newKind.onchange = (ev) => {
        state.newQKind = ev.target.value;
        renderInto(host);
      };
    }
    const newOpts = host.querySelector("#check-new-options");
    if (newOpts) newOpts.oninput = (ev) => { state.newQOptions = ev.target.value; };

    host.querySelector("#check-add-q").onclick = () => {
      const prompt = state.newQPrompt.trim();
      if (!prompt) return;
      const options = state.newQKind === "yes_no"
        ? []
        : state.newQOptions.split(",").map((s) => s.trim()).filter(Boolean);
      if (state.newQKind !== "yes_no" && options.length < 2) {
        notice("Enter at least two comma-separated options.");
        return;
      }
      state.questions.push({ id: `q-${Date.now()}`, kind: state.newQKind, prompt, options });
      state.newQPrompt = "";
      state.newQOptions = "";
      inputsChanged();
    };

    host.querySelector("#check-run")?.addEventListener("click", async () => {
      const runId = crypto.randomUUID();
      state.runId = runId;
      const questions = [...state.questions];
      renderInto(host);
      try {
        const results = await invoke("run_document_check", {
          runId,
          documents: state.documents,
          questions,
        });
        if (results === null) {
          notice("Document check stopped.");
          return;
        }
        state.results = results;
        state.checkedQuestions = questions;
        state.outdated = false;
      } catch (err) {
        notice(String(err));
      } finally {
        state.runId = null;
        state.progress = "";
        state.stopping = false;
        renderInto(mountedHost);
      }
    });

    const stopBtn = host.querySelector("#check-stop");
    if (stopBtn) {
      stopBtn.onclick = async () => {
        const runId = state.runId;
        state.stopping = true;
        renderInto(host);
        try {
          if (await invoke("stop_document_check", { runId })) return;
        } catch (err) {
          notice(String(err));
        }
        if (state.runId === runId) {
          state.stopping = false;
          renderInto(mountedHost);
        }
      };
    }

    const copyBtn = host.querySelector("#check-copy-csv");
    if (copyBtn) {
      copyBtn.onclick = async () => {
        try {
          await navigator.clipboard.writeText(resultsToCsv(state.checkedQuestions, state.results));
          notice("Copied results as CSV.");
        } catch {
          notice("Could not access clipboard.");
        }
      };
    }

    const saveBtn = host.querySelector("#check-save-csv");
    if (saveBtn) {
      saveBtn.onclick = async () => {
        try {
          const savedPath = await invoke("export_document_check_csv", {
            workspacePath: getWorkspace(),
            questions: state.checkedQuestions,
            results: state.results,
          });
          notice(`Saved spreadsheet to ${savedPath}.`);
        } catch (err) {
          notice(String(err));
        }
      };
    }
  }

  return {
    renderInto,
    addDroppedDocuments: (paths) => addDocuments(() => invoke("import_documents_from_paths", { paths })),
    onProgress(progress) {
      if (!state.busy || state.stopping || progress.run_id !== state.runId) return;
      state.progress = `Document ${progress.document_index} of ${progress.document_total} · Question ${progress.question_index} of ${progress.question_total}`;
      const label = mountedHost?.querySelector("#check-progress");
      if (label) label.textContent = state.progress;
    },
  };
}
