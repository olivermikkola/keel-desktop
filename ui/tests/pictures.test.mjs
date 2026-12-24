import test from "node:test";
import assert from "node:assert/strict";

import { KEEL_SIZES, pickPictureEngine, pictureProgress } from "../images.js";

test("Keel's own engine wins once it is there, and never replaces one that works", () => {
  const offer = { available: true, installed: false };
  assert.equal(pickPictureEngine({ status: { available: true, installed: true }, endpoint: "http://127.0.0.1:7860" }), "keel");
  assert.equal(pickPictureEngine({ status: offer, endpoint: "http://127.0.0.1:7860" }), "server");
  assert.equal(pickPictureEngine({ status: offer, sdReady: true }), "stable_diffusion_cpp");
  assert.equal(pickPictureEngine({ status: offer }), "keel");
  assert.equal(pickPictureEngine({ status: { available: false, installed: false } }), "server");
});

test("a picture says how far it is", () => {
  assert.equal(pictureProgress({}), "Getting ready…");
  assert.equal(pictureProgress({ progress: [1, 4] }), "Drawing: step 1 of 4");
  assert.equal(pictureProgress({ progress: [4, 4] }), "Finishing…");
});

test("every shape is one the engine accepts", () => {
  for (const { id } of KEEL_SIZES) {
    for (const side of id.split("x").map(Number)) assert.ok(side % 64 === 0 && side >= 256 && side <= 1536, id);
  }
});
