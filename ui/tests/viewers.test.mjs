import assert from "node:assert/strict";
import test from "node:test";
import { pageErrorPrompt } from "../viewers.js";

test("the fix request quotes the page's error on one short line", () => {
  const prompt = pageErrorPrompt("slides.html", `TypeError: x is null\n\n${"a".repeat(500)}`);
  assert.match(prompt, /slides\.html.*TypeError: x is null a/);
  assert.ok(!prompt.includes("\n") && prompt.length < 400, prompt);
});

test("the fix request names the usual cause when the browser hides the error", () => {
  for (const hidden of ["Script error.", "Script error", ""]) {
    const prompt = pageErrorPrompt("slides.html", hidden);
    assert.ok(!prompt.includes("Script error"), prompt);
    assert.match(prompt, /before the button or element it uses exists/);
  }
});
