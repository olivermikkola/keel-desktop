import test from "node:test";
import assert from "node:assert/strict";

import { JOB_IDEAS, cleanTime, clockLabel, describeWhen, formFromJob, jobInput, keelbotStatus, latestResults, resultsByJob, waitingJobs } from "../keelbot.js";
import { GITHUB_KEY_PAGE, accountCardHtml } from "../accounts.js";

const local = (day, hour, minute = 0) => Math.floor(new Date(2026, 11, day, hour, minute).getTime() / 1000);
const NOW = local(23, 12);
const job = (extra = {}) => ({ id: "a", name: "Briefing", enabled: true, runs: [], pending_approvals: [], pending_edits: 0, next_run_at: NOW + 60, interval_minutes: 60, repeat: true, ...extra });

test("Times can be written the way people write them", () => {
  assert.equal(cleanTime("8.05"), "08:05");
  assert.equal(cleanTime(" 16:30 "), "16:30");
  assert.equal(cleanTime("7"), "07:00");
  for (const bad of ["", "24:00", "8:60", "soon", "8:5"]) assert.equal(cleanTime(bad), null, bad);
});

test("Clock labels follow the calendar day, not 24 hours", () => {
  assert.equal(clockLabel(local(23, 23, 59), NOW), "today 23:59");
  assert.equal(clockLabel(local(24, 0, 1), NOW), "tomorrow 00:01");
  assert.equal(clockLabel(local(22, 8, 5), NOW), "yesterday 08:05");
  assert.equal(clockLabel(local(28, 8, 5), NOW), "Mon 28 Dec 08:05");
});

test("Schedules read as a sentence", () => {
  assert.equal(describeWhen(job({ daily_at: "08:05" })), "Every day at 08:05");
  assert.equal(describeWhen(job({ daily_at: "08:05", weekdays_only: true })), "Weekdays at 08:05");
  assert.equal(describeWhen(job()), "Every hour");
  assert.equal(describeWhen(job({ interval_minutes: 180 })), "Every 3 hours");
  assert.equal(describeWhen(job({ interval_minutes: 45 })), "Every 45 minutes");
});

test("Results are newest first and leave out runs with nothing to show", () => {
  const jobs = [
    job({ runs: [{ id: "1", status: "running", started_at: NOW }, { id: "2", status: "done", finished_at: NOW - 50 }] }),
    job({ id: "b", runs: [{ id: "3", status: "error", finished_at: NOW - 10 }, { id: "4", status: "skipped_unchanged", finished_at: NOW }] }),
  ];
  assert.deepEqual(latestResults(jobs).map((run) => run.id), ["3", "2"]);
});

test("Runs of the same job share one entry, with the newest on top", () => {
  const news = job({ id: "news", runs: [{ id: "n3", status: "done", finished_at: NOW - 5 }, { id: "n2", status: "error", finished_at: NOW - 90 }, { id: "n1", status: "done", finished_at: NOW - 200 }] });
  const mail = job({ id: "mail", runs: [{ id: "m1", status: "done", finished_at: NOW - 20 }] });
  const groups = resultsByJob([mail, news, job({ id: "new", runs: [] })]);
  assert.deepEqual(groups.map((group) => [group.latest.id, group.earlier.map((run) => run.id)]), [["n3", ["n2", "n1"]], ["m1", []]]);
});

test("Keelbot says the most pressing thing first", () => {
  const asks = job({ pending_approvals: [{ id: "x" }], runs: [{ status: "running" }] });
  assert.equal(keelbotStatus([job(), asks]).text, "One job needs you");
  assert.equal(keelbotStatus([job({ runs: [{ status: "running" }] })]).text, "Working on Briefing");
  assert.equal(keelbotStatus([job({ enabled: false })]).text, "All jobs are paused");
  assert.equal(keelbotStatus([]).text, "No jobs yet");
  // Drafts can still change while the job is working.
  assert.equal(waitingJobs([job({ pending_edits: 1, runs: [{ status: "running" }] })]).length, 0);
  assert.equal(waitingJobs([job({ pending_edits: 1 })]).length, 1);
});

test("A job gets files or the web without asking, never both", () => {
  const base = { name: "", prompt: "Read the new files and tell me more", folder: "/work", when: "daily", time: "8:05", hours: 1 };
  const folder = jobInput({ ...base, where: "folder" }).input;
  assert.deepEqual([folder.app_preset, folder.workspace_path, folder.allow_web], ["general", "/work", false]);
  const web = jobInput({ ...base, where: "web" }).input;
  assert.deepEqual([web.app_preset, web.workspace_path, web.allow_web], ["chat", null, true]);
  assert.equal(folder.name, "Read the new files and");
  assert.ok(jobInput({ ...base, where: "folder", folder: "" }).error);
  assert.ok(jobInput({ ...base, where: "none", time: "later" }).error);
  assert.ok(jobInput({ ...base, where: "none", when: "hours", hours: "0" }).error);
});

test("A job that reads an account gets nothing else", () => {
  const form = { name: "", prompt: "What needs me?", folder: "/work", where: "github", when: "daily", time: "8:05", hours: 1 };
  for (const [where, accounts] of [["github", ["github"]], ["gmail", ["gmail"]], ["gmail_github", ["gmail", "github"]]]) {
    const { input } = jobInput({ ...form, where });
    assert.deepEqual([input.accounts, input.app_preset, input.workspace_path, input.allow_web], [accounts, "chat", null, false]);
    assert.equal(formFromJob(input).where, where);
  }
  for (const where of ["folder", "web", "none"]) assert.deepEqual(jobInput({ ...form, where }).input.accounts, []);
});

test("GitHub's key page opens with only reading chosen", () => {
  const asked = Object.fromEntries(new URL(GITHUB_KEY_PAGE).searchParams);
  assert.deepEqual([asked.issues, asked.pull_requests, asked.actions], ["read", "read", "read"]);
  assert.ok(!Object.values(asked).includes("write") && !("contents" in asked));
  assert.ok(accountCardHtml("github", "<b>me</b>").includes("&lt;b&gt;me"));
});

test("Changing a job starts from what it is now", () => {
  for (const idea of JOB_IDEAS) {
    const { input } = jobInput({ folder: "/work", hours: 1, ...idea.job });
    const again = jobInput(formFromJob(input)).input;
    assert.deepEqual(again, input, idea.title);
  }
});
