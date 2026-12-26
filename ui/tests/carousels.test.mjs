import assert from "node:assert/strict";
import test from "node:test";
import {
  createPhotoSlidesStudio,
  deckTarget,
  defaultCarouselSlides,
  isScreenshotPath,
  moveSlidePhoto,
  slugifySlideName,
} from "../carousels.js";
import { CAPABILITIES } from "../images.js";

test("Photo Slides helpers reorder photos, detect screenshots, and build cover/photo/closing slides", () => {
  assert.deepEqual(moveSlidePhoto(["a", "b", "c"], 0, 1), ["b", "a", "c"]);
  assert.deepEqual(moveSlidePhoto(["a", "b", "c"], 0, -1), ["a", "b", "c"]);
  assert.equal(slugifySlideName("Weekend Trip to Porvoo!"), "photo-slides/weekend-trip-to-porvoo.html");
  assert.equal(slugifySlideName("   "), "photo-slides/my-photo-slides.html");
  assert.equal(isScreenshotPath("assets/Screenshot_2026.png"), true);
  assert.equal(isScreenshotPath("assets/sunset.jpg"), false);

  const slides = defaultCarouselSlides([
    { path: "assets/Screenshot_1.png", screenshot: true },
    { path: "assets/dog.jpg", screenshot: false },
  ]);
  assert.equal(slides.length, 4);
  assert.equal(slides[0].kind, "cover");
  assert.equal(slides[0].style, "screenshot");
  assert.equal(slides[1].kind, "photo");
  assert.equal(slides[2].kind, "photo");
  assert.equal(slides[2].style, "photo");
  assert.equal(slides[3].kind, "closing");
  assert.equal(slides[3].photo_path, "assets/dog.jpg");
});

test("Apps hub exposes Photo Slides in plain language", () => {
  const card = CAPABILITIES.find((c) => c.id === "carousels");
  assert.ok(card, "Photo Slides card missing from CAPABILITIES");
  assert.equal(card.title, "Photo Slides");
  assert.match(card.detail, /swipeable photo slides/i);
});

test("Build updates the deck in the editor, and never another one", () => {
  const editing = { path: "photo-slides/trip-2.html", name: "photo-slides/trip.html", workspace: "/a" };
  assert.deepEqual(deckTarget(editing, "/a", "Trip"), { path: "photo-slides/trip-2.html", replace: true });
  assert.deepEqual(deckTarget(editing, "/a", "Garden"), { path: "photo-slides/garden.html", replace: false });
  assert.deepEqual(deckTarget(editing, "/b", "Trip"), { path: "photo-slides/trip.html", replace: false });
  assert.deepEqual(deckTarget(null, "/a", "Trip"), { path: "photo-slides/trip.html", replace: false });
});

test("Photo Slides explains an empty folder in words, not in code", () => {
  const shown = (workspace) => {
    const host = { innerHTML: "", querySelector: () => ({}), querySelectorAll: () => [] };
    const studio = createPhotoSlidesStudio({
      invoke: async () => [], getWorkspace: () => workspace, getWorkspaceFiles: () => ["notes.md"],
      selectFolder() {}, refresh() {}, notice() {},
    });
    studio.renderInto(host);
    return host.innerHTML;
  };
  assert.match(shown("/photos"), />This folder has no photos\./);
  assert.match(shown(null), />Choose a folder that has PNG or JPG photos\./);
  assert.doesNotMatch(shown("/photos"), /\$\{/);
});

test("Photo Slides resets preview and photo state when switching folders", async () => {
  let workspace = "/folder-a";
  const host = { innerHTML: "", querySelector: () => ({}), querySelectorAll: () => [] };
  const studio = createPhotoSlidesStudio({
    invoke: async (cmd, args) => {
      if (cmd === "list_photo_slides") {
        return args.workspacePath === "/folder-a"
          ? [{ id: "deck-a", title: "Deck A", html_path: "photo-slides/deck-a.html", slide_count: 3, slides: [] }]
          : [];
      }
      if (cmd === "read_photo_slides_html") {
        return "<html><body>Deck A</body></html>";
      }
      return [];
    },
    getWorkspace: () => workspace,
    getWorkspaceFiles: () => [],
    selectFolder() {},
    refresh() {},
    notice() {},
  });

  await studio.reload(host);
  await studio.openDeck(host, "photo-slides/deck-a.html");
  assert.match(host.innerHTML, /Deck A/);
  assert.match(host.innerHTML, /photo-slides\/deck-a\.html/);

  workspace = "/folder-b";
  await studio.reload(host);
  assert.doesNotMatch(host.innerHTML, /photo-slides\/deck-a\.html/);
  assert.match(host.innerHTML, /Your swipeable photo slides will appear here\./);
});
