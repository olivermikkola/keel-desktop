export function escapeHtml(str = "") {
  return String(str)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function unescapeBasicEntities(str) {
  return str
    .replace(/&amp;/g, "&")
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'");
}

function formatInline(text) {
  const tokens = [];
  const protect = (html) => { tokens.push(html); return `\u0000${tokens.length - 1}\u0000`; };
  let out = escapeHtml(text).replace(/`([^`]+)`/g, (_, code) => protect(`<code>${code}</code>`));
  out = out.replace(/\[([^\]]+)\]\(((?:[^\s()]|\([^\s()]*\))+)\)/g, (_, label, escapedUrl) => {
    const url = unescapeBasicEntities(escapedUrl);
    if (!/^https?:\/\//i.test(url)) return label;
    return protect(`<a href="${escapeHtml(url)}" data-external-link="${escapeHtml(url)}" rel="noopener noreferrer">${label}</a>`);
  });
  out = out.replace(/\*\*\*([^*]+)\*\*\*/g, "<strong><em>$1</em></strong>");
  out = out.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>").replace(/__([^_]+)__/g, "<strong>$1</strong>");
  out = out.replace(/\*([^*]+)\*/g, "<em>$1</em>").replace(/~~([^~]+)~~/g, "<del>$1</del>");
  return out.replace(/\u0000(\d+)\u0000/g, (_, index) => tokens[Number(index)]);
}

export function renderMarkdown(raw = "") {
  const lines = String(raw).replace(/\r\n/g, "\n").split("\n");
  const out = [];
  let paragraph = [];
  let quote = [];
  let list = null;
  const flush = () => { if (paragraph.length) { out.push(`<p>${formatInline(paragraph.join("\n")).replace(/\n/g, "<br>")}</p>`); paragraph = []; } };
  const flushQuote = () => { if (quote.length) { out.push(`<blockquote>${quote.map((q) => formatInline(q)).join("<br>")}</blockquote>`); quote = []; } };
  const closeList = () => { if (list) { out.push(`</${list}>`); list = null; } };
  const cells = (line) => line.trim().replace(/^\||\|$/g, "").split(/(?<!\\)\|/).map((cell) => cell.trim().replace(/\\\|/g, "|"));
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i], trimmed = line.trim();
    const fence = trimmed.match(/^(`{3,}|~{3,})([\w+-]*)/);
    if (fence) {
      flush(); flushQuote(); closeList();
      const code = [];
      while (++i < lines.length && !lines[i].trim().startsWith(fence[1])) code.push(lines[i]);
      out.push(`<div class="code-block"><div class="code-block-head"><span>${escapeHtml(fence[2] || "Code")}</span><button class="text-action" data-copy-code>Copy code</button></div><pre><code>${escapeHtml(code.join("\n"))}</code></pre></div>`);
    } else if (trimmed.includes("|") && i + 1 < lines.length && /^\s*\|?\s*:?-{3,}:?\s*(?:\|\s*:?-{3,}:?\s*)+\|?\s*$/.test(lines[i + 1])) {
      flush(); flushQuote(); closeList();
      const headers = cells(line); i += 1;
      const rows = [];
      while (i + 1 < lines.length && lines[i + 1].includes("|") && lines[i + 1].trim()) rows.push(cells(lines[++i]));
      out.push(`<div class="markdown-table-wrap"><table><thead><tr>${headers.map((c) => `<th>${formatInline(c)}</th>`).join("")}</tr></thead><tbody>${rows.map((row) => `<tr>${headers.map((_, j) => `<td>${formatInline(row[j] || "")}</td>`).join("")}</tr>`).join("")}</tbody></table></div>`);
    } else if (!trimmed) { flush(); flushQuote(); closeList(); }
    else if (/^#{1,6}\s/.test(trimmed)) {
      flush(); flushQuote(); closeList(); const level = trimmed.indexOf(" "); out.push(`<h${level}>${formatInline(trimmed.slice(level + 1))}</h${level}>`);
    } else if (/^([-*_])(?:\s*\1){2,}\s*$/.test(trimmed)) { flush(); flushQuote(); closeList(); out.push("<hr>"); }
    else if (/^>\s?/.test(trimmed)) { flush(); closeList(); quote.push(trimmed.replace(/^>\s?/, "")); }
    // "24. joulukuuta 2026" is a date, not the 24th item of a list.
    else if (/^(?:[-*+]\s+|\d+[.)]\s+)/.test(trimmed) && !/^\d{1,2}\.\s+(?:\p{Ll}+\s+\d{4}(?!\d)|\p{L}+\s+\d{4}\s*(?:$|[,.:;)]))/u.test(trimmed)) {
      flush(); flushQuote(); const kind = /^\d/.test(trimmed) ? "ol" : "ul";
      if (list !== kind) { closeList(); list = kind; const first = parseInt(trimmed, 10); out.push(first > 1 ? `<ol start="${first}">` : `<${kind}>`); }
      const itemBody = trimmed.replace(/^(?:[-*+]\s+|\d+[.)]\s+)/, "");
      const task = kind === "ul" ? itemBody.match(/^\[([ xX])\]\s+(.*)$/) : null;
      if (task) {
        const checked = task[1].toLowerCase() === "x";
        out.push(`<li class="md-task-item"><input type="checkbox" disabled ${checked ? "checked" : ""} /> ${formatInline(task[2])}</li>`);
      } else {
        out.push(`<li>${formatInline(itemBody)}</li>`);
      }
    } else { flushQuote(); closeList(); paragraph.push(line); }
  }
  flush(); flushQuote(); closeList(); return out.join("\n");
}

/** Excel in Finnish and most European locales separates columns with `;`, since `,` is the decimal mark there. */
function csvDelimiter(text) {
  for (const line of text.split("\n")) {
    const count = { ",": 0, ";": 0, "\t": 0 };
    let quoted = false;
    for (const character of line) {
      if (character === '"') quoted = !quoted;
      else if (!quoted && character in count) count[character] += 1;
    }
    // A title line above the table has no separator: look at the next one.
    if (!count[","] && !count[";"] && !count["\t"]) continue;
    if (count[";"] > count[","] && count[";"] >= count["\t"]) return ";";
    return count["\t"] > count[","] ? "\t" : ",";
  }
  return ",";
}

/** Splits a CSV file into the title lines above the table, the header row and the data rows. */
export function csvTable(raw = "") {
  const rows = parseCsv(raw);
  const first = Math.max(0, rows.findIndex((row) => row.length > 1));
  const body = rows.slice(first + 1);
  const headers = [...(rows[first] || [])];
  // A row can hold more cells than the header: show them all.
  const width = body.reduce((widest, row) => Math.max(widest, row.length), headers.length);
  while (headers.length < width) headers.push("");
  return { title: rows.slice(0, first).map((row) => row[0].trim()).join(" · "), headers, body };
}

export function parseCsv(raw = "") {
  const text = String(raw).replace(/^\uFEFF/, "").replace(/\r\n/g, "\n");
  const delimiter = csvDelimiter(text);
  const rows = []; let row = [], field = "", quoted = false;
  const pushRow = () => { row.push(field); if (row.some((value) => value.trim())) rows.push(row); row = []; field = ""; };
  for (let i = 0; i < text.length; i += 1) {
    const character = text[i];
    if (character === '"') { if (quoted && text[i+1] === '"') { field += '"'; i += 1; } else quoted = !quoted; }
    else if (character === delimiter && !quoted) { row.push(field); field = ""; }
    else if (character === "\n" && !quoted) pushRow();
    else field += character;
  }
  if (field || row.length) pushRow();
  return rows;
}

function normalizeStudyText(text = "") {
  return String(text)
    .toLowerCase()
    .trim()
    .replace(/^(?:[a-h][.):]|\([a-h]\))\s+/i, "")
    .replace(/[.*]+$/g, "")
    .trim();
}

/** Matches a chosen multiple-choice option against an `A:` answer line, including bare letters (`A: B`, `A: (C)`). */
export function isStudyChoiceCorrect(choice, choiceIndex, answer = "", choices = []) {
  const raw = String(answer || "").trim();
  if (!raw) return false;
  const target = normalizeStudyText(raw);
  const candidate = normalizeStudyText(choice);
  if (candidate && target === candidate) return true;

  // Support bare letter answers like "B", "B.", "(B)", or "Option B".
  const letterMatch = raw.match(/^(?:option\s+)?\(?([a-h])\)?[.)]?$/i);
  if (letterMatch) {
    const expectedIndex = letterMatch[1].toLowerCase().charCodeAt(0) - 97;
    if (expectedIndex >= 0 && expectedIndex < choices.length) {
      return choiceIndex === expectedIndex;
    }
  }

  // Support "Saturn, the sixth planet" or "Saturn - the sixth planet" when unambiguous.
  if (candidate && target.startsWith(candidate)) {
    const suffix = target.slice(candidate.length).trim();
    if (/^(?:[-,;:(—–]|\s+-\s+)/.test(suffix)) {
      const matches = choices.filter((c) => {
        const norm = normalizeStudyText(c);
        return norm && target.startsWith(norm);
      });
      return matches.length === 1;
    }
  }
  return false;
}

export function parseStudyDeck(raw = "") {
  const lines = String(raw).replace(/\r\n/g, "\n").split("\n");
  let title = "Study Deck";
  const cards = [];
  let cur = null;

  const flush = () => {
    if (cur && cur.question) {
      cards.push(cur);
    }
    cur = null;
  };

  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line) {
      flush();
      continue;
    }
    if (line.startsWith("# ") && cards.length === 0 && !cur) {
      title = line.slice(2).trim();
      continue;
    }
    const qMatch = line.match(/^(?:\d{1,3}[.)]\s*)?(?:\*\*)?(?:q|question)\s*\d{0,3}\s*[:.)](?:\*\*)?\s*(.+)$/i);
    if (qMatch) {
      flush();
      cur = { question: qMatch[1].replace(/\*\*/g, "").trim(), choices: [], answer: "" };
      continue;
    }
    const aMatch = cur && line.match(/^(?:\*\*)?(?:a|answer)\s*[:.)](?:\*\*)?\s*(.+)$/i);
    if (aMatch) {
      cur.answer = aMatch[1].replace(/\*\*/g, "").trim();
      continue;
    }
    const choiceMatch = cur && line.match(/^(?:[-*+]|[a-hA-H][.)])\s+(?:\[([ xX])\]\s+)?(.+)$/);
    if (choiceMatch) {
      const checked = choiceMatch[1] && choiceMatch[1].trim() !== "";
      const text = choiceMatch[2].trim();
      cur.choices.push(text);
      if (checked && !cur.answer) {
        cur.answer = text;
      }
    }
  }
  flush();
  return { title, cards };
}
