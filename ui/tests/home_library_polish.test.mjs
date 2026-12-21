import test from "node:test";
import assert from "node:assert/strict";

import { homeOpenLabel, homeRowSummary, modeLabel, needsAttention, splitSessions } from "../home.js";
import { libraryCategoryCounts, libraryItemParts } from "../everyday.js";

const NOW = 1_800_000_000;

test("Home rows say what the thread is, what it needs, and when", () => {
  assert.equal(
    homeRowSummary({ app_preset: "code", pending_edits: 2, updated_at: NOW - 300 }, NOW),
    "Code · 2 files to review · 5m ago",
  );
  assert.equal(
    homeRowSummary({ app_preset: "general", latest_reply_status: "complete", updated_at: NOW - 10 }, NOW),
    "Work · Finished · just now",
  );
  assert.equal(modeLabel("chat"), "Chat");
  assert.equal(modeLabel("websites"), "Work");
});

test("Home buttons name the next step", () => {
  assert.equal(homeOpenLabel({ pending_edits: 1 }), "Review files");
  assert.equal(homeOpenLabel({ latest_reply_status: "failed" }), "Open to retry");
  assert.equal(homeOpenLabel({ latest_reply_status: "stopped" }), "Open to retry");
  assert.equal(homeOpenLabel({ latest_reply_status: "complete" }), "Open");
});

test("Failed or stopped chats need attention only for 7 days", () => {
  const failed = (updated_at) => ({ latest_reply_status: "failed", updated_at });
  const stopped = (updated_at) => ({ latest_reply_status: "stopped", updated_at });
  // Within the 7-day window.
  assert.equal(needsAttention(failed(NOW - 300), NOW), true);
  assert.equal(needsAttention(stopped(NOW - 60 * 60 * 24 * 6), NOW), true);
  assert.equal(needsAttention(failed(NOW - 1), NOW), true);
  // Just past the 7-day window (7 days minus 1 second is still in; exactly 7 days has elapsed).
  assert.equal(needsAttention(failed(NOW - (7 * 24 * 60 * 60 - 1)), NOW), true);
  assert.equal(needsAttention(failed(NOW - 7 * 24 * 60 * 60), NOW), false);
  assert.equal(needsAttention(stopped(NOW - 30 * 24 * 60 * 60), NOW), false);
  // Finished chats never need attention.
  assert.equal(needsAttention({ latest_reply_status: "complete", updated_at: NOW - 10 }, NOW), false);
  assert.equal(needsAttention({ latest_reply_status: "complete", updated_at: NOW - 30 * 24 * 60 * 60 }, NOW), false);
});

test("Pending edits and streaming always need attention", () => {
  assert.equal(needsAttention({ pending_edits: 1, latest_reply_status: "complete", updated_at: NOW - 30 * 24 * 60 * 60 }, NOW), true);
  assert.equal(needsAttention({ pending_edits: 3, latest_reply_status: "failed", updated_at: NOW - 30 * 24 * 60 * 60 }, NOW), true);
  assert.equal(needsAttention({ latest_reply_status: "streaming", updated_at: NOW - 30 * 24 * 60 * 60 }, NOW), true);
  assert.equal(needsAttention({ latest_reply_status: "streaming", updated_at: NOW }, NOW), true);
});

test("needsAttention uses the current time when no time is given", () => {
  // A fresh failure should need attention against the live clock.
  assert.equal(needsAttention({ latest_reply_status: "failed", updated_at: Math.floor(Date.now() / 1000) }), true);
  // A very old failure should not, even against the live clock.
  assert.equal(needsAttention({ latest_reply_status: "failed", updated_at: Math.floor(Date.now() / 1000) - 30 * 24 * 60 * 60 }), false);
});

test("splitSessions puts a month-old failed chat in Recent work, not Needs attention", () => {
  // The old renderHome did `eligible.filter(needsAttention)`, which passed the array
  // index (0, 1, 2…) as nowSecs, so a month-old failure always looked "fresh" and stayed
  // in Needs attention forever. The shared-clock helper must not do that.
  const monthOldFailed = { id: "a", latest_reply_status: "failed", updated_at: NOW - 30 * 24 * 60 * 60 };
  const freshFailed = { id: "b", latest_reply_status: "failed", updated_at: NOW - 300 };
  const freshPending = { id: "c", latest_reply_status: "complete", pending_edits: 1, updated_at: NOW - 30 * 24 * 60 * 60 };
  const freshFinished = { id: "d", latest_reply_status: "complete", updated_at: NOW - 10 };

  const { attention, recent } = splitSessions([monthOldFailed, freshFailed, freshPending, freshFinished], NOW);

  // The month-old failure is in Recent work, not Needs attention.
  assert.equal(attention.some((s) => s.id === "a"), false);
  assert.equal(recent.some((s) => s.id === "a"), true);
  // The fresh failure and the old pending-edits chat still need attention.
  assert.equal(attention.some((s) => s.id === "b"), true);
  assert.equal(attention.some((s) => s.id === "c"), true);
  // A finished chat never needs attention, so it lands in Recent work.
  assert.equal(attention.some((s) => s.id === "d"), false);
  assert.equal(recent.some((s) => s.id === "d"), true);
  // Both lists are sorted newest-first.
  assert.deepEqual(recent.map((s) => s.id), ["d", "a"]);
});

test("Library cards show the file name and where it lives", () => {
  assert.deepEqual(
    libraryItemParts({ name: "assets/keel-test.png", path: "assets/keel-test.png", kind: "png", workspace_path: "/test/project" }),
    { fileName: "keel-test.png", folder: "project › assets" },
  );
  assert.deepEqual(
    libraryItemParts({ name: "brief.md", path: "brief.md", kind: "md", workspace_path: "C:\\Users\\me\\Harbor" }),
    { fileName: "brief.md", folder: "Harbor" },
  );
  assert.deepEqual(
    libraryItemParts({ name: "Your big headline", path: "photo-slides/a/index.html", kind: "slides", workspace_path: "/test/project" }),
    { fileName: "Your big headline", folder: "project" },
  );
  assert.deepEqual(
    libraryItemParts({ name: "Harbor launch", path: "videos/harbor.mp4", kind: "mp4", workspace_path: "/w/Harbor" }),
    { fileName: "Harbor launch", folder: "Harbor › videos" },
  );
});

test("Library filter counts follow the project scope", () => {
  const items = [
    { kind: "md", project_id: "p1" },
    { kind: "png", project_id: "p1" },
    { kind: "png", project_id: "p2" },
    { kind: "zip", project_id: "p1" },
  ];
  const all = libraryCategoryCounts(items);
  assert.equal(all.all, 4);
  assert.equal(all.images, 2);
  assert.equal(all.videos, 0);
  const scoped = libraryCategoryCounts(items, "p1");
  assert.equal(scoped.all, 3);
  assert.equal(scoped.images, 1);
  assert.equal(scoped.docs, 1);
});
