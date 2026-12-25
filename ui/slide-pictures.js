/*
 * Photo Slides as pictures. Instagram, LinkedIn and the others take pictures, not
 * a web page. Each slide is drawn from the finished deck, so the pictures show
 * what the preview shows, and decks from earlier versions work too.
 */

/** 4:5, the tallest picture that a feed shows whole. */
export const PICTURE = { width: 1080, height: 1350 };
/** The deck is 420 pixels wide on the screen. */
const SCALE = PICTURE.width / 420;
const FONT = "-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, sans-serif";

/** The lines of a text that fit in `width`. A word that is too long alone is cut. */
export function wrapLines(text, width, measure) {
  const lines = [];
  let line = "";
  for (let word of String(text || "").split(/\s+/).filter(Boolean)) {
    if (line && measure(`${line} ${word}`) <= width) {
      line = `${line} ${word}`;
      continue;
    }
    if (line) lines.push(line);
    while (measure(word) > width && [...word].length > 1) {
      const letters = [...word];
      let fits = letters.length - 1;
      while (fits > 1 && measure(letters.slice(0, fits).join("")) > width) fits -= 1;
      lines.push(letters.slice(0, fits).join(""));
      word = letters.slice(fits).join("");
    }
    line = word;
  }
  if (line) lines.push(line);
  return lines;
}

/** The part of a photo that fills a frame, like `background-size: cover`. */
export function coverCrop(photo, frame, top = false) {
  const scale = Math.max(frame.width / photo.width, frame.height / photo.height);
  const width = frame.width / scale;
  const height = frame.height / scale;
  return { x: (photo.width - width) / 2, y: top ? 0 : (photo.height - height) / 2, width, height };
}

/** Reads the slides back from a deck. Its scripts do not run. */
export function readDeck(html, parser = new DOMParser()) {
  const page = parser.parseFromString(html, "text/html");
  const accent = /\.kicker\{[^}]*background:(#[0-9a-f]{6})/i.exec(page.querySelector("style")?.textContent || "");
  const words = (slide, selector) => slide.querySelector(selector)?.textContent.trim() || "";
  return {
    accent: accent ? accent[1] : "#2bd4a3",
    slides: [...page.querySelectorAll("section.slide")].map((slide) => {
      const frame = slide.querySelector(".device, .photo-bg");
      const photo = /url\('(data:image\/[^']+)'\)/.exec(frame?.getAttribute("style") || "");
      return {
        screenshot: slide.classList.contains("screenshot"),
        photo: photo ? photo[1] : null,
        headline: words(slide, "h1"),
        body: words(slide, "p"),
        count: words(slide, ".count"),
        swipe: words(slide, ".swipe"),
      };
    }),
  };
}

function loadPhoto(url) {
  return new Promise((resolve, reject) => {
    const photo = new Image();
    photo.onload = () => resolve(photo);
    photo.onerror = () => reject(new Error("A photo in these slides could not be opened."));
    photo.src = url;
  });
}

/** Headline and body in the largest size, up to the usual one, that fits in the height. */
function fitText(context, slide, width, height) {
  for (let size = 1; ; size -= 0.05) {
    const head = (slide.screenshot ? 30 : 38) * SCALE * size;
    const body = 18 * SCALE * size;
    const measure = (font) => (text) => {
      context.font = font;
      return context.measureText(text).width;
    };
    const headFont = `900 ${head}px ${FONT}`;
    const bodyFont = `500 ${body}px ${FONT}`;
    const block = {
      headFont, bodyFont,
      headLines: wrapLines(slide.headline, width, measure(headFont)),
      bodyLines: wrapLines(slide.body, width, measure(bodyFont)),
      headStep: head * 1.08,
      bodyStep: body * 1.35,
    };
    block.height = 18 * SCALE + block.headLines.length * block.headStep
      + (block.bodyLines.length ? 10 * SCALE + block.bodyLines.length * block.bodyStep : 0)
      + (slide.swipe ? 34 * SCALE : 0);
    if (block.height <= height || size <= 0.3) return block;
  }
}

async function drawSlide(canvas, slide, accent) {
  const { width, height } = PICTURE;
  const context = canvas.getContext("2d");
  const photo = slide.photo ? await loadPhoto(slide.photo) : null;
  const drawPhoto = (x, y, w, h, top) => {
    const size = { width: photo.naturalWidth, height: photo.naturalHeight };
    const from = coverCrop(size, { width: w, height: h }, top);
    context.drawImage(photo, from.x, from.y, from.width, from.height, x, y, w, h);
  };
  context.setTransform(1, 0, 0, 1, 0, 0);
  context.imageSmoothingQuality = "high";
  if (slide.screenshot || !photo) {
    const back = slide.screenshot
      ? context.createRadialGradient(width / 2, height * 0.28, 0, width / 2, height * 0.28, height * 0.72)
      : context.createLinearGradient(width * 0.2, 0, width * 0.8, height);
    back.addColorStop(0, slide.screenshot ? "#163a32" : "#0f2a24");
    back.addColorStop(1, "#071311");
    context.fillStyle = back;
    context.fillRect(0, 0, width, height);
  } else {
    // A picture with see-through parts gets a dark ground.
    context.fillStyle = "#071311";
    context.fillRect(0, 0, width, height);
    drawPhoto(0, 0, width, height, false);
  }

  let room = height * 0.7;
  if (slide.screenshot && photo) {
    const [x, y, w, h] = [width * 0.2, height * 0.07, width * 0.6, height * 0.54];
    const border = 5 * SCALE;
    context.save();
    context.shadowColor = "rgba(0,0,0,.6)";
    context.shadowBlur = 36 * SCALE;
    context.shadowOffsetY = 14 * SCALE;
    context.fillStyle = "#1c1f20";
    context.beginPath();
    context.roundRect(x, y, w, h, 20 * SCALE);
    context.fill();
    context.restore();
    context.save();
    context.beginPath();
    context.roundRect(x + border, y + border, w - 2 * border, h - 2 * border, 15 * SCALE);
    context.clip();
    drawPhoto(x + border, y + border, w - 2 * border, h - 2 * border, true);
    context.restore();
    // The text stays below the phone.
    room = height * 0.29;
  }

  const left = width * 0.07;
  const block = fitText(context, slide, width - 2 * left, room);
  const bottom = height * 0.92;
  const start = bottom - block.height;
  if (!slide.screenshot) {
    // Dark enough behind all of the text, also when the text is long.
    const from = Math.min(height * 0.32, start - height * 0.2);
    const fade = context.createLinearGradient(0, from, 0, Math.max(start + height * 0.12, from + 1));
    fade.addColorStop(0, "rgba(0,0,0,0)");
    fade.addColorStop(1, "rgba(0,0,0,.84)");
    context.fillStyle = fade;
    context.fillRect(0, 0, width, height);
  }

  const middle = slide.screenshot;
  const at = middle ? width / 2 : left;
  context.textAlign = middle ? "center" : "left";
  context.textBaseline = "alphabetic";
  context.fillStyle = accent;
  context.beginPath();
  context.roundRect(middle ? (width - 44 * SCALE) / 2 : left, start, 44 * SCALE, 6 * SCALE, 3 * SCALE);
  context.fill();
  let y = start + 18 * SCALE;
  const write = (lines, font, step, color) => {
    context.font = font;
    context.fillStyle = color;
    for (const line of lines) {
      context.fillText(line, at, y + step * 0.8);
      y += step;
    }
  };
  write(block.headLines, block.headFont, block.headStep, "#fff");
  if (block.bodyLines.length) y += 10 * SCALE;
  write(block.bodyLines, block.bodyFont, block.bodyStep, "rgba(255,255,255,.92)");
  if (slide.swipe) {
    y += 12 * SCALE;
    write([slide.swipe], `800 ${15 * SCALE}px ${FONT}`, 22 * SCALE, accent);
  }

  if (slide.count) {
    context.font = `700 ${13 * SCALE}px ${FONT}`;
    context.textAlign = "center";
    const wide = context.measureText(slide.count).width + 22 * SCALE;
    const [x, top, high] = [width - 16 * SCALE - wide, 16 * SCALE, 26 * SCALE];
    context.fillStyle = "rgba(0,0,0,.42)";
    context.beginPath();
    context.roundRect(x, top, wide, high, high / 2);
    context.fill();
    context.fillStyle = "#fff";
    context.textBaseline = "middle";
    context.fillText(slide.count, x + wide / 2, top + high / 2 + SCALE / 2);
  }
}

/** Every slide of a deck as a PNG, in base64. */
export async function drawDeckPictures(html) {
  const deck = readDeck(html);
  if (!deck.slides.length) throw new Error("This file has no photo slides.");
  const canvas = document.createElement("canvas");
  canvas.width = PICTURE.width;
  canvas.height = PICTURE.height;
  const pictures = [];
  for (const slide of deck.slides) {
    await drawSlide(canvas, slide, deck.accent);
    pictures.push(canvas.toDataURL("image/png").split(",")[1]);
  }
  return pictures;
}
