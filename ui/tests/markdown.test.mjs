import test from "node:test";
import assert from "node:assert/strict";
import { renderMarkdown } from "../markdown.js";

test("renders ordinary assistant answers with tables, ordered steps, quotes and copyable code", () => {
  const result = renderMarkdown('# A plan\n\n1. First\n2. Second\n\n| Choice | Cost |\n| --- | --- |\n| Local | Free |\n\n> A note\n\n```js\nconst x = "<tag>";\n```');
  for (const tag of ['<ol>','<table>','<th>Choice</th>','<blockquote>','data-copy-code']) assert.ok(result.includes(tag),tag);
  assert.ok(result.includes('&lt;tag&gt;'));
});

test("escapes arbitrary HTML and rejects executable link schemes", () => {
  const result = renderMarkdown('[click](javascript:alert) [safe](https://example.com/?a=1&b=2)\n<script>alert(1)</script>\n`**literal**`');
  assert.ok(!result.includes('href="javascript:'));
  assert.ok(!result.includes('<script>'));
  assert.ok(result.includes('https://example.com/?a=1&amp;b=2'));
  assert.ok(result.includes('<code>**literal**</code>'));
});

test("CSV previews keep multiline quoted fields in the same row", async () => {
  const { parseCsv } = await import("../markdown.js");
  assert.deepEqual(parseCsv('name,note\nA,"first\nsecond"\nB,"a ""quote"""'), [['name','note'],['A','first\nsecond'],['B','a "quote"']]);
});

test("handles balanced-paren URLs, single-escaped quotes, merged blockquotes, and task lists", () => {
  const md = [
    "[Rust](https://en.wikipedia.org/wiki/Rust_(programming_language))",
    "[Quote](https://example.com/?q=a'b)",
    "",
    "> Line one",
    "> Line two",
    "",
    "- [x] Done task",
    "- [ ] Pending task",
    "",
    "***important***",
  ].join("\n");
  const html = renderMarkdown(md);
  assert.ok(html.includes('href="https://en.wikipedia.org/wiki/Rust_(programming_language)"'));
  assert.ok(html.includes("&#39;") && !html.includes("&amp;#39;"));
  assert.ok(html.includes("<blockquote>Line one<br>Line two</blockquote>"));
  assert.ok(html.includes('class="md-task-item"') && html.includes("checked"));
  assert.ok(html.includes("<strong><em>important</em></strong>"));
});

test("CSV files from European Excel split on semicolons and keep their decimals", async () => {
  const { csvTable, parseCsv } = await import("../markdown.js");
  const book = csvTable('\uFEFF# Kulukirja tammikuu\r\nid;kuvaus;summa\r\nK-101;Kopiopaperi;38,90\r\nK-102;"Kahvit; toimisto";52,10\r\n');
  assert.equal(book.title, "# Kulukirja tammikuu");
  assert.deepEqual(book.headers, ["id", "kuvaus", "summa"]);
  assert.deepEqual(book.body, [["K-101", "Kopiopaperi", "38,90"], ["K-102", "Kahvit; toimisto", "52,10"]]);
  assert.deepEqual(parseCsv("item,note\nTea,a; b; c"), [["item", "note"], ["Tea", "a; b; c"]]);
  assert.deepEqual(parseCsv("a\tb\n1,5\t2"), [["a", "b"], ["1,5", "2"]]);
  assert.deepEqual(csvTable("name\nAda\nBo"), { title: "", headers: ["name"], body: [["Ada"], ["Bo"]] });
  assert.deepEqual(csvTable("a,b\n1,2,3").headers, ["a", "b", ""]);
  assert.deepEqual(csvTable("").headers, []);
});

test("a date is not a list, and a list keeps its first number", () => {
  assert.equal(renderMarkdown("24. joulukuuta 2026"), "<p>24. joulukuuta 2026</p>");
  assert.match(renderMarkdown("3. Third\n4. Fourth"), /<ol start="3">\n<li>Third<\/li>\n<li>Fourth/);
  assert.match(renderMarkdown("1. Call 2026 people"), /^<ol>/);
});
