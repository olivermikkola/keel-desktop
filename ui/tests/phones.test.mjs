import test from "node:test";
import assert from "node:assert/strict";

import { phoneSummary, phonesHtml } from "../phones.js";

const phone = { id: "a", name: "Phone 1", added_at: 1000, last_seen: 1000, may_run_commands: false, shared: false };

test("a phone says when it was paired and used", () => {
  assert.equal(phoneSummary({ ...phone, last_seen: 90_000 }, 90_010), "Paired 1d ago · used just now");
  assert.match(phoneSummary({ ...phone, shared: true, added_at: null, last_seen: null }), /share one old code · not used yet/);
});

test("only a phone with its own key can be trusted with commands", () => {
  assert.match(phonesHtml([phone], true), /data-phone-commands="a" {2}\/>/);
  assert.match(phonesHtml([{ ...phone, may_run_commands: true }], true), /data-phone-commands="a" checked/);
  assert.doesNotMatch(phonesHtml([{ ...phone, shared: true }], true), /data-phone-commands/);
  assert.doesNotMatch(phonesHtml([phone], false), /data-phone-commands/);
  assert.equal(phonesHtml([], true), "");
});

test("a phone's name cannot add markup", () => {
  assert.doesNotMatch(phonesHtml([{ ...phone, name: '"><img src=x>' }], true), /<img/);
});
