//! Reads the text in photos, screenshots and scanned PDF pages on this computer.
//!
//! Two small PaddleOCR models (Apache 2.0) do the reading: one finds the lines
//! on a page, the other reads one line. `scripts/fetch-scan-reader.sh` puts them
//! next to this crate before a build, and the program carries them inside. A
//! build without them works, but says it cannot read scans.
use anyhow::{anyhow, bail, Context, Result};
use image::{imageops, DynamicImage, ImageDecoder, ImageReader, RgbImage};
use rten::Model;
use rten_tensor::{prelude::*, NdTensor, Tensor};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

/// Height of the strip the line reader was trained on.
const STRIP: u32 = 48;
/// The finder's own settings: what counts as text, how sure a line must be, and
/// how much to grow it, because it marks only the core of each line.
const TEXT_PIXEL: f32 = 0.2;
const SURE_LINE: f32 = 0.4;
const GROW: f64 = 1.4;
/// Guesses below this are stains and drawings, not words.
const SURE_TEXT: f32 = 0.5;
/// Below this a page may be upside down, or too poor to trust.
const CLEAR_TEXT: f32 = 0.85;
/// A PDF page with fewer letters than this may be a picture of a page.
const FEW_LETTERS: usize = 40;
const REMEMBERED_PAGES: usize = 600;

struct Reader {
    finder: Model,
    reader: Model,
    letters: Vec<&'static str>,
}

#[cfg(scan_reader)]
static READER: LazyLock<Option<Reader>> = LazyLock::new(|| {
    let mut letters = vec![""];
    letters.extend(include_str!("scan_letters.txt").lines());
    letters.push(" ");
    Some(Reader {
        finder: Model::load_static_slice(include_bytes!("../scan-reader/find-lines.onnx")).ok()?,
        reader: Model::load_static_slice(include_bytes!("../scan-reader/read-line.onnx")).ok()?,
        letters,
    })
});
#[cfg(not(scan_reader))]
static READER: LazyLock<Option<Reader>> = LazyLock::new(|| None);

pub fn available() -> bool {
    cfg!(scan_reader)
}

/// Pages already read, so that search and reading on do not start over.
type Page = ([u8; 32], usize, String);
static READ: LazyLock<Mutex<VecDeque<Page>>> = LazyLock::new(Default::default);

fn remembered(key: &[u8; 32], page: usize) -> Option<String> {
    let read = READ.lock().unwrap_or_else(|e| e.into_inner());
    read.iter()
        .find(|(k, p, _)| k == key && *p == page)
        .map(|(_, _, text)| text.clone())
}

fn remember(key: [u8; 32], page: usize, text: &str) {
    let mut read = READ.lock().unwrap_or_else(|e| e.into_inner());
    if read.len() >= REMEMBERED_PAGES {
        read.pop_front();
    }
    read.push_back((key, page, text.to_owned()));
}

fn over(until: Option<Instant>) -> bool {
    until.is_some_and(|until| Instant::now() >= until)
}

/// Damaged files make the picture and PDF libraries panic. That must not end the answer.
fn guarded<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(anyhow!("The file is damaged")))
}

/// The text in a picture, or None when the time is up before it was read.
pub fn picture_text(bytes: &[u8], until: Option<Instant>) -> Result<Option<String>> {
    let key = Sha256::digest(bytes).into();
    if let Some(text) = remembered(&key, 0) {
        return Ok(Some(text));
    }
    if over(until) {
        return Ok(None);
    }
    let text = guarded(|| read_page(&open_picture(bytes)?))?;
    remember(key, 0, &text);
    Ok(Some(text))
}

/// Width and height without reading the whole picture.
pub fn picture_size(bytes: &[u8]) -> Option<(u32, u32)> {
    ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

fn open_picture(bytes: &[u8]) -> Result<RgbImage> {
    let mut decoder = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()
        .context("Could not open this picture")?;
    // Phones save a photo lying down and note which way is up.
    let turned = decoder.orientation();
    let mut picture = DynamicImage::from_decoder(decoder).context("Could not open this picture")?;
    if let Ok(turned) = turned {
        picture.apply_orientation(turned);
    }
    if picture.color().has_alpha() {
        // See-through parts are often black underneath, which would hide black text.
        let mut paper = image::RgbaImage::from_pixel(
            picture.width(),
            picture.height(),
            image::Rgba([255, 255, 255, 255]),
        );
        imageops::overlay(&mut paper, &picture.to_rgba8(), 0, 0);
        picture = paper.into();
    }
    let scale = fit(picture.width(), picture.height(), 3000.0, 1600.0, 8000.0);
    if scale < 1.0 {
        let to = |side: u32| ((side as f64 * scale) as u32).max(1);
        picture = picture.thumbnail_exact(to(picture.width()), to(picture.height()));
    }
    Ok(picture.to_rgb8())
}

/// How much to scale a page so that its long side is `long`. A till receipt is
/// so tall that its text would become too small, so the short side counts too.
fn fit(width: u32, height: u32, long: f64, short: f64, most: f64) -> f64 {
    let (a, b) = (width.max(height) as f64, width.min(height).max(1) as f64);
    (long / a).max(short / b).min(most / a)
}

pub struct PdfText {
    pub text: String,
    /// Scanned pages there was no time for.
    pub unread: Vec<usize>,
}

fn letters_in(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

/// The text of a PDF. Pages that are only pictures are read from the picture.
pub fn pdf_text(bytes: &[u8], until: Option<Instant>) -> Result<PdfText> {
    // Both libraries read the file in their own way; one often copes when the other fails.
    let written = guarded(|| Ok(pdf_extract::extract_text_from_mem_by_pages(bytes)?));
    let whole = |pages: &[String]| PdfText {
        text: pages.concat(),
        unread: Vec::new(),
    };
    let enough = |page: &String| letters_in(page) >= FEW_LETTERS;
    let pdf = match guarded(|| open_pdf(bytes)) {
        Ok(pdf) => pdf,
        Err(error) => return written.map(|pages| whole(&pages)).map_err(|_| error),
    };
    let count = pdf.pages().len();
    let written = written.unwrap_or_default();
    if written.len() >= count && written.iter().all(enough) {
        return Ok(whole(&written));
    }
    let key: [u8; 32] = Sha256::digest(bytes).into();
    let mut out = PdfText {
        text: String::new(),
        unread: Vec::new(),
    };
    let mut noted = false;
    for index in 0..count {
        let page = written.get(index).map(String::as_str).unwrap_or_default();
        if letters_in(page) >= FEW_LETTERS {
            out.text.push_str(page);
            continue;
        }
        let scanned = match remembered(&key, index) {
            Some(text) => text,
            None if !available() || over(until) => {
                out.text.push_str(page);
                out.unread.push(index + 1);
                continue;
            }
            None => {
                // One bad page must not hide the others.
                let text = guarded(|| read_page(&draw_page(&pdf, index)?)).unwrap_or_default();
                remember(key, index, &text);
                text
            }
        };
        if letters_in(&scanned) * 2 > letters_in(page) * 3 {
            let number = index + 1;
            let note = match std::mem::replace(&mut noted, true) {
                true => "",
                false => ": read from a picture, so a letter or digit can be wrong",
            };
            out.text
                .push_str(&format!("\n\n[Page {number}, scanned{note}]\n{scanned}\n"));
        } else {
            out.text.push_str(page);
        }
    }
    Ok(out)
}

fn open_pdf(bytes: &[u8]) -> Result<hayro::hayro_syntax::Pdf> {
    use hayro::hayro_syntax::{LoadPdfError, Pdf};
    Pdf::new(bytes.to_vec()).map_err(|error| match error {
        LoadPdfError::Decryption(_) => {
            anyhow!("This PDF is locked with a password. Save a copy without the password first.")
        }
        LoadPdfError::Invalid => anyhow!("Could not read this PDF. The file is damaged."),
    })
}

fn draw_page(pdf: &hayro::hayro_syntax::Pdf, index: usize) -> Result<RgbImage> {
    let page = pdf.pages().get(index).context("No such page")?;
    let (width, height) = page.render_dimensions();
    if !(width >= 1.0 && height >= 1.0 && width.max(height) < 1.0e6) {
        bail!("This page has no size");
    }
    // 200 dots per inch, as a scanner does, but never so many that memory runs out.
    let long = (width.max(height) as f64 * 200.0 / 72.0).clamp(2300.0, 4000.0);
    let scale = fit(width as u32, height as u32, long, 900.0, 6000.0) as f32;
    let drawn = hayro::render(
        page,
        &hayro::RenderCache::new(),
        &Default::default(),
        &Default::default(),
        &hayro::PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: hayro::vello_cpu::color::palette::css::WHITE,
        },
    );
    let (width, height) = (drawn.width().into(), drawn.height().into());
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for pixel in drawn.data_as_u8_slice().as_chunks::<4>().0 {
        rgb.extend_from_slice(&pixel[..3]);
    }
    RgbImage::from_raw(width, height, rgb).context("Could not draw this page")
}

/// A line of text on the page: its middle, the direction it runs in, and its size.
#[derive(Clone, Debug)]
struct Line {
    x: f64,
    y: f64,
    along: (f64, f64),
    width: f64,
    height: f64,
}

struct Words {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    text: String,
}

impl Words {
    fn left(&self) -> f64 {
        self.x - self.width / 2.0
    }
    fn right(&self) -> f64 {
        self.x + self.width / 2.0
    }
}

fn read_page(page: &RgbImage) -> Result<String> {
    let reader = READER
        .as_ref()
        .context("This version of Keel was built without its scan reader")?;
    let mut turned;
    let mut page = page;
    let mut lines = find_lines(reader, page)?;
    // Most text stands upright: the paper lay sideways in the scanner.
    let long = lines.iter().filter(|l| l.is_long());
    let (all, upright) = long.fold((0.0, 0.0), |(all, upright), l| {
        let up = l.along.1.abs() > l.along.0.abs();
        (all + l.width, upright + if up { l.width } else { 0.0 })
    });
    if upright * 2.0 > all {
        turned = imageops::rotate90(page);
        page = &turned;
        lines = find_lines(reader, page)?;
    }
    // The longest lines tell best whether the page is upside down.
    lines.sort_by(|a, b| b.width.total_cmp(&a.width));
    let sample = &lines[..lines.len().min(5)];
    if average_sureness(reader, page, sample, false)? < CLEAR_TEXT
        && average_sureness(reader, page, sample, true)?
            > average_sureness(reader, page, sample, false)?
    {
        turned = imageops::rotate180(page);
        page = &turned;
        lines = find_lines(reader, page)?;
    }
    let lean = lean(&lines);
    let (sin, cos) = lean.sin_cos();
    let mut words = Vec::new();
    let mut read = Vec::new();
    for line in &lines {
        let (letters, sure) = read_piece(reader, page, line)?;
        if sure >= SURE_TEXT && letters.iter().any(|(letter, _)| *letter != " ") {
            read.push((line, letters));
        }
    }
    settle_look_alikes(&mut read);
    for (line, letters) in read {
        let text: String = letters.iter().map(|(letter, _)| *letter).collect();
        // Straighten the page, so that things next to each other share a height.
        words.push(Words {
            x: line.x * cos + line.y * sin,
            y: line.y * cos - line.x * sin,
            width: line.width,
            height: line.height,
            text: text.trim().to_owned(),
        });
    }
    Ok(in_reading_order(words))
}

/// One digit in a tight strip is hard to read. With some paper around it, it
/// looks more like the lines the reader knows, so the surest of three counts.
fn read_piece(r: &Reader, page: &RgbImage, line: &Line) -> Result<(Vec<Letter>, f32)> {
    let mut best = read_line(r, &cut_out(page, line, false))?;
    if line.is_long() || best.1 > 0.98 {
        return Ok(best);
    }
    for (wider, taller) in [(1.0, 0.0), (1.5, 0.3)] {
        let mut roomy = line.clone();
        roomy.width += line.height * wider;
        roomy.height += line.height * taller;
        let again = read_line(r, &cut_out(page, &roomy, false))?;
        if again.1 > best.1 {
            best = again;
        }
    }
    // More letters than fit there are a stain the reader made something of.
    if best.0.len() as f64 > line.width / line.height * 4.0 + 2.0 {
        best.0.clear();
    }
    // Alone in a cell, a round letter is a zero.
    if let [(letter @ ("o" | "O"), _)] = best.0.as_mut_slice() {
        *letter = "0";
    }
    Ok(best)
}

fn middle(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied().unwrap_or_default()
}

fn average_sureness(r: &Reader, page: &RgbImage, lines: &[Line], flipped: bool) -> Result<f32> {
    let mut sum = 0.0;
    for line in lines {
        sum += read_line(r, &cut_out(page, line, flipped))?.1;
    }
    Ok(sum / lines.len().max(1) as f32)
}

/// The models take colours as blue, green, red, each around zero.
fn model_input(picture: &RgbImage, mean: [f32; 3], spread: [f32; 3]) -> Tensor<f32> {
    let (width, height) = (picture.width() as usize, picture.height() as usize);
    let mut data = vec![0f32; 3 * width * height];
    for (at, pixel) in picture.pixels().enumerate() {
        for channel in 0..3 {
            let value = pixel.0[2 - channel] as f32 / 255.0;
            data[channel * width * height + at] = (value - mean[channel]) / spread[channel];
        }
    }
    Tensor::from_data(&[1, 3, height, width], data)
}

fn find_lines(r: &Reader, page: &RgbImage) -> Result<Vec<Line>> {
    let scale = fit(page.width(), page.height(), 1600.0, 900.0, 4000.0).min(1.0);
    // The finder works on blocks of 32 pixels.
    let blocks = |side: u32| ((side as f64 * scale / 32.0).round() as u32).max(1) * 32;
    let small = imageops::resize(
        page,
        blocks(page.width()),
        blocks(page.height()),
        imageops::FilterType::Triangle,
    );
    let input = model_input(&small, [0.485, 0.456, 0.406], [0.229, 0.224, 0.225]);
    let map: NdTensor<f32, 4> = r
        .finder
        .run_one(input.view().into(), None)?
        .try_into()
        .map_err(|_| anyhow!("The line finder gave an unexpected answer"))?;
    let (height, width) = (map.size(2), map.size(3));
    let stretch = (
        page.width() as f64 / width as f64,
        page.height() as f64 / height as f64,
    );
    Ok(lines_in_map(&map.to_vec(), width, height)
        .into_iter()
        .map(|line| line.stretched(stretch))
        .collect())
}

/// Every connected patch of text pixels is one line.
fn lines_in_map(map: &[f32], width: usize, height: usize) -> Vec<Line> {
    let mut patches = Vec::new();
    let mut seen = vec![false; map.len()];
    for start in 0..map.len() {
        if seen[start] || map[start] <= TEXT_PIXEL {
            continue;
        }
        seen[start] = true;
        let mut open = vec![start];
        let mut rows = std::collections::BTreeMap::<usize, (usize, usize)>::new();
        let (mut sum, mut count) = (0.0, 0usize);
        while let Some(at) = open.pop() {
            let (x, y) = (at % width, at / width);
            sum += map[at];
            count += 1;
            let row = rows.entry(y).or_insert((x, x));
            *row = (row.0.min(x), row.1.max(x));
            for ny in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                for nx in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                    let next = ny * width + nx;
                    if !seen[next] && map[next] > TEXT_PIXEL {
                        seen[next] = true;
                        open.push(next);
                    }
                }
            }
        }
        if count < 12 || sum / (count as f32) < SURE_LINE {
            continue;
        }
        let corners = rows.into_iter().flat_map(|(y, (left, right))| {
            let (left, right) = (left as f64, right as f64 + 1.0);
            [y as f64, y as f64 + 1.0]
                .into_iter()
                .flat_map(move |y| [(left, y), (right, y)])
        });
        patches.push(outline(corners.collect()));
    }
    let mut lines: Vec<Line> = patches.iter().filter_map(|p| smallest_box(p)).collect();
    // A lone digit is taller than wide and says nothing about the way it runs.
    // Such short pieces follow the page.
    let lean = lean(&lines);
    let across = lines.iter().filter(|l| l.is_long());
    let (level, upright): (Vec<&Line>, Vec<&Line>) =
        across.partition(|l| l.along.0.abs() >= l.along.1.abs());
    let length = |lines: &[&Line]| lines.iter().map(|l| l.width).sum::<f64>();
    if length(&level) >= length(&upright) {
        for (line, patch) in lines.iter_mut().zip(&patches) {
            if !line.is_long() || line.along.1.abs() > line.along.0.abs() && !line.is_very_long() {
                *line = box_along(patch, (lean.cos(), lean.sin()));
            }
        }
    }
    lines.retain(|line| line.width.min(line.height) >= 2.0);
    for line in &mut lines {
        let grow = line.width * line.height * GROW / (line.width + line.height);
        line.width += grow;
        line.height += grow;
    }
    lines
}

/// The way most level lines lean, as an angle.
fn lean(lines: &[Line]) -> f64 {
    let level = lines
        .iter()
        .filter(|l| l.is_long() && l.along.0.abs() >= l.along.1.abs());
    middle(level.map(|l| l.along.1.atan2(l.along.0)).collect())
}

type Point = (f64, f64);

/// The corners of the tightest shape around some points.
fn outline(mut points: Vec<Point>) -> Vec<Point> {
    points.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    points.dedup();
    let turns_left =
        |o: Point, a: Point, b: Point| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0) > 0.0;
    // Once along one side, once back along the other.
    let mut outline: Vec<Point> = Vec::new();
    for _ in 0..2 {
        let from = outline.len();
        for &point in &points {
            while outline.len() > from + 1
                && !turns_left(
                    outline[outline.len() - 2],
                    outline[outline.len() - 1],
                    point,
                )
            {
                outline.pop();
            }
            outline.push(point);
        }
        outline.pop();
        points.reverse();
    }
    outline
}

/// The smallest tilted box around an outline.
fn smallest_box(outline: &[Point]) -> Option<Line> {
    let next = outline.iter().cycle().skip(1);
    let sides = outline.iter().zip(next).filter_map(|(a, b)| {
        let length = (b.0 - a.0).hypot(b.1 - a.1);
        (length > 0.0).then(|| box_along(outline, ((b.0 - a.0) / length, (b.1 - a.1) / length)))
    });
    sides
        .min_by(|a, b| (a.width * a.height).total_cmp(&(b.width * b.height)))
        .map(Line::the_way_text_runs)
}

/// The box around an outline that runs in this direction.
fn box_along(outline: &[Point], (ux, uy): Point) -> Line {
    let (mut left, mut right) = (f64::MAX, f64::MIN);
    let (mut top, mut bottom) = (f64::MAX, f64::MIN);
    for &(x, y) in outline {
        let (across, down) = (x * ux + y * uy, y * ux - x * uy);
        (left, right) = (left.min(across), right.max(across));
        (top, bottom) = (top.min(down), bottom.max(down));
    }
    let (cx, cy) = ((left + right) / 2.0, (top + bottom) / 2.0);
    Line {
        x: cx * ux - cy * uy,
        y: cx * uy + cy * ux,
        along: (ux, uy),
        width: right - left,
        height: bottom - top,
    }
}

impl Line {
    /// Long enough to show which way it runs.
    fn is_long(&self) -> bool {
        self.width > self.height * 3.0
    }

    /// Too long to be a digit or two: text written upwards along an edge.
    fn is_very_long(&self) -> bool {
        self.width > self.height * 5.0
    }

    /// Text runs along the long side: to the right, or upwards when it is upright.
    fn the_way_text_runs(mut self) -> Self {
        let (ux, uy) = self.along;
        let nearly_square = self.width.max(self.height) <= self.width.min(self.height) * 1.5;
        if (nearly_square && ux.abs() < uy.abs()) || (!nearly_square && self.height > self.width) {
            self.along = (-uy, ux);
            std::mem::swap(&mut self.width, &mut self.height);
        }
        let (ux, uy) = self.along;
        let backwards = if ux.abs() >= uy.abs() {
            ux < 0.0
        } else {
            uy > 0.0
        };
        if backwards {
            self.along = (-ux, -uy);
        }
        self
    }

    /// From the finder's small map to the page.
    fn stretched(mut self, (sx, sy): (f64, f64)) -> Self {
        let (ux, uy) = self.along;
        let along = (ux * sx).hypot(uy * sy);
        let down = (uy * sx).hypot(ux * sy);
        self.x *= sx;
        self.y *= sy;
        self.width *= along;
        self.height *= down;
        self.along = (ux * sx / along, uy * sy / along);
        self
    }
}

/// The line as a straight strip.
fn cut_out(page: &RgbImage, line: &Line, flipped: bool) -> RgbImage {
    let strip = STRIP as f64;
    let width = ((strip * line.width / line.height).round() as u32).clamp(16, 3200);
    let (step_x, step_y) = (line.width / width as f64, line.height / strip);
    let turn = if flipped { -1.0 } else { 1.0 };
    let (ux, uy) = (line.along.0 * turn, line.along.1 * turn);
    // Large text shrinks: average several points instead of skipping over thin strokes.
    let points = (step_y.ceil() as u32).clamp(1, 4);
    let (last_x, last_y) = (page.width() as i64 - 1, page.height() as i64 - 1);
    let raw = page.as_raw();
    RgbImage::from_fn(width, STRIP, |x, y| {
        let mut sum = [0f64; 3];
        for j in 0..points {
            for i in 0..points {
                let part = |n: u32| (n as f64 + 0.5) / points as f64;
                let across = (x as f64 + part(i)) * step_x - line.width / 2.0;
                let down = (y as f64 + part(j)) * step_y - line.height / 2.0;
                let px = line.x + ux * across - uy * down - 0.5;
                let py = line.y + uy * across + ux * down - 0.5;
                let (fx, fy) = (px.floor(), py.floor());
                let (dx, dy) = (px - fx, py - fy);
                for (ox, oy, weight) in [
                    (0, 0, (1.0 - dx) * (1.0 - dy)),
                    (1, 0, dx * (1.0 - dy)),
                    (0, 1, (1.0 - dx) * dy),
                    (1, 1, dx * dy),
                ] {
                    let ix = (fx as i64 + ox).clamp(0, last_x);
                    let iy = (fy as i64 + oy).clamp(0, last_y);
                    let at = ((iy * (last_x + 1) + ix) * 3) as usize;
                    for channel in 0..3 {
                        sum[channel] += raw[at + channel] as f64 * weight;
                    }
                }
            }
        }
        image::Rgb(sum.map(|value| (value / (points * points) as f64).round() as u8))
    })
}

/// A letter, and the more common one it may have been.
type Letter = (&'static str, Option<&'static str>);

/// Letters that look the same on a poor scan: dots, a line, or a wave above.
const LOOK_ALIKES: [(&str, &[&str]); 4] = [
    ("āăãą", &["ä", "å"]),
    ("ĀĂÃĄ", &["Ä", "Å"]),
    ("ōŏõő", &["ö"]),
    ("ŌŎÕŐ", &["Ö"]),
];

/// The letter it may have been, if the reader thought of it too.
fn doubt(r: &Reader, letter: &str, chances: &[f32]) -> Option<&'static str> {
    let (_, common) = LOOK_ALIKES.iter().find(|(rare, _)| rare.contains(letter))?;
    // Some letters are in the reader's table twice, and it uses only one of them.
    let chance = |letter: &str| {
        let both = r.letters.iter().zip(chances).filter(|(l, _)| **l == letter);
        both.map(|(_, chance)| *chance).fold(0.0, f32::max)
    };
    common
        .iter()
        .copied()
        .filter(|letter| chance(letter) > 0.02)
        .max_by(|a, b| chance(a).total_cmp(&chance(b)))
}

/// Where "ä" is the usual letter, a lone "ā" was a poor "ä". A Latvian page keeps its "ā".
fn settle_look_alikes(lines: &mut [(&Line, Vec<Letter>)]) {
    for (rare, common) in LOOK_ALIKES {
        let count = |any: &dyn Fn(&str) -> bool| {
            let letters = lines.iter().flat_map(|(_, letters)| letters);
            letters.filter(|(letter, _)| any(letter)).count()
        };
        // Capitals are few, so the small letters count for them too.
        let common_seen =
            count(&|l| common.contains(&l.to_uppercase().as_str()) || common.contains(&l));
        let rare_seen = count(&|l| rare.contains(l));
        if rare_seen == 0 || common_seen <= rare_seen {
            continue;
        }
        for (letter, other) in lines.iter_mut().flat_map(|(_, letters)| letters) {
            if let (true, Some(other)) = (rare.contains(*letter), *other) {
                *letter = other;
            }
        }
    }
}

/// The letters in a strip, and how sure the reader is from 0 to 1.
fn read_line(r: &Reader, strip: &RgbImage) -> Result<(Vec<Letter>, f32)> {
    let input = model_input(strip, [0.5; 3], [0.5; 3]);
    let answer: NdTensor<f32, 3> = r
        .reader
        .run_one(input.view().into(), None)?
        .try_into()
        .map_err(|_| anyhow!("The line reader gave an unexpected answer"))?;
    let choices = answer.size(2);
    if choices != r.letters.len() {
        bail!("The line reader and its letters do not belong together");
    }
    let (mut text, mut sure) = (Vec::new(), 0.0);
    let mut last = 0;
    for step in answer.to_vec().chunks_exact(choices) {
        let (best, value) = step
            .iter()
            .copied()
            .enumerate()
            .fold((0, f32::MIN), |a, b| if b.1 > a.1 { b } else { a });
        // The same letter in a row is one letter; choice 0 stands between two.
        if best != last && best != 0 {
            let letter = r.letters[best];
            text.push((letter, doubt(r, letter, step)));
            sure += value;
        }
        last = best;
    }
    let sure = sure / text.len().max(1) as f32;
    Ok((text, sure))
}

/// Top to bottom, but one column of running text after the other.
fn in_reading_order(mut words: Vec<Words>) -> String {
    words.sort_by(|a, b| a.y.total_cmp(&b.y));
    let mut rows: Vec<Vec<Words>> = Vec::new();
    for word in words {
        match rows.last_mut() {
            Some(row)
                if (middle(row.iter().map(|w| w.y).collect()) - word.y).abs()
                    < row[0].height.min(word.height) * 0.45 =>
            {
                row.push(word)
            }
            _ => rows.push(vec![word]),
        }
    }
    for row in &mut rows {
        row.sort_by(|a, b| a.x.total_cmp(&b.x));
    }
    let mut out = String::new();
    let mut at = 0;
    while at < rows.len() {
        if let Some((gap, end)) = columns_from(&rows, at) {
            for left in [true, false] {
                for row in &rows[at..end] {
                    let part: Vec<&Words> = row.iter().filter(|w| (w.x < gap) == left).collect();
                    push_row(&mut out, &part);
                }
            }
            at = end;
        } else {
            push_row(&mut out, &rows[at].iter().collect::<Vec<_>>());
            at += 1;
        }
    }
    out.trim_end().to_owned()
}

fn push_row(out: &mut String, row: &[&Words]) {
    for (i, word) in row.iter().enumerate() {
        if i > 0 {
            let space = word.left() - row[i - 1].right();
            out.push_str(if space > word.height { " | " } else { " " });
        }
        out.push_str(&word.text);
    }
    if !row.is_empty() {
        out.push('\n');
    }
}

/// Two columns of running text start at this row: where the gap is, and the row
/// after the last. A table has short cells and is read row by row instead.
fn columns_from(rows: &[Vec<Words>], from: usize) -> Option<(f64, usize)> {
    let first = &rows[from];
    let [left, right] = first.as_slice() else {
        return None;
    };
    let (mut gap_from, mut gap_to) = (left.right(), right.left());
    let mut end = from;
    let (mut sides, mut letters) = ([0usize; 2], [0usize; 2]);
    for (at, row) in rows.iter().enumerate().skip(from) {
        // Something else begins after a wide space.
        if at > from && row[0].y - rows[at - 1][0].y > row[0].height * 3.0 {
            break;
        }
        let gap = (gap_from + gap_to) / 2.0;
        let (mut a, mut b) = (gap_from, gap_to);
        for word in row {
            if word.x < gap {
                a = a.max(word.right());
            } else {
                b = b.min(word.left());
            }
        }
        if b - a < row[0].height * 0.3 {
            break;
        }
        (gap_from, gap_to) = (a, b);
        for word in row {
            let side = usize::from(word.x >= gap);
            sides[side] += 1;
            letters[side] += word.text.chars().count();
        }
        end += 1;
    }
    let running_text = (0..2).all(|side| sides[side] >= 3 && letters[side] >= sides[side] * 22);
    running_text.then_some(((gap_from + gap_to) / 2.0, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(x: f64, y: f64, text: &str) -> Words {
        Words {
            x,
            y,
            width: text.chars().count() as f64 * 10.0,
            height: 20.0,
            text: text.into(),
        }
    }

    #[test]
    fn a_table_is_read_by_row_and_running_text_by_column() {
        let table = in_reading_order(vec![
            word(400.0, 11.0, "4,95"),
            word(60.0, 10.0, "Ruuvi"),
            word(60.0, 40.0, "Lauta"),
            word(400.0, 39.0, "3,90"),
        ]);
        assert_eq!(table, "Ruuvi | 4,95\nLauta | 3,90");

        let mut words = vec![word(300.0, 0.0, "Uusi koulu aseman viereen")];
        for row in 0..4 {
            let y = 40.0 + row as f64 * 30.0;
            words.push(word(150.0, y, &format!("left column line number {row}")));
            words.push(word(500.0, y, &format!("right column line number {row}")));
        }
        let text = in_reading_order(words);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 9);
        assert_eq!(lines[4], "left column line number 3");
        assert_eq!(lines[5], "right column line number 0");
    }

    #[test]
    fn a_poor_a_with_dots_is_settled_by_the_rest_of_the_page() {
        let line = Line {
            x: 0.0,
            y: 0.0,
            along: (1.0, 0.0),
            width: 1.0,
            height: 1.0,
        };
        let read = |letters: &[Letter]| {
            let mut lines = vec![(&line, letters.to_vec())];
            settle_look_alikes(&mut lines);
            lines[0].1.iter().map(|(l, _)| *l).collect::<String>()
        };
        let doubtful = ("ā", Some("ä"));
        assert_eq!(read(&[("ä", None), ("ä", None), doubtful]), "äää");
        assert_eq!(read(&[doubtful, doubtful, ("ä", None)]), "āāä");
        assert_eq!(read(&[("ä", None), ("ä", None), ("ā", None)]), "ääā");
    }

    #[test]
    fn a_lone_digit_follows_the_page_instead_of_its_own_shape() {
        // A long line and a narrow upright patch, as the finder marks "Ruuvi 5x70" and "1".
        let (width, height) = (200, 60);
        let mut map = vec![0.0f32; width * height];
        for y in 0..height {
            for x in 0..width {
                let line = (10..120).contains(&x) && (20..30).contains(&y);
                let digit = (160..163).contains(&x) && (18..32).contains(&y);
                map[y * width + x] = f32::from(line || digit);
            }
        }
        let lines = lines_in_map(&map, width, height);
        assert_eq!(lines.len(), 2);
        for line in lines {
            assert!(line.along.0 > 0.99, "{line:?}");
        }
    }

    #[cfg(scan_reader)]
    #[test]
    fn a_scanned_page_that_lies_upside_down_is_read_after_an_ordinary_one() {
        let offer = include_bytes!("../fixtures/scans/offer.pdf");
        // Without time, the page is named instead of being left out in silence.
        let hurried = pdf_text(offer, Some(Instant::now())).unwrap();
        assert_eq!(hurried.unread, [2]);
        assert!(hurried.text.contains("ordinary text"));

        let pdf = pdf_text(offer, None).unwrap();
        assert!(pdf.unread.is_empty());
        let (first, second) = pdf.text.split_once("[Page 2, scanned").unwrap();
        assert!(first.contains("ordinary text from a word processor"));
        for expected in [
            "Mäkelän Työkalu Oy",
            "Tarjous 4821, päivätty 3.12.2026",
            "Suodatin | 1 | 12,50 | 12,50",
            "Yhteensä 186,30 €",
        ] {
            assert!(second.contains(expected), "{expected} not in {second}");
        }
        // Read once, it comes back at once.
        let again = pdf_text(offer, Some(Instant::now())).unwrap();
        assert_eq!(again.text, pdf.text);
    }

    #[test]
    fn files_that_are_not_pictures_or_pdfs_are_refused() {
        assert!(picture_text(b"not a picture", None).is_err());
        assert!(pdf_text(b"%PDF-1.4 not really", None).is_err());
    }
}
