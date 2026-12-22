import { mountHtmlPreview } from "./preview.js";
import { csvTable, escapeHtml, isStudyChoiceCorrect, parseStudyDeck, renderMarkdown } from "./markdown.js";
import { parseDiffLines } from "./state.js";

export function renderDiffHtml(diffText = "") {
  const lines = parseDiffLines(diffText);
  if (lines.length === 0) {
    return `<div class="viewer-empty">No diff hunks available.</div>`;
  }
  return `<div class="diff-lines">${lines
    .map((line) => `<div class="diff-line diff-${line.kind}">${escapeHtml(line.text || " ")}</div>`)
    .join("")}</div>`;
}

export function renderCodeView(container, fileName, content) {
  if (!fileName) {
    container.innerHTML = `<div class="viewer-empty">Select a workspace file above to inspect its source.</div>`;
    return;
  }
  const rows = (content || "").split("\n");
  const linesHtml = rows
    .map(
      (line, idx) =>
        `<div class="code-line"><span class="code-ln">${idx + 1}</span><span class="code-src">${escapeHtml(line || " ")}</span></div>`,
    )
    .join("");
  container.innerHTML = `<div class="viewer-scroll code-viewer">${linesHtml}</div>`;
}

export function renderDiffView(container, edit, { edits = [], onSelect, onApprove, onReject, onUndo } = {}) {
  if (!edit) {
    container.innerHTML = `<div class="viewer-empty">No staged edits in this session yet. Ask Keel to modify a file to review diffs here.</div>`;
    return;
  }
  const switcher =
    edits.length > 1
      ? `<select class="select-field" id="diff-pane-select" style="max-width:220px">${edits
          .map(
            (e) =>
              `<option value="${escapeHtml(e.id)}" ${e.id === edit.id ? "selected" : ""}>${escapeHtml(e.path)} (${escapeHtml(e.status)})</option>`,
          )
          .join("")}</select>`
      : "";
  const pendingActions =
    edit.status === "pending" && onApprove && onReject
      ? `<div class="row" style="margin-top:8px"><button id="diff-pane-reject" type="button" class="btn btn-ghost btn-sm">Reject</button><button id="diff-pane-approve" type="button" class="btn btn-primary btn-sm">Approve</button></div>`
      : edit.status === "applied" && edit.diff && onUndo
        ? `<div class="row" style="margin-top:8px"><span class="muted grow">Written to the workspace.</span><button id="diff-pane-undo" type="button" class="btn btn-ghost btn-sm">Undo</button></div>`
        : edit.status === "reverted"
          ? `<div class="row" style="margin-top:8px"><span class="muted">Undone · change reverted.</span></div>`
          : "";
  container.innerHTML = `
    <div class="viewer-scroll diff-pane-wrap">
      <div class="diff-pane-head">
        <span class="mono grow">${escapeHtml(edit.summary)}</span>
        ${switcher}
        <span class="inline-edit-counts">
          ${edit.added_lines ? `<span class="diff-plus">+${edit.added_lines}</span>` : ""}
          ${edit.removed_lines ? `<span class="diff-minus">-${edit.removed_lines}</span>` : ""}
        </span>
      </div>
      ${pendingActions}
      ${renderDiffHtml(edit.diff)}
    </div>
  `;
  container.querySelector("#diff-pane-select")?.addEventListener("change", (ev) => onSelect?.(ev.target.value));
  container.querySelector("#diff-pane-approve")?.addEventListener("click", (ev) => onApprove?.(edit.id, ev.target));
  container.querySelector("#diff-pane-reject")?.addEventListener("click", (ev) => onReject?.(edit.id, ev.target));
  container.querySelector("#diff-pane-undo")?.addEventListener("click", (ev) => onUndo?.(edit.id, ev.target));
}

const CODE_EXTENSIONS = new Set([
  "rs", "py", "js", "mjs", "cjs", "ts", "tsx", "jsx", "json", "toml",
  "yaml", "yml", "css", "scss", "sh", "bash", "zsh", "sql", "xml",
  "c", "cc", "cpp", "h", "hpp", "go", "java", "kt", "swift", "rb", "php",
]);

function injectPrintBridge(html) {
  const bridge =
    `<script>window.addEventListener("message",function(e){if(e.source===parent&&e.data&&e.data.keelPrint){window.print();}});</script>`;
  const idx = html.toLowerCase().lastIndexOf("</body>");
  if (idx >= 0) {
    return `${html.slice(0, idx)}${bridge}${html.slice(idx)}`;
  }
  return `${html}\n${bridge}`;
}

// The page tells us when one of its scripts crashes, because a dead button looks
// exactly like a working one. It must run before any script of the page itself.
function injectErrorReport(html) {
  const report =
    `<script>window.addEventListener("error",function(e){if(e.message)parent.postMessage({type:"keel:preview-error",message:String(e.message)},"*");});</script>`;
  const head = /<head(?:\s[^>]*)?>/i.exec(html) || /^\s*<!doctype[^>]*>/i.exec(html);
  const at = head ? head.index + head[0].length : 0;
  return `${html.slice(0, at)}${report}${html.slice(at)}`;
}

/** One short line: the page wrote this text, and it ends up in the message box. */
export function pageErrorPrompt(fileName, message) {
  const reason = String(message).replace(/\s+/g, " ").trim().slice(0, 160);
  // WebKit (Linux and macOS) hides the real reason from us, so name the usual one.
  const detail = !reason || /^script error\.?$/i.test(reason)
    ? "a script stops with an error. Often the script runs before the button or element it uses exists"
    : `a script stops with this error: "${reason}"`;
  return `Something in ${fileName} does not work. When the page opens, ${detail}. Read the file, find the cause and fix it.`;
}

function watchPageErrors(frame, onError) {
  const receive = (event) => {
    if (!frame.isConnected) return window.removeEventListener("message", receive);
    if (event.source !== frame.contentWindow || event.data?.type !== "keel:preview-error") return;
    window.removeEventListener("message", receive);
    onError(String(event.data.message));
  };
  window.addEventListener("message", receive);
}

export function renderViewer(container, fileName, content, { onExportHtml, onFixPage, draft = false } = {}) {
  if (!fileName) {
    container.innerHTML = `<div class="viewer-empty">No previewable file found in this workspace yet. Ask Keel to create one, or pick a file from the dropdown above.</div>`;
    return;
  }

  const lower = fileName.toLowerCase();
  const ext = lower.includes(".") ? lower.split(".").pop() : "";
  if (lower.endsWith(".html") || lower.endsWith(".htm")) {
    container.innerHTML = "";
    const bar = document.createElement("div");
    bar.className = "viewer-toolbar";
    bar.innerHTML = `<span class="mono grow">${escapeHtml(fileName)}</span>`;
    const downloadBtn = document.createElement("button");
    downloadBtn.className = "btn btn-ghost btn-sm";
    downloadBtn.type = "button";
    downloadBtn.textContent = "Export HTML";
    downloadBtn.addEventListener("click", async () => {
      if (onExportHtml) {
        await onExportHtml(fileName, content);
        return;
      }
      const blob = new Blob([content], { type: "text/html;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = fileName.split("/").pop() || "preview.html";
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    });
    const printBtn = document.createElement("button");
    printBtn.className = "btn btn-ghost btn-sm";
    printBtn.type = "button";
    printBtn.textContent = "Print / PDF";
    const frame = document.createElement("iframe");
    frame.className = "viewer-iframe";
    frame.setAttribute("sandbox", "allow-scripts allow-modals");
    printBtn.addEventListener("click", () => {
      try {
        frame.contentWindow?.postMessage({ keelPrint: true }, "*");
      } catch {
        // Fallback if iframe is not ready.
      }
    });
    bar.appendChild(downloadBtn);
    bar.appendChild(printBtn);
    if (!draft) container.appendChild(bar);
    container.appendChild(frame);
    if (onFixPage) {
      watchPageErrors(frame, (message) => {
        const notice = document.createElement("div");
        notice.className = "viewer-toolbar page-error-bar";
        notice.setAttribute("role", "status");
        notice.innerHTML = `<span class="grow">Part of this page does not work, such as a button.</span>
          <button type="button" class="btn btn-sm">Ask Keel to fix it</button>`;
        notice.title = message;
        notice.querySelector("button").onclick = () => onFixPage(pageErrorPrompt(fileName, message));
        frame.before(notice);
      });
    }
    mountHtmlPreview(frame, injectErrorReport(injectPrintBridge(content)));
    return;
  }

  if (CODE_EXTENSIONS.has(ext)) {
    renderCodeView(container, fileName, content);
    return;
  }

  if (lower.endsWith(".csv")) {
    const { title, headers, body } = csvTable(content);
    if (headers.length === 0) {
      container.innerHTML = `<div class="viewer-empty">CSV file is empty.</div>`;
      return;
    }
    const ths = headers.map((h) => `<th>${escapeHtml(h)}</th>`).join("");
    container.innerHTML = "";
    const toolbar = document.createElement("div");
    toolbar.className = "sheets-toolbar";
    const countSpan = document.createElement("span");
    const filterInput = document.createElement("input");
    filterInput.className = "input";
    filterInput.placeholder = "Filter rows…";
    filterInput.setAttribute("aria-label", "Filter CSV rows");
    toolbar.appendChild(countSpan);
    toolbar.appendChild(filterInput);
    const scrollWrap = document.createElement("div");
    scrollWrap.className = "viewer-scroll";
    const drawTable = (q = "") => {
      const needle = q.trim().toLowerCase();
      const visible = needle
        ? body.filter((row) => row.some((cell) => String(cell ?? "").toLowerCase().includes(needle)))
        : body;
      countSpan.textContent = needle
        ? `${visible.length} of ${body.length} rows · ${headers.length} column${headers.length === 1 ? "" : "s"}`
        : `${body.length} rows · ${headers.length} column${headers.length === 1 ? "" : "s"}`;
      const trs = visible
        .map(
          (row) =>
            `<tr>${headers.map((_, i) => `<td>${escapeHtml(row[i] ?? "")}</td>`).join("")}</tr>`,
        )
        .join("");
      scrollWrap.innerHTML = `<table class="csv-table">${title ? `<caption>${escapeHtml(title)}</caption>` : ""}<thead><tr>${ths}</tr></thead><tbody>${trs}</tbody></table>`;
    };
    filterInput.addEventListener("input", () => drawTable(filterInput.value));
    drawTable();
    container.appendChild(toolbar);
    container.appendChild(scrollWrap);
    return;
  }

  const deck = parseStudyDeck(content);
  if (lower.endsWith(".md") && deck.cards.length > 0) {
    const renderDeck = (subsetIndices = null) => {
      container.innerHTML = "";
      const wrap = document.createElement("div");
      wrap.className = "viewer-scroll study-deck";
      const visible = (subsetIndices || deck.cards.map((_, i) => i)).map((i) => ({ idx: i, card: deck.cards[i] }));
      const quizCards = visible.filter((entry) => entry.card.choices.length > 0);
      const results = new Map();
      const headRow = document.createElement("div");
      headRow.className = "study-header-row";
      const heading = document.createElement("h2");
      heading.textContent = subsetIndices ? `${deck.title} · Missed questions` : deck.title;
      heading.style.margin = "0";
      headRow.appendChild(heading);
      const scoreEl = document.createElement("span");
      scoreEl.className = "muted mono";
      const retryMissedBtn = document.createElement("button");
      retryMissedBtn.type = "button";
      retryMissedBtn.className = "btn btn-sm hidden";
      retryMissedBtn.textContent = "Retry missed";
      const updateScore = () => {
        if (!quizCards.length) return;
        const correctCount = [...results.values()].filter(Boolean).length;
        const missed = [...results.entries()].filter(([, ok]) => !ok).map(([id]) => id);
        scoreEl.textContent = `Score: ${correctCount} / ${quizCards.length}`;
        retryMissedBtn.classList.toggle("hidden", missed.length === 0);
        retryMissedBtn.onclick = () => renderDeck(missed);
      };
      if (quizCards.length) {
        updateScore();
        const resetBtn = document.createElement("button");
        resetBtn.type = "button";
        resetBtn.className = "btn btn-ghost btn-sm";
        resetBtn.textContent = subsetIndices ? "Show all" : "Reset quiz";
        resetBtn.addEventListener("click", () => renderDeck(null));
        const right = document.createElement("div");
        right.className = "row";
        right.appendChild(scoreEl);
        right.appendChild(retryMissedBtn);
        right.appendChild(resetBtn);
        headRow.appendChild(right);
      }
      wrap.appendChild(headRow);

      visible.forEach(({ idx, card }, displayIdx) => {
        const el = document.createElement("div");
        el.className = "study-card";
        const q = document.createElement("div");
        q.className = "study-question";
        q.textContent = `${displayIdx + 1}. ${card.question}`;
        el.appendChild(q);

        if (card.choices.length > 0) {
          const list = document.createElement("div");
          list.className = "study-choices";
          const feedback = document.createElement("div");
          feedback.className = "study-feedback";
          card.choices.forEach((choice, choiceIdx) => {
            const btn = document.createElement("button");
            btn.className = "btn btn-ghost btn-sm study-choice";
            btn.textContent = choice;
            btn.addEventListener("click", () => {
              const correct = isStudyChoiceCorrect(choice, choiceIdx, card.answer, card.choices);
              list.querySelectorAll(".study-choice").forEach((b) => b.classList.remove("selected-ok", "selected-warn"));
              btn.classList.add(correct ? "selected-ok" : "selected-warn");
              feedback.textContent = correct
                ? `Correct: ${choice}`
                : `Answer: ${card.answer}`;
              feedback.dataset.state = correct ? "ok" : "warn";
              results.set(idx, correct);
              updateScore();
            });
            list.appendChild(btn);
          });
          el.appendChild(list);
          el.appendChild(feedback);
        } else {
          const ans = document.createElement("div");
          ans.className = "study-answer hidden";
          ans.textContent = card.answer;
          const toggle = document.createElement("button");
          toggle.className = "btn btn-ghost btn-sm";
          toggle.textContent = "Reveal answer";
          toggle.addEventListener("click", () => {
            ans.classList.toggle("hidden");
            toggle.textContent = ans.classList.contains("hidden")
              ? "Reveal answer"
              : "Hide answer";
          });
          el.appendChild(toggle);
          el.appendChild(ans);
        }
        wrap.appendChild(el);
      });
      container.appendChild(wrap);
    };
    renderDeck(null);
    return;
  }

  container.innerHTML = `<div class="viewer-scroll markdown-body">${renderMarkdown(content)}</div>`;
}

// The sandboxed preview has no workspace URL. Embed referenced local images so generated
// and workspace assets work in Websites and Slides while preserving the iframe sandbox.
export async function inlineWorkspaceImages(html, fileName, readImage) {
  const doc = new DOMParser().parseFromString(html, "text/html");
  const directory = fileName.split("/").slice(0, -1);
  await Promise.all([...doc.querySelectorAll("img[src]")].map(async (image) => {
    const src = image.getAttribute("src");
    if (!src || !/\.(png|jpe?g|webp|gif|svg)$/i.test(src) || /^[a-z][a-z0-9+.-]*:|^[/\\]/i.test(src)) return;
    const parts = [...directory];
    for (const part of src.split("/")) {
      if (part === "..") { if (!parts.length) return; parts.pop(); }
      else if (part && part !== ".") parts.push(part);
    }
    try { image.setAttribute("src", await readImage(parts.join("/"))); }
    catch { /* Keep the original reference if an asset has moved or is unavailable. */ }
  }));
  return "<!doctype html>\n" + doc.documentElement.outerHTML;
}
