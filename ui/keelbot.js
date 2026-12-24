import { escapeHtml, renderMarkdown } from "./markdown.js";

const MAX_RESULTS = 8;
const DAY = 24 * 60 * 60;
/** Monday first, as the engine counts: 1 to 7. */
const DAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
/** How often a job looks whether its folder changed. Looking does not use the AI. */
const LOOK_MINUTES = 5;

/** What a job may use when it reads accounts, and how to say it. */
const READS = {
  gmail: { accounts: ["gmail"], option: "Gmail, reading only", place: "Reads Gmail", what: "your mail" },
  github: { accounts: ["github"], option: "GitHub, reading only", place: "Reads GitHub", what: "your issues, pull requests and check results" },
  gmail_github: { accounts: ["gmail", "github"], option: "Gmail and GitHub, reading only", place: "Reads Gmail and GitHub", what: "your mail, issues, pull requests and check results" },
};
const TITLES = { gmail: "Gmail", github: "GitHub" };
const readsOf = (job) => Object.keys(READS).find((key) => job.accounts?.length && READS[key].accounts.length === job.accounts.length && READS[key].accounts.every((id) => job.accounts.includes(id)));

/** Ready-made jobs. The mail and GitHub ones need an account. */
export const JOB_IDEAS = [
  {
    title: "Morning news",
    summary: "The main stories from a news page you choose",
    job: { name: "Morning news", prompt: "Read https://yle.fi/news and tell me the three most important stories. One sentence each.", where: "web", when: "daily", time: "08:05" },
  },
  {
    title: "What is new in a folder",
    summary: "Reads new files and tells you what needs an answer",
    job: { name: "Folder check", prompt: "Look at the newest files in this folder. Tell me what each one is, and list anything with a deadline or that needs an answer.", where: "folder", when: "weekdays", time: "08:05" },
  },
  {
    title: "End-of-day summary",
    summary: "Turns your notes into a short report",
    job: { name: "Work summary", prompt: "Read the notes in this folder and write a short summary: what was done, what is open, and what comes next.", where: "folder", when: "weekdays", time: "16:00" },
  },
  {
    title: "Mail check",
    summary: "Who is waiting for an answer from you",
    job: { name: "Mail check", prompt: "Look at my unread mail from the last day. Read the ones that seem to need something from me. Tell me who needs an answer and by when. Leave out advertising.", where: "gmail", when: "weekdays", time: "08:05" },
  },
  {
    title: "GitHub check",
    summary: "What needs you in your pull requests and issues",
    job: { name: "GitHub check", prompt: "List my open pull requests, my open issues and the failed runs from the last 7 days. Tell me what needs me first, and why. Keep it short.", where: "github", when: "weekdays", time: "08:05" },
  },
];

/** "8:05", "08.05" or "8" become "08:05"; anything else is null. */
export function cleanTime(raw) {
  const match = String(raw || "").trim().match(/^(\d{1,2})(?:[:.](\d{2}))?$/);
  if (!match) return null;
  const hours = Number(match[1]);
  const minutes = Number(match[2] || 0);
  if (hours > 23 || minutes > 59) return null;
  return `${String(hours).padStart(2, "0")}:${String(minutes).padStart(2, "0")}`;
}

/** "Weekdays at 08:05", "Mon and Thu at 08:05", "Once at 08:05", "Every 3 hours". */
export function describeWhen(job) {
  if (!job.repeat) return job.daily_at ? `Once at ${job.daily_at}` : "Once";
  if (job.daily_at) {
    const names = (job.days || []).map((day) => DAYS[day - 1]);
    const chosen = names.length > 1 ? `${names.slice(0, -1).join(", ")} and ${names.at(-1)}` : names[0];
    return `${chosen || (job.weekdays_only ? "Weekdays" : "Every day")} at ${job.daily_at}`;
  }
  if (job.watch_path) return "When the folder changes";
  const minutes = job.interval_minutes;
  if (minutes % 60) return `Every ${minutes} minutes`;
  return minutes === 60 ? "Every hour" : `Every ${minutes / 60} hours`;
}

/** "today 08:05", "tomorrow 08:05", "Fri 25 Dec 08:05", on this computer's clock. */
export function clockLabel(epochSecs, nowSecs = Math.floor(Date.now() / 1000)) {
  const at = new Date(epochSecs * 1000);
  const midnight = (date) => Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()) / 1000;
  const days = Math.round((midnight(at) - midnight(new Date(nowSecs * 1000))) / DAY);
  const time = `${String(at.getHours()).padStart(2, "0")}:${String(at.getMinutes()).padStart(2, "0")}`;
  const names = { [-1]: "yesterday", 0: "today", 1: "tomorrow" };
  const day = names[days]
    ?? `${["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][at.getDay()]} ${at.getDate()} ${["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][at.getMonth()]}`;
  return `${day} ${time}`;
}

export const isRunning = (job) => job.runs?.[0]?.status === "running";
/** A job for one time that has had it. */
const isFinished = (job) => !job.repeat && !job.enabled && !!job.last_run_at && !job.retry_at;

/**
 * Finished runs from every job, newest first. "Nothing changed" is not a
 * result, and neither is a failure that Keelbot will try again by itself.
 */
export function latestResults(jobs) {
  return jobs
    .flatMap((job) => (job.runs || [])
      .filter((run, index) => ["done", "error", "interrupted"].includes(run.status) && !(index === 0 && job.retry_at))
      .map((run) => ({ ...run, job, at: run.finished_at || run.started_at })))
    .sort((a, b) => b.at - a.at)
    .slice(0, MAX_RESULTS);
}

/** One entry per job: its newest result, and the ones before it. */
export function resultsByJob(jobs) {
  return jobs
    .map((job) => latestResults([job]))
    .filter((runs) => runs.length)
    .map(([latest, ...earlier]) => ({ latest, earlier }))
    .sort((a, b) => b.latest.at - a.latest.at);
}

/** Jobs that cannot go on, or have drafts to look at. */
export function waitingJobs(jobs) {
  return jobs.filter((job) => job.pending_approvals?.length || (job.pending_edits && !isRunning(job)));
}

/** One line under Keelbot's name: the most pressing thing first. */
export function keelbotStatus(jobs) {
  const waiting = waitingJobs(jobs).length;
  if (waiting) return { tone: "attention", text: waiting === 1 ? "One job needs you" : `${waiting} jobs need you` };
  const running = jobs.filter(isRunning);
  if (running.length) return { tone: "busy", text: `Working on ${running[0].name}` };
  const nextAt = (job) => Math.min(job.enabled ? job.next_run_at : Infinity, job.retry_at || Infinity);
  const planned = jobs.filter((job) => nextAt(job) < Infinity);
  const next = planned.filter((job) => !job.watch_path || job.retry_at).sort((a, b) => nextAt(a) - nextAt(b))[0];
  if (next) return { tone: "ready", text: `Next: ${next.name}, ${clockLabel(nextAt(next))}` };
  if (planned.length) return { tone: "ready", text: planned.length === 1 ? `Watching a folder for ${planned[0].name}` : `Watching ${planned.length} folders` };
  if (!jobs.length) return { tone: "idle", text: "No jobs yet" };
  return { tone: "idle", text: jobs.some((job) => !isFinished(job)) ? "All jobs are paused" : "Nothing planned" };
}

/** What the user should know about how a run went, apart from its answer. */
export function runNotes(run, nowSecs) {
  const notes = [];
  if (run.late && run.due_at) {
    notes.push(`Planned for ${clockLabel(run.due_at, nowSecs)}. ${run.late === "asleep" ? "The computer was asleep then." : "Keel was not open then."}`);
  }
  if (run.attempts > 1) notes.push(run.status === "done" ? `Worked on try ${run.attempts}.` : `Tried ${run.attempts} times.`);
  if (run.unanswered) notes.push(`Nobody answered in time, so Keelbot went on without this: ${run.unanswered}`);
  return notes;
}

/** The form's answers as the engine wants them, or what is missing. */
export function jobInput(form) {
  const name = form.name.trim();
  const prompt = form.prompt.trim();
  if (!prompt) return { error: "Write what the job should do." };
  if (form.where === "folder" && !form.folder) return { error: "Choose the folder the job works in." };
  const watches = form.when === "change";
  if (watches && form.where !== "folder") return { error: "Choose when the job runs." };
  const timed = form.when !== "hours" && !watches;
  const daily_at = timed ? cleanTime(form.time) : null;
  if (timed && !daily_at) return { error: "Write the time like 08:05." };
  const days = form.when === "days" ? form.days || [] : [];
  if (form.when === "days" && !days.length) return { error: "Choose at least one day." };
  const hours = Number(form.hours);
  if (form.when === "hours" && !(Number.isInteger(hours) && hours >= 1 && hours <= 168)) {
    return { error: "Choose from 1 to 168 hours." };
  }
  return {
    input: {
      name: name || prompt.split(/\s+/).slice(0, 5).join(" ").slice(0, 60),
      prompt,
      app_preset: form.where === "folder" ? "general" : "chat",
      workspace_path: form.where === "folder" ? form.folder : null,
      allow_web: form.where === "web",
      accounts: READS[form.where]?.accounts || [],
      daily_at,
      weekdays_only: form.when === "weekdays",
      days,
      interval_minutes: watches ? LOOK_MINUTES : form.when === "hours" ? hours * 60 : 1440,
      repeat: form.when !== "once",
      watch_path: watches ? form.folder : null,
      watch_from_now: watches,
    },
  };
}

/** The other way round, for changing a job. */
export function formFromJob(job) {
  return {
    name: job.name,
    prompt: job.prompt,
    where: readsOf(job) || (job.workspace_path ? "folder" : job.allow_web ? "web" : "none"),
    folder: job.workspace_path || "",
    when: !job.repeat ? "once"
      : job.daily_at ? (job.days?.length ? "days" : job.weekdays_only ? "weekdays" : "daily")
        : job.watch_path && job.workspace_path ? "change" : "hours",
    time: job.daily_at || "08:05",
    days: job.days || [],
    hours: Math.max(1, Math.round(job.interval_minutes / 60)),
  };
}

const EMPTY_FORM = { name: "", prompt: "", where: "none", folder: "", when: "daily", time: "08:05", days: [], hours: 1 };

function folderName(path) {
  return String(path || "").split(/[\\/]/).filter(Boolean).pop() || path;
}

const RUN_TEXT = {
  error: "Did not finish",
  interrupted: "Cut off when Keel closed",
};

function resultHtml(run, open) {
  const failed = run.status !== "done";
  const body = failed
    ? `<p>${escapeHtml(run.error || `Keel was closed while the job was running. ${run.job.repeat ? "It runs again at its next time." : "Press Run now to start it again."}`)}</p>${run.summary ? renderMarkdown(run.summary) : ""}`
    : renderMarkdown(run.summary || "The job finished without writing anything.");
  return `
    <details class="keelbot-result ${failed ? "failed" : ""}" data-run="${escapeHtml(run.id)}" ${open ? "open" : ""}>
      <summary><strong>${escapeHtml(run.job.name)}</strong><span class="muted">${failed ? `${RUN_TEXT[run.status]} · ` : ""}${escapeHtml(clockLabel(run.at))}</span></summary>
      <div class="keelbot-result-body markdown-body">${body}</div>
      ${runNotes(run).map((note) => `<p class="muted keelbot-run-note">${renderInline(note)}</p>`).join("")}
      ${run.thread_id ? `<button type="button" class="btn btn-sm" data-open-thread="${escapeHtml(run.thread_id)}">Open the chat</button>` : ""}
    </details>`;
}

function jobResultsHtml({ latest, earlier }, isFirst, opened) {
  const id = `earlier-${latest.job.id}`;
  const failed = earlier.filter((run) => run.status !== "done").length;
  const label = `${earlier.length} earlier ${earlier.length === 1 ? "run" : "runs"}${failed ? ` · ${failed} did not finish` : ""}`;
  return `${resultHtml(latest, opened.get(latest.id) ?? isFirst)}${earlier.length ? `
    <details class="keelbot-earlier" data-run="${escapeHtml(id)}" ${opened.get(id) ? "open" : ""}>
      <summary>${label}</summary>
      ${earlier.map((run) => resultHtml(run, opened.get(run.id) ?? false)).join("")}
    </details>` : ""}`;
}

function waitingHtml(job) {
  const thread = escapeHtml(job.last_thread_id || "");
  const approvals = (job.pending_approvals || []).map((item) => `
    <div class="keelbot-waiting">
      <div class="grow"><strong>${escapeHtml(job.name)}</strong><p>${renderInline(item.summary)}</p></div>
      <div class="row home-actions">
        <button type="button" class="btn btn-sm btn-primary" data-approve="${escapeHtml(item.id)}" data-thread="${thread}" data-decision="allow_once">Allow once</button>
        <button type="button" class="btn btn-sm" data-approve="${escapeHtml(item.id)}" data-thread="${thread}" data-decision="deny">Don’t allow</button>
      </div>
    </div>`).join("");
  const count = job.pending_edits;
  const drafts = count && !isRunning(job) ? `
    <div class="keelbot-waiting">
      <div class="grow"><strong>${escapeHtml(job.name)}</strong><p>${count === 1 ? "Made one draft. Nothing is saved until you approve it." : `Made ${count} drafts. Nothing is saved until you approve them.`}</p></div>
      <button type="button" class="btn btn-sm btn-primary" data-open-thread="${thread}">Review</button>
    </div>` : "";
  return approvals + drafts;
}

const renderInline = (text) => escapeHtml(String(text || "")).replace(/`([^`]+)`/g, "<code>$1</code>");

function jobHtml(job) {
  const id = escapeHtml(job.id);
  const running = isRunning(job);
  const place = READS[readsOf(job)]?.place || (job.workspace_path ? folderName(job.workspace_path) : job.allow_web ? "Uses the web" : "No files");
  const finished = isFinished(job);
  const next = running ? "Running now"
    : job.retry_at ? `Did not work. Trying again ${clockLabel(job.retry_at)}`
      : finished ? "Finished"
        : !job.enabled ? "Paused"
          : job.watch_path ? "Watching" : `Next ${clockLabel(job.next_run_at)}`;
  // A one-time job is already switched off while it runs or tries again.
  const on = job.enabled || !!job.retry_at;
  const pause = finished || (running && !job.repeat) ? ""
    : `<button type="button" class="btn btn-sm btn-ghost" data-job-pause="${id}" data-enabled="${!on}">${!on ? "Resume" : job.repeat || job.enabled ? "Pause" : "Stop trying"}</button>`;
  return `
    <li class="home-run ${on || running ? "" : "keelbot-paused"}">
      <div class="grow"><strong>${escapeHtml(job.name)}</strong><p class="muted">${escapeHtml([describeWhen(job), place, next].join(" · "))}</p></div>
      <div class="row home-actions">
        ${running
          ? `<button type="button" class="btn btn-sm" data-job-stop="${id}">Stop</button>`
          : `<button type="button" class="btn btn-sm" data-job-run="${id}">Run now</button>`}
        ${pause}
        <button type="button" class="btn btn-sm btn-ghost" data-job-edit="${id}">Change</button>
        <button type="button" class="btn btn-sm btn-ghost" data-job-delete="${id}">Delete</button>
      </div>
    </li>`;
}

function formHtml(form, editing, connected) {
  const reads = READS[form.where];
  const missing = reads?.accounts.find((id) => !connected.includes(id));
  const option = (value, label, current) => `<option value="${value}" ${value === current ? "selected" : ""}>${label}</option>`;
  return `
    <form class="keelbot-form" id="keelbot-form">
      <h2>${editing ? "Change job" : "New job"}</h2>
      <label>What should Keelbot do?
        <textarea class="input" name="prompt" rows="3" placeholder="Read the new files in this folder and tell me what needs an answer.">${escapeHtml(form.prompt)}</textarea></label>
      <label>Name
        <input class="input" name="name" maxlength="60" placeholder="Folder check" value="${escapeHtml(form.name)}" /></label>
      <div class="keelbot-form-row">
        <label>When
          <select class="input" name="when">${option("daily", "Every day", form.when)}${option("weekdays", "Weekdays", form.when)}${option("days", "On chosen days", form.when)}${option("once", "Once", form.when)}${option("hours", "Every few hours", form.when)}${form.where === "folder" ? option("change", "When the folder changes", form.when) : ""}</select></label>
        ${form.when === "hours"
          ? `<label>Hours between runs<input class="input" name="hours" type="number" min="1" max="168" value="${escapeHtml(String(form.hours))}" /></label>`
          : form.when === "change" ? "" : `<label>Time<input class="input" name="time" inputmode="numeric" placeholder="08:05" value="${escapeHtml(form.time)}" /></label>`}
        <label>Can use
          <select class="input" name="where">${option("folder", "One folder", form.where)}${option("web", "The web, without asking", form.where)}${Object.entries(READS).map(([key, item]) => option(key, item.option, form.where)).join("")}${option("none", "Nothing else", form.where)}</select></label>
      </div>
      ${form.when === "days" ? `<fieldset class="keelbot-days"><legend>Days</legend>${DAYS.map((day, index) => `<label><input type="checkbox" name="days" value="${index + 1}" ${form.days.includes(index + 1) ? "checked" : ""} />${day}</label>`).join("")}</fieldset>` : ""}
      ${form.when === "once" ? '<p class="muted">Runs the next time the clock shows this time, then stops.</p>' : ""}
      ${form.when === "change" ? `<p class="muted">Keelbot looks every ${LOOK_MINUTES} minutes and starts only when a file was added, changed or removed. Looking does not use the AI. Files it made itself do not count.</p>` : ""}
      ${form.where === "folder" ? `
        <div class="row home-actions">
          <button type="button" class="btn btn-sm" id="keelbot-folder">${form.folder ? "Change folder" : "Choose folder"}</button>
          <span class="muted">${form.folder ? escapeHtml(form.folder) : "No folder chosen"}</span>
        </div>
        <p class="muted">Keelbot reads the files here. New or changed files wait as drafts until you approve them.</p>` : ""}
      ${form.where === "web" ? '<p class="muted">Keelbot searches and reads public pages for this job without asking. The Connectors page shows which company gets the searches. Keelbot cannot see your files or your saved personal details.</p>' : ""}
      ${reads ? `
        <p class="muted">Keelbot can read ${reads.what}. It cannot change or send anything. Because strangers can write there too, this job and its chat get no web, files or other tools, and links are left out of the answer.</p>
        ${missing ? `<div class="row home-actions"><span class="grow">${TITLES[missing]} is not connected yet.</span><button type="button" class="btn btn-sm" id="keelbot-connect">Connect ${TITLES[missing]}</button></div>` : ""}` : ""}
      <p class="keelbot-form-error" role="alert"></p>
      <div class="row home-actions">
        <button type="submit" class="btn btn-primary">${editing ? "Save changes" : "Add job"}</button>
        <button type="button" class="btn btn-ghost" id="keelbot-form-cancel">Cancel</button>
      </div>
    </form>`;
}

/**
 * The Keelbot page, plus a quiet check that runs on every page so a finished
 * or waiting job can put a dot in the sidebar and send a notification.
 */
export function createKeelbot({ invoke, confirmAction, container, badge, openThread, notify, toast, inBackground, keepRunning, isShown, onFinished, openConnectors }) {
  let jobs = [];
  let form = null;
  let editingId = null;
  let drawn = "";
  let known = null;
  let connected = [];
  const opened = new Map();
  const seenKey = "keel_keelbot_seen";
  const seenAt = () => { try { return Number(localStorage.getItem(seenKey)) || 0; } catch { return 0; } };

  function readForm() {
    const node = container.querySelector("#keelbot-form");
    if (!node || !form) return;
    const data = new FormData(node);
    for (const [key, value] of data) if (key !== "days") form[key] = value;
    if (node.querySelector("[name=days]")) form.days = data.getAll("days").map(Number);
    if (form.when === "change" && form.where !== "folder") form.when = "daily";
  }

  function markSeen() {
    const newest = latestResults(jobs)[0]?.at || 0;
    try { if (newest > seenAt()) localStorage.setItem(seenKey, String(newest)); } catch { /* Private storage off. */ }
  }

  function updateBadge() {
    const unread = (latestResults(jobs)[0]?.at || 0) > seenAt();
    badge.classList.toggle("hidden", !(waitingJobs(jobs).length || unread));
  }

  function announce() {
    const now = new Map();
    for (const run of latestResults(jobs)) now.set(run.id, { title: run.job.name, body: run.status === "done" ? run.summary || "Finished." : `Did not finish. ${run.error || ""}` });
    for (const job of jobs) for (const item of job.pending_approvals || []) now.set(item.id, { title: `${job.name} needs you`, body: item.summary });
    if (known && !document.hasFocus()) {
      for (const [id, message] of now) {
        if (!known.has(id)) notify(message.title, message.body.replace(/[*_`#]/g, "").replace(/\s+/g, " ").trim().slice(0, 180));
      }
    }
    known = new Set(now.keys());
  }

  async function refresh() {
    const before = new Set(jobs.filter(isRunning).map((job) => job.runs[0].id));
    jobs = await invoke("list_host_schedules");
    for (const job of jobs) for (const run of job.runs || []) if (before.has(run.id) && run.status !== "running") onFinished(run.thread_id);
    announce();
    if (isShown()) { if (document.hasFocus()) markSeen(); draw(); }
    updateBadge();
  }

  async function act(work) {
    try { await work(); } catch (error) { toast(String(error)); }
    await refresh().catch(() => {});
  }

  async function checkAccounts() {
    const accounts = await invoke("list_accounts").catch(() => []);
    const now = accounts.filter((item) => item.name).map((item) => item.account);
    if (now.join() === connected.join()) return;
    connected = now;
    if (form) { readForm(); draw(true); }
  }

  function openForm(next, id = null) {
    form = { ...EMPTY_FORM, ...next };
    editingId = id;
    draw(true);
    container.querySelector("#keelbot-form")?.scrollIntoView({ block: "nearest" });
    container.querySelector("[name=prompt]")?.focus();
  }

  function draw(force = false) {
    const results = resultsByJob(jobs);
    const waiting = waitingJobs(jobs);
    // Times such as "tomorrow" change by themselves, so compare what is shown.
    const status = keelbotStatus(jobs);
    const live = `
      ${!inBackground() && jobs.length ? `<div class="keelbot-waiting keelbot-note"><p class="grow">Jobs run only while Keel is open. A missed job runs when you open it again.</p><button type="button" class="btn btn-sm" id="keelbot-background">Keep Keel running</button></div>` : ""}
      ${waiting.length ? `<section class="home-section"><h2>Needs you</h2>${waiting.map(waitingHtml).join("")}</section>` : ""}
      ${results.length ? `<section class="home-section"><h2>Latest</h2>${results.map((group, index) => jobResultsHtml(group, index === 0, opened)).join("")}</section>` : ""}
      ${jobs.length ? `<section class="home-section"><h2>Jobs</h2><ul>${jobs.map(jobHtml).join("")}</ul></section>` : ""}`;
    const ideas = !jobs.length && !form ? `
      <section class="home-section"><h2>Start with one of these</h2><div class="keelbot-ideas">
        ${JOB_IDEAS.map((idea, index) => `<button type="button" class="keelbot-idea" data-idea="${index}"><strong>${escapeHtml(idea.title)}</strong><span class="muted">${escapeHtml(idea.summary)}</span></button>`).join("")}
      </div></section>` : "";
    const next = JSON.stringify([status, live, ideas]);
    if (!force && next === drawn && container.childElementCount) return;
    readForm();
    const active = container.contains(document.activeElement) ? document.activeElement.name : null;
    const day = active === "days" ? `[value="${document.activeElement.value}"]` : "";
    const caret = active ? document.activeElement.selectionStart : null;
    drawn = next;
    container.innerHTML = `
      <div class="keelbot-head">
        <img src="./assets/keelbot.svg" alt="" width="72" height="78" />
        <div class="grow"><h1>Keelbot</h1><p class="keelbot-status ${status.tone}" role="status">${escapeHtml(status.text)}</p></div>
        <button type="button" class="btn btn-primary" id="keelbot-new">New job</button>
      </div>
      <p class="muted keelbot-intro">Give Keelbot a job and a time. It does the work with the AI on this computer and leaves the result here.</p>
      ${form ? formHtml(form, !!editingId, connected) : ""}${ideas}${live}`;
    bind();
    if (active) {
      const field = container.querySelector(`[name="${active}"]${day}`);
      field?.focus();
      try { if (caret !== null) field?.setSelectionRange(caret, caret); } catch { /* Not a text field. */ }
    }
  }

  function bind() {
    const on = (selector, handler) => container.querySelectorAll(selector).forEach((node) => { node.onclick = () => handler(node); });
    const find = (id) => jobs.find((job) => job.id === id);
    on("#keelbot-new", () => openForm({}));
    on("[data-idea]", (node) => openForm(JOB_IDEAS[Number(node.dataset.idea)].job));
    on("[data-open-thread]", (node) => act(() => openThread(node.dataset.openThread)));
    on("#keelbot-background", () => act(keepRunning));
    on("[data-job-run]", (node) => act(() => invoke("trigger_host_schedule", { id: node.dataset.jobRun })));
    on("[data-job-stop]", (node) => act(() => invoke("stop_host_schedule", { id: node.dataset.jobStop })));
    on("[data-job-pause]", (node) => act(() => invoke("set_host_schedule_enabled", { id: node.dataset.jobPause, enabled: node.dataset.enabled === "true" })));
    on("[data-job-edit]", (node) => openForm(formFromJob(find(node.dataset.jobEdit)), node.dataset.jobEdit));
    on("[data-job-delete]", (node) => {
      confirmAction("Delete this job?", `“${find(node.dataset.jobDelete)?.name}” will not run again. Its chat stays.`, "Delete job",
        () => act(() => invoke("delete_host_schedule", { id: node.dataset.jobDelete })));
    });
    on("[data-approve]", (node) => {
      node.disabled = true;
      act(() => invoke("respond_host_approval", { threadId: node.dataset.thread, approvalId: node.dataset.approve, decision: node.dataset.decision }));
    });
    container.querySelectorAll(".keelbot-result, .keelbot-earlier").forEach((node) => { node.ontoggle = () => opened.set(node.dataset.run, node.open); });

    const node = container.querySelector("#keelbot-form");
    if (!node) return;
    node.querySelectorAll("select").forEach((select) => { select.onchange = () => { readForm(); draw(true); }; });
    on("#keelbot-form-cancel", () => { form = null; editingId = null; draw(true); });
    on("#keelbot-connect", () => { readForm(); openConnectors(); });
    on("#keelbot-folder", async () => {
      const folder = await invoke("pick_workspace_folder", { currentPath: form.folder || null }).catch((error) => { toast(String(error)); return null; });
      if (folder && form) { readForm(); form.folder = folder; draw(true); }
    });
    node.onsubmit = async (event) => {
      event.preventDefault();
      readForm();
      const { input, error } = jobInput(form);
      const problem = node.querySelector(".keelbot-form-error");
      if (error) { problem.textContent = error; return; }
      const missing = input.accounts.find((id) => !connected.includes(id));
      if (missing) { problem.textContent = `Connect ${TITLES[missing]} first.`; return; }
      const button = node.querySelector("[type=submit]");
      button.disabled = true;
      try {
        await invoke("save_host_schedule", { id: editingId, input });
        form = null;
        editingId = null;
        await refresh();
        draw(true);
      } catch (failure) {
        problem.textContent = String(failure);
        button.disabled = false;
      }
    };
  }

  return {
    render() { markSeen(); draw(); checkAccounts(); return refresh(); },
    start() {
      const check = () => refresh().catch(() => {});
      check();
      let ticks = 0;
      // Often while the page is open, about every 20 seconds otherwise.
      setInterval(() => { ticks += 1; if (isShown() || ticks % 7 === 0) check(); }, 3000);
    },
  };
}
