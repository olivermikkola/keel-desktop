import test from "node:test";
import assert from "node:assert/strict";

import { createAutosave } from "../settings.js";

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

test("typing saves once, with the last value", async () => {
  let value = "";
  const saved = [];
  const autosave = createAutosave(() => value, async (v) => { saved.push(v); }, 10);
  for (const next of ["a", "ab", "abc"]) { value = next; autosave.schedule(); }
  await wait(40);
  assert.deepEqual(saved, ["abc"]);
});

test("closing Settings right after a change still saves it", async () => {
  const saved = [];
  let field = "changed";
  const autosave = createAutosave(() => field, async (v) => { saved.push(v); }, 10_000);
  autosave.schedule();
  const closing = autosave.flush();
  field = "window already cleared";
  await closing;
  assert.deepEqual(saved, ["changed"]);
  await autosave.flush();
  assert.equal(saved.length, 1, "nothing new to save");
});

test("a slow save finishes before the next one starts", async () => {
  const log = [];
  let n = 0;
  const autosave = createAutosave(() => null, async () => {
    const id = ++n;
    log.push(`start ${id}`);
    await wait(20);
    log.push(`end ${id}`);
  }, 0);
  autosave.schedule();
  autosave.flush();
  autosave.schedule();
  await autosave.flush();
  assert.deepEqual(log, ["start 1", "end 1", "start 2", "end 2"]);
});
