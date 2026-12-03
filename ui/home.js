import { escapeHtml } from "./markdown.js";

function replyLabel(session) {
  if (session.pending_edits) return session.pending_edits === 1 ? "1 file to review" : `${session.pending_edits} files to review`;
  if (session.latest_reply_status === "streaming") return "Working";
  if (session.latest_reply_status === "stopped") return "Stopped";
  if (session.latest_reply_status === "failed") return "Interrupted or failed";
  return "Finished";
}

export function renderHome(container, { sessions, activeRun, open, stop, apps, library }) {
  const title = (session) => escapeHtml(session.title || "New conversation");
  const eligible = sessions.filter((session) =>
    session.id !== activeRun?.id && (session.latest_reply_status || session.pending_edits),
  );
  const byTime = (a, b) => b.updated_at - a.updated_at;
  const needsAttention = (session) => session.pending_edits
    || ["stopped", "failed", "streaming"].includes(session.latest_reply_status);
  const attention = eligible.filter(needsAttention).sort(byTime);
  const recent = eligible.filter((session) => !needsAttention(session)).sort(byTime).slice(0, 8);
  const rows = (items) => items.map((session) => `
    <li class="home-run">
      <div><strong>${title(session)}</strong><p class="muted">${replyLabel(session)}</p></div>
      <button type="button" class="btn btn-sm" data-home-open="${escapeHtml(session.id)}" ${activeRun ? "disabled" : ""}>Open conversation</button>
    </li>`).join("");

  container.innerHTML = `
    <div class="hub-heading">
      <h1>Home</h1>
      <div class="row home-actions">
        <button type="button" class="btn btn-primary" id="home-apps" ${activeRun ? "disabled" : ""}>Make something</button>
        <button type="button" class="btn" id="home-library" ${activeRun ? "disabled" : ""}>Open Library</button>
      </div>
    </div>
    ${activeRun ? `<section class="home-section" aria-label="Current run">
      <h2>Current run</h2>
      <div class="home-run">
        <div><strong>${title(activeRun)}</strong><p role="status">${activeRun.needsApproval ? "Waiting for your approval" : "Working on this computer"}</p></div>
        <div class="row home-actions">
          <button type="button" class="btn btn-sm" data-home-open="${escapeHtml(activeRun.id)}">${activeRun.needsApproval ? "Review request" : "Open conversation"}</button>
          <button type="button" class="btn btn-sm btn-ghost" id="home-stop">Stop</button>
        </div>
      </div>
    </section>` : ""}
    ${attention.length ? `<section class="home-section"><h2>Needs attention</h2><ul>${rows(attention)}</ul></section>` : ""}
    ${recent.length ? `<section class="home-section"><h2>Recent work</h2><ul>${rows(recent)}</ul></section>` : ""}
    ${!activeRun && !eligible.length ? '<p class="muted">Your conversations and work in progress will appear here.</p>' : ""}
  `;

  container.querySelector("#home-apps").onclick = apps;
  container.querySelector("#home-library").onclick = library;
  container.querySelectorAll("[data-home-open]").forEach((button) => {
    button.onclick = () => open(button.dataset.homeOpen);
  });
  const stopButton = container.querySelector("#home-stop");
  if (stopButton) {
    stopButton.onclick = async () => {
      stopButton.disabled = true;
      stopButton.textContent = "Stopping…";
      try {
        await stop();
      } catch (error) {
        stopButton.disabled = false;
        stopButton.textContent = "Stop";
        throw error;
      }
    };
  }
}
