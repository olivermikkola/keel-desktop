import test from "node:test";
import assert from "node:assert/strict";
import {
  downloadQueueItemForModel,
  downloadQueueSummary,
  normalizeDownloadQueue,
} from "../state.js";

test("normalizeDownloadQueue handles null/empty payloads safely", () => {
  assert.deepEqual(normalizeDownloadQueue(null), {
    active_model_id: null,
    paused: false,
    items: [],
  });
  assert.equal(downloadQueueSummary(null), "");
});

test("downloadQueueSummary formats active, queued, paused, and failed states", () => {
  const activeWithWaiting = {
    active_model_id: "lfm3-1.7b",
    paused: false,
    items: [
      { model_id: "lfm3-1.7b", name: "LFM3 1.7B", status: "downloading" },
      { model_id: "bonsai-4b", name: "Bonsai 4B", status: "queued" },
      { model_id: "bonsai-9b", name: "Bonsai 9B", status: "queued" },
    ],
  };
  assert.equal(
    downloadQueueSummary(activeWithWaiting),
    "Downloading LFM3 1.7B · 2 more queued",
  );
  assert.equal(
    downloadQueueItemForModel(activeWithWaiting, "bonsai-4b")?.status,
    "queued",
  );

  const paused = { ...activeWithWaiting, paused: true };
  assert.equal(downloadQueueSummary(paused), "Downloads paused (3 models in queue)");

  const failedOnly = {
    active_model_id: null,
    paused: false,
    items: [{ model_id: "bonsai-9b", name: "Bonsai 9B", status: "failed", error: "timeout" }],
  };
  assert.equal(downloadQueueSummary(failedOnly), "1 download failed");
});
