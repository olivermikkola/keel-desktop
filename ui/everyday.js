import { escapeHtml, renderMarkdown } from "./markdown.js";

export const LIBRARY_CATEGORIES = [
  { id: "all", label: "All" },
  { id: "docs", label: "Documents" },
  { id: "tables", label: "Spreadsheets" },
  { id: "pages", label: "Web pages & slides" },
  { id: "images", label: "Pictures" },
  { id: "videos", label: "Videos" },
];

export function libraryCategoryFor(item) {
  const kind = String(item?.kind || "").toLowerCase();
  if (["mp4", "mov", "webm", "mkv"].includes(kind)) return "videos";
  if (["png", "jpg", "jpeg", "webp", "gif", "svg"].includes(kind)) return "images";
  if (["html", "htm", "slides"].includes(kind)) return "pages";
  if (["csv", "tsv", "xlsx", "xlsm"].includes(kind)) return "tables";
  if (["md", "txt", "pdf", "docx"].includes(kind)) return "docs";
  return "other";
}

export function libraryBadgeLabel(item) {
  const kind = String(item?.kind || "").toLowerCase();
  const path = String(item?.path || "").toLowerCase();
  if (path.includes("photo-slides/") || kind === "slides") return "PHOTO SLIDES";
  if (["mp4", "mov", "webm", "mkv"].includes(kind)) return "VIDEO";
  if (["png", "jpg", "jpeg", "webp", "gif", "svg"].includes(kind)) return "PICTURE";
  if (["html", "htm"].includes(kind)) return "WEB PAGE";
  if (["csv", "tsv", "xlsx", "xlsm"].includes(kind)) return "SPREADSHEET";
  if (["md", "txt", "pdf", "docx"].includes(kind)) return "DOCUMENT";
  return kind ? kind.toUpperCase() : "FILE";
}

export function filterLibraryItems(items = [], { category = "all", query = "", projectId = null } = {}) {
  const needle = String(query || "").trim().toLowerCase();
  return (items || []).filter((item) => {
    if (projectId && item.project_id !== projectId) return false;
    if (category && category !== "all" && libraryCategoryFor(item) !== category) return false;
    if (!needle) return true;
    const haystack = `${item.name || ""} ${item.path || ""} ${item.kind || ""} ${libraryBadgeLabel(item)}`.toLowerCase();
    return haystack.includes(needle);
  });
}

/** File name for the card title; where it lives for the line under it. */
export function libraryItemParts(item) {
  const path = String(item?.path || "").replaceAll("\\", "/");
  const parts = path.split("/").filter(Boolean);
  const base = parts.pop();
  // Files arrive with their path as the name; videos and slides carry a real title.
  const titled = item?.name && item.name !== item.path;
  const fileName = titled ? item.name : (base || item?.name || "Untitled");
  const workspace = String(item?.workspace_path || "").replaceAll("\\", "/").split("/").filter(Boolean).pop() || "";
  const folder = [workspace, ...(item?.kind === "slides" ? [] : parts)].filter(Boolean).join(" › ");
  return { fileName, folder };
}

/** How many items each filter tab would show (same project scope as the grid). */
export function libraryCategoryCounts(items = [], projectId = null) {
  const counts = Object.fromEntries(LIBRARY_CATEGORIES.map((cat) => [cat.id, 0]));
  for (const item of filterLibraryItems(items, { projectId })) {
    counts.all += 1;
    const category = libraryCategoryFor(item);
    if (category in counts) counts[category] += 1;
  }
  return counts;
}

export function createEveryday(api) {
  let library = [];
  let searchVersion = 0;
  const { invoke, state, refresh, render, modal, closeModal, toast } = api;
  const safe = escapeHtml;

  async function editProject(id = null) {
    const project = id ? await invoke("get_project", { id }) : { id: crypto.randomUUID(), name: "", instructions: "", documents: [], workspace_path: null };
    const opened = JSON.stringify(project);
    let read = () => {};
    modal(id ? "Project settings" : "A space for something you’re working on", (body) => {
      const draw = () => {
        body.innerHTML = `<label for="project-name">Project name</label><input id="project-name" class="input" maxlength="80" placeholder="A book, a business, a course…" value="${safe(project.name)}"/><label for="project-instructions">What should Keel know about this project?</label><textarea id="project-instructions" class="input" rows="5" maxlength="6000" placeholder="Goals, audience, writing style, and anything to keep in mind.">${safe(project.instructions)}</textarea><label>Reference documents</label><p class="muted">Available to every conversation in this project. Long documents use selected excerpts.</p><div class="source-list">${project.documents.map((doc) => `<div class="source-row"><span>${safe(doc.name)}</span><button class="text-action" data-remove-source="${safe(doc.id)}" aria-label="Remove ${safe(doc.name)}">Remove</button></div>`).join("")}</div><button id="project-add-docs" class="btn btn-sm">Add documents</button><label>Working folder (optional)</label><div class="row"><span class="muted mono grow">${safe(project.workspace_path || "Choose a folder when you want Keel to work on files")}</span><button id="project-folder" class="btn btn-sm">Choose folder</button>${project.workspace_path ? '<button id="project-clear-folder" type="button" class="btn btn-ghost btn-sm">Clear</button>' : ""}</div><div class="row"><button id="project-save" class="btn btn-primary">Save project</button>${id ? '<button id="project-delete" class="btn btn-ghost">Remove project</button>' : ""}</div><p id="project-error" class="muted" role="status"></p>`;
        read = () => { project.name = body.querySelector("#project-name").value; project.instructions = body.querySelector("#project-instructions").value; };
        body.querySelector("#project-add-docs").onclick = async () => {
          read();
          try {
            const { documents, errors } = await invoke("pick_documents");
            project.documents.push(...documents);
            draw();
            if (errors.length) toast(errors.join(" · "));
          } catch (error) {
            toast(String(error));
          }
        };
        body.querySelectorAll("[data-remove-source]").forEach((button) => { button.onclick = () => { read(); project.documents = project.documents.filter((d) => d.id !== button.dataset.removeSource); draw(); }; });
        body.querySelector("#project-folder").onclick = async () => { read(); const folder = await invoke("pick_workspace_folder"); if (folder) project.workspace_path = folder; draw(); };
        body.querySelector("#project-clear-folder")?.addEventListener("click", () => { read(); project.workspace_path = null; draw(); });
        body.querySelector("#project-save").onclick = async () => {
          read(); try { await invoke("save_project", { project }); await refresh(); render(); closeModal(); if (!id) await api.selectProject(project.id); }
          catch (error) { body.querySelector("#project-error").textContent = String(error); }
        };
        body.querySelector("#project-delete")?.addEventListener("click", () => {
          read(); body.querySelector("#project-error").innerHTML = 'Remove this project? Its conversations and files will be kept. <button id="confirm-project-delete" class="text-action">Remove project</button>';
          body.querySelector("#confirm-project-delete").onclick = async () => {
            try { await invoke("delete_project", { id }); if (state().activeProjectId === id) state().activeProjectId = null; await refresh(); render(); closeModal(); }
            catch (error) { body.querySelector("#project-error").textContent = String(error); }
          };
        });
      };
      draw();
      return () => { read(); return JSON.stringify(project) !== opened; };
    });
  }

  function preferences(initial = null) {
    modal("What should Keel remember?", (body) => {
      body.innerHTML = `<p>Save preferences or facts you want available across conversations. You control this text. Keel saves a preference only when you edit it here or explicitly ask “Remember that …”.</p><label for="personal-context">Saved preferences</label><textarea id="personal-context" class="input" rows="9" maxlength="4000" placeholder="I prefer concise answers. I’m learning Finnish. My meals should be vegetarian…">${safe(initial ?? state().bootstrap.config.personal_context ?? "")}</textarea><p class="muted">Saved on this computer. Included in future conversations with your AI. Clear the text and save to forget it.</p><p id="memory-error" class="welcome-error" role="status"></p><button id="memory-save" class="btn btn-primary">Save preferences</button>`;
      body.querySelector("#memory-save").onclick = async () => {
        try {
          await invoke("save_personal_context", { text: body.querySelector("#personal-context").value });
          await refresh(); closeModal(); toast("Saved for future conversations.");
        } catch (error) {
          body.querySelector("#memory-error").textContent = String(error);
        }
      };
      return () => body.querySelector("#personal-context").value !== (state().bootstrap.config.personal_context ?? "");
    });
  }

  function threadSettings() {
    const thread = state().session; if (!thread || state().streaming) return;
    modal("Conversation", (body) => {
      body.innerHTML = `<label for="thread-title">Name</label><input id="thread-title" class="input" maxlength="120" value="${safe(thread.title)}"/><label for="thread-project">Project</label><select id="thread-project" class="input"><option value="">No project</option>${(state().bootstrap.projects || []).map((p) => `<option value="${safe(p.id)}" ${p.id === thread.project_id ? "selected" : ""}>${safe(p.name)}</option>`).join("")}</select><label class="row"><input id="thread-pinned" type="checkbox" ${thread.pinned ? "checked" : ""}/> Pin in recent conversations</label><p id="thread-error" class="welcome-error" role="status"></p><div class="row"><button id="thread-save" class="btn btn-primary">Save changes</button><button id="thread-export" class="btn">Export Markdown</button></div>`;
      body.querySelector("#thread-save").onclick = async () => {
        const title = body.querySelector("#thread-title").value.trim();
        if (!title) { body.querySelector("#thread-error").textContent = "Give this conversation a title."; return; }
        try {
          state().session = await invoke("update_thread", { id: thread.id, title, pinned: body.querySelector("#thread-pinned").checked, projectId: body.querySelector("#thread-project").value || null });
          state().activeProjectId = state().session.project_id; await refresh(); render(); closeModal();
        } catch (error) {
          body.querySelector("#thread-error").textContent = String(error);
        }
      };
      body.querySelector("#thread-export").onclick = async () => {
        try { const path = await invoke("export_thread", { id: thread.id }); if (path) toast(`Saved to ${path}`); }
        catch (error) { body.querySelector("#thread-error").textContent = String(error); }
      };
      const actions = body.querySelector("#thread-export").parentElement;
      const allowed = thread.allowed_tools_workspace === thread.workspace_path ? thread.allowed_tools || [] : [];
      if (allowed.length) {
        const row = document.createElement("div");
        row.className = "row";
        row.innerHTML = `<span class="muted grow">Runs without asking in this chat: <span class="mono">${safe(allowed.join(", "))}</span></span><button id="thread-ask-again" type="button" class="btn btn-sm">Ask again</button>`;
        actions.before(row);
        row.querySelector("#thread-ask-again").onclick = async () => {
          try {
            state().session = await invoke("clear_chat_allowances", { sessionId: thread.id });
            row.remove();
            toast("Keel will ask before running tools in this chat again.");
          } catch (error) {
            body.querySelector("#thread-error").textContent = String(error);
          }
        };
      }
      if (thread.app_preset === "code") {
        if (thread.keel_session_log) {
          const showJournal = document.createElement("button");
          showJournal.type = "button";
          showJournal.className = "btn";
          showJournal.textContent = "Show journal";
          showJournal.onclick = async () => {
            try {
              const path = await invoke("reveal_keel_session_log", { sessionId: thread.id });
              try { await navigator.clipboard.writeText(path); toast(`Opened folder. Path copied: ${path}`); }
              catch { toast(`Opened journal folder for ${path}`); }
            } catch (error) {
              body.querySelector("#thread-error").textContent = String(error);
            }
          };
          const exportJournal = document.createElement("button");
          exportJournal.type = "button";
          exportJournal.className = "btn";
          exportJournal.textContent = "Export journal";
          exportJournal.onclick = async () => {
            try {
              const path = await invoke("export_keel_session_log", { sessionId: thread.id });
              toast(`The terminal can continue this thread: keel tui, or keel run --resume ${path}`);
            } catch (error) {
              body.querySelector("#thread-error").textContent = String(error);
            }
          };
          actions.append(showJournal, exportJournal);
        } else {
          const hint = document.createElement("p");
          hint.className = "muted";
          hint.textContent = "Code threads keep a Keel journal in ~/.keel/sessions, so keel tui in a terminal can continue them.";
          actions.after(hint);
        }
      }
      const runtime = state().bootstrap.runtime;
      if (thread.keel_session_log && thread.workspace_path && runtime.active_model_id) {
        let endpoint;
        try { endpoint = new URL(runtime.base_url); } catch { /* skip terminal command */ endpoint = null; }
        if (endpoint && !endpoint.username && !endpoint.password && !endpoint.search && !endpoint.hash) {
          const quote = (text) => `'${String(text).replaceAll("'", "'\\''")}'`;
          const command = `keel run --safety-mode safe --root ${quote(thread.workspace_path)} --resume ${quote(thread.keel_session_log)} --base-url ${quote(runtime.base_url)} --model ${quote(runtime.active_model_id)}`;
          const terminal = document.createElement("button");
          terminal.type = "button";
          terminal.className = "btn";
          terminal.textContent = "Copy terminal command";
          terminal.onclick = async () => {
            try {
              await navigator.clipboard.writeText(command);
              toast("Copied. Run this command in your terminal to continue the same Keel session.");
            } catch {
              toast("Could not access clipboard.");
            }
          };
          actions.append(terminal);
        }
      }
    });
  }

  async function search(query) {
    const version = ++searchVersion;
    if (!String(query || "").trim()) {
      state().searchResults = null;
      api.renderSidebar();
      return;
    }
    const results = await invoke("search_threads", { query, projectId: state().activeProjectId });
    if (version !== searchVersion) return;
    state().searchResults = results; api.renderSidebar();
  }

  function previewSource(doc) {
    modal(doc.name, (body) => {
      const preview =
        typeof doc.image_data_url === "string" && doc.image_data_url.startsWith("data:image/")
          ? `<img class="generated-image" alt="${safe(doc.name)}" src="${safe(doc.image_data_url)}" style="margin-bottom:10px" />`
          : "";
      body.innerHTML = `${preview}<p class="muted">${doc.text.length.toLocaleString()} characters extracted${doc.truncated ? " · Import limit reached; this is a partial document" : ""}. The assistant selects excerpts when the document is larger than its context window.</p><pre class="document-text">${safe(doc.text)}</pre>`;
    });
  }

  function chooseConversationContext(attach) {
    const { activeProjectId, session } = state();
    modal("Use a past conversation", (body) => {
      body.innerHTML = `
        <label for="context-search">Search conversations</label>
        <input id="context-search" class="input" type="search" placeholder="Search titles and messages">
        ${activeProjectId ? '<label class="row"><input type="checkbox" id="context-all-projects"> Search all projects</label>' : ""}
        <div id="context-results"></div>
        <div id="context-preview"></div>`;
      const input = body.querySelector("#context-search");
      const allProjects = body.querySelector("#context-all-projects");
      const results = body.querySelector("#context-results");
      const preview = body.querySelector("#context-preview");
      let generation = 0;
      let selection = 0;
      let debounce;

      async function searchContext() {
        const version = ++generation;
        ++selection;
        preview.replaceChildren();
        results.textContent = "Searching…";
        try {
          const threads = await invoke("search_threads", {
            query: input.value,
            projectId: allProjects?.checked ? null : activeProjectId,
          });
          if (version !== generation) return;
          const matches = threads.filter((thread) => thread.id !== session.id && thread.message_count).slice(0, 20);
          results.innerHTML = matches.map((thread, index) => `
            <button type="button" class="btn btn-ghost" data-context-thread="${index}">${safe(thread.title)}</button>`
          ).join("") || '<p class="muted">No matching conversations.</p>';
          results.querySelectorAll("[data-context-thread]").forEach((button) => {
            button.onclick = async () => {
              const selected = ++selection;
              preview.textContent = "Loading excerpt…";
              try {
                const { id } = matches[Number(button.dataset.contextThread)];
                const source = await invoke("read_conversation_context", { id });
                if (selected !== selection) return;
                preview.innerHTML = `
                  <h3>${safe(source.name)}</h3>
                  ${source.truncated ? '<p class="muted">This excerpt contains the most recent messages.</p>' : ""}
                  <pre class="source-preview">${safe(source.text)}</pre>
                  <button type="button" class="btn btn-primary" id="attach-context">Attach excerpt</button>`;
                preview.querySelector("#attach-context").onclick = () => { if (attach(source)) closeModal(); };
              } catch (error) {
                if (selected === selection) preview.textContent = String(error);
              }
            };
          });
        } catch (error) {
          if (version === generation) results.textContent = String(error);
        }
      }

      input.oninput = () => {
        ++generation;
        ++selection;
        results.replaceChildren();
        preview.replaceChildren();
        clearTimeout(debounce);
        debounce = setTimeout(searchContext, 180);
      };
      if (allProjects) allProjects.onchange = searchContext;
      searchContext();
    });
  }

  async function renderLibrary(container) {
    library = await invoke("list_library");
    let activeCategory = "all";
    const draw = (query = "") => {
      const filtered = filterLibraryItems(library, {
        category: activeCategory,
        query,
        projectId: state().activeProjectId,
      });
      const counts = libraryCategoryCounts(library, state().activeProjectId);
      const searching = !!String(query).trim() || activeCategory !== "all";
      const empty = counts.all === 0
        ? '<div class="image-empty"><p>Nothing here yet.</p><p class="muted">Create a document in Work, or make pictures, videos, and slides in Apps.</p></div>'
        : `<div class="image-empty"><p>No matches${String(query).trim() ? ` for “${safe(String(query).trim())}”` : " in this filter"}.</p><button type="button" class="btn btn-sm" id="library-clear">Show everything</button></div>`;
      container.innerHTML = `<div class="hub-heading"><span class="eyebrow">LIBRARY</span><h1>Everything you made, in one place.</h1><p>Documents, spreadsheets, web pages, pictures, and short videos saved in your folders.</p></div>
      <div class="row library-tabs" role="tablist" aria-label="Filter library">${LIBRARY_CATEGORIES.map((cat) => `<button type="button" role="tab" aria-selected="${cat.id === activeCategory}" class="btn btn-sm ${cat.id === activeCategory ? "btn-primary" : "btn-ghost"} ${counts[cat.id] ? "" : "library-tab-empty"}" data-library-cat="${cat.id}">${safe(cat.label)} <span class="library-count">${counts[cat.id]}</span></button>`).join("")}</div>
      <input id="library-search" class="input" placeholder="Search your documents, pictures, videos, or files…" aria-label="Search library" value="${safe(query)}"/>
      <div class="library-grid">${filtered.map((item, index) => {
        const isVideo = libraryCategoryFor(item) === "videos";
        const missing = item.available === false;
        const { fileName, folder } = libraryItemParts(item);
        return `<article class="library-card${missing ? " library-card-missing" : ""}" data-library-index="${index}">
          <span class="capability-badge">${safe(libraryBadgeLabel(item))}</span>
          <strong title="${safe(item.path || item.name)}">${safe(fileName)}</strong>
          <span class="muted library-where" title="${safe(`${item.workspace_path || ""}/${item.path || ""}`)}">${safe(folder)}</span>
          ${missing ? '<span class="library-missing">File moved or missing</span>' : ""}
          ${item.conversation_id ? `<button type="button" class="library-origin" data-library-conversation>From “${safe(item.conversation_title || "a conversation")}”</button>` : ""}
          <div class="row library-card-actions">
            ${missing ? "" : `<button class="btn btn-sm" data-library-open>${isVideo ? "Play video" : "Open"}</button>`}
            <button class="btn btn-sm btn-ghost" data-library-reveal>${missing ? "Open folder" : "Show file"}</button>
          </div>
        </article>`;
      }).join("") || (searching || counts.all === 0 ? empty : "")}</div>`;
      const clear = container.querySelector("#library-clear");
      if (clear) clear.onclick = () => { activeCategory = "all"; draw(""); };
      container.querySelectorAll("[data-library-cat]").forEach((btn) => {
        btn.onclick = () => { activeCategory = btn.dataset.libraryCat; draw(query); };
      });
      container.querySelector("#library-search").oninput = (event) => {
        const position = event.target.selectionStart;
        draw(event.target.value);
        const input = container.querySelector("#library-search");
        input.focus();
        input.setSelectionRange(position, position);
      };
      container.querySelectorAll("[data-library-index]").forEach((card) => {
        const item = filtered[Number(card.dataset.libraryIndex)];
        card.querySelector("[data-library-reveal]").onclick = () => {
          invoke("reveal_library_file", { workspacePath: item.workspace_path, relPath: item.path })
            .catch((error) => toast(String(error)));
        };
        const conversation = card.querySelector("[data-library-conversation]");
        if (conversation) conversation.onclick = () => api.openConversation(item.conversation_id)
          .catch((error) => toast(String(error)));
        const button = card.querySelector("[data-library-open]");
        if (!button) return;
        button.onclick = () => {
          if (libraryCategoryFor(item) === "videos") {
            modal(item.name, (body) => {
              body.innerHTML = `<video id="lib-video-player" class="generated-image" controls playsinline style="max-height:460px;background:#000"></video><p class="muted mono">${safe(item.workspace_path)}/${safe(item.path)}</p><div class="row" style="gap:8px"><button id="lib-copy-path" class="btn btn-sm">Copy file path</button></div>`;
              body.querySelector("#lib-copy-path").onclick = async () => {
                try { await navigator.clipboard.writeText(item.path); toast("Copied file path."); }
                catch { toast(item.path); }
              };
              invoke("read_workspace_video", { workspacePath: item.workspace_path, relPath: item.path })
                .then((src) => { const el = body.querySelector("#lib-video-player"); if (el) el.src = src; })
                .catch((err) => toast(String(err)));
            });
            return;
          }
          api.openArtifact(item).catch((error) => toast(String(error)));
        };
      });
    };
    draw();
  }

  return { editProject, preferences, threadSettings, search, previewSource, chooseConversationContext, renderLibrary };
}
