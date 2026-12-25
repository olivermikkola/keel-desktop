import assert from "node:assert/strict";
import test from "node:test";
import { coverCrop, wrapLines } from "../slide-pictures.js";

test("text wraps between words and cuts only a word that is too long alone", () => {
  const measure = (text) => [...text].length;
  assert.deepEqual(wrapLines("Old town  bridge at dawn", 10, measure), ["Old town", "bridge at", "dawn"]);
  assert.deepEqual(wrapLines("Kesä epäjärjestelmällisyys", 10, measure), ["Kesä", "epäjärjest", "elmällisyy", "s"]);
  assert.deepEqual(wrapLines("", 10, measure), []);
});

test("a photo fills the slide without being stretched", () => {
  assert.deepEqual(coverCrop({ width: 4000, height: 3000 }, { width: 1080, height: 1350 }), { x: 800, y: 0, width: 2400, height: 3000 });
  assert.deepEqual(coverCrop({ width: 1000, height: 4000 }, { width: 500, height: 500 }, true), { x: 0, y: 0, width: 1000, height: 1000 });
});
