import { escapeHtml } from "./markdown.js";
import { modeForPreset } from "./modes.js";
import { formatRelativeTime } from "./state.js";

const MODE_LABELS = { chat: "Chat", work: "Work", code: "Code" };

const SEVEN_DAYS = 7 * 24 * 60 * 60;

/** A failed or stopped chat needs attention for 7 days after it last updated.
 *  Pending edits and streaming work need attention no matter how old. */
export function needsAttention(session, nowSecs = Math.floor(Date.now() / 1000)) {
  if (session.pending_edits || session.latest_reply_status === "streaming") return true;
  if (!["stopped", "failed"].includes(session.latest_reply_status)) return false;
  return nowSecs - session.updated_at < SEVEN_DAYS;
}

/** Split eligible sessions into "Needs attention" and "Recent work", both sorted by
 *  updated_at (newest first). A single shared `nowSecs` is used for every session so
 *  the age window is computed against the same clock (never the array index).
 *  The recent list is capped at 8. */
export function splitSessions(sessions, nowSecs = Math.floor(Date.now() / 1000)) {
  const byTime = (a, b) => b.updated_at - a.updated_at;
  const attention = sessions.filter((session) => needsAttention(session, nowSecs)).sort(byTime);
  const recent = sessions.filter((session) => !needsAttention(session, nowSecs)).sort(byTime).slice(0, 8);
  return { attention, recent };
}

/** Same grouping as the sidebar: every app preset other than Chat/Code is Work. */
export function modeLabel(preset) {
  return MODE_LABELS[modeForPreset(preset)];
}

/** "Code · 2 files to review · 5m ago": what it is, what it needs, when. */
export function homeRowSummary(session, nowSecs = Math.floor(Date.now() / 1000)) {
  const age = formatRelativeTime(session.updated_at, nowSecs);
  return [modeLabel(session.app_preset), replyLabel(session), age === "now" ? "just now" : `${age} ago`].join(" · ");
}

/** The button says what opening the row will let you do. */
export function homeOpenLabel(session) {
  if (session.pending_edits) return "Review files";
  if (["stopped", "failed"].includes(session.latest_reply_status)) return "Open to retry";
  return "Open";
}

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
  const nowSecs = Math.floor(Date.now() / 1000);
  const { attention, recent } = splitSessions(eligible, nowSecs);
  const rows = (items) => items.map((session) => `
    <li class="home-run">
      <div><strong>${title(session)}</strong><p class="muted">${escapeHtml(homeRowSummary(session))}</p></div>
      <button type="button" class="btn btn-sm" data-home-open="${escapeHtml(session.id)}" ${activeRun ? "disabled" : ""}>${homeOpenLabel(session)}</button>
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
