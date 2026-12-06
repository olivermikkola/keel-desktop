import test from "node:test";
import assert from "node:assert/strict";

import { homeOpenLabel, homeRowSummary, modeLabel } from "../home.js";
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
