import assert from "node:assert/strict";
import test from "node:test";
import { mountHtmlPreview } from "../preview.js";

test("a preview answers its own frame and ignores messages after the frame is gone", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const listeners = new Set();
  globalThis.window = {
    addEventListener: (_, listener) => listeners.add(listener),
    removeEventListener: (_, listener) => listeners.delete(listener),
  };
  t.after(() => delete globalThis.window);
  const ready = (source) => [...listeners].forEach((listener) => listener({ source, origin: "null", data: "keel:preview-ready" }));

  const removed = { contentWindow: null, isConnected: false };
  mountHtmlPreview(removed, "<p>old</p>");
  ready(null);

  const sent = [];
  const frame = { contentWindow: { postMessage: (message) => sent.push(message) }, isConnected: true };
  mountHtmlPreview(frame, "<p>new</p>");
  ready(frame.contentWindow);
  assert.deepEqual(sent, [{ type: "keel:preview-html", html: "<p>new</p>" }]);
  t.mock.timers.tick(4000);
  assert.equal(listeners.size, 0);
});
