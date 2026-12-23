import assert from "node:assert/strict";
import test from "node:test";
import { injectPrintBridge, isSlideDeck, isWorkbook, pageErrorPrompt, sheetNote, tableHtml } from "../viewers.js";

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

test("a workbook table shows Excel's row numbers and never runs what a cell says", () => {
  const html = tableHtml({ headers: ["A", "B"], rows: [{ number: 5, cells: ["<img onerror=x>"] }] });
  assert.match(html, /<th scope="row">5<\/th><td class="short">&lt;img onerror=x&gt;<\/td><td class="short"><\/td>/);
  assert.ok(!tableHtml({ headers: ["a"], rows: [{ cells: ["1"] }] }).includes('scope="row"'));
});

test("a cut preview says so", () => {
  const sheet = { rows: [1, 2], total_rows: 9, columns: ["A"], more_columns: true };
  assert.equal(sheetNote(sheet), " · showing the first 2 of 9 rows and first 1 columns");
  assert.equal(sheetNote({ rows: [1], total_rows: 1, columns: ["A"], more_columns: false }), "");
  assert.ok(isWorkbook("data/Kulut.XLSX") && !isWorkbook("a.csv"));
});

test("Only a presentation prints as one sideways page per slide", () => {
  const deck = '<body><section class="slide active">1</section><section class="slide">2</section></body>';
  assert.ok(isSlideDeck(deck));
  assert.match(injectPrintBridge(deck), /landscape/);
  for (const page of [
    '<body><div class="slideshow">1</div><div class="slider">2</div></body>',
    '<body><section class="slide">Only one</section></body>',
    '<body><section class="slide photo active">1</section><section class="slide photo">2</section></body>',
  ]) {
    assert.ok(!isSlideDeck(page), page);
    assert.doesNotMatch(injectPrintBridge(page), /landscape/);
  }
});
