//! Borderless table recognition with SLANet_plus.
//!
//! The table structure model runs on the union of the OCR text blocks and
//! predicts an HTML-like token stream plus one bounding box per cell. Text
//! blocks are matched to those cells, the structure is mapped onto a logical
//! grid, and the grid is rendered as a Markdown table. Anything that does not
//! look like a table falls back to the caller's plain-text joining.

use crate::capture::Crop;
use crate::ocr::TextBlock;
use ort::{environment::Environment, session::Session, value::Tensor};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

// Shared ONNX Runtime plus the SLANet_plus model; optional, next to the OCR
// package.
pub(crate) const FILES: [&str; 2] = ["onnxruntime.dll", "models/slanet-plus.onnx"];
const SIDE: usize = 488;
const MAX_ROWS: usize = 80;
const MAX_COLS: usize = 40;
const PADDING: i64 = 12;
// Cells longer than this are prose columns, not table cells.
const MAX_AVERAGE_CELL: usize = 50;
// Symbols whose presence in OCR text marks a line as math, not table matter.
const MARKS: [char; 17] = [
    '=', '±', '≈', '≤', '≥', '≠', '∞', '√', '∫', '∑', '∏', '∂', '→', '∈', '∪', '∩', '−',
];

struct Engine {
    _environment: Arc<Environment>,
    session: Session,
    vocab: Vec<String>,
}

// The ONNX Runtime library is process-global, so one cache keyed by the
// directory it was loaded from is enough.
static ENGINE: Mutex<Option<(PathBuf, Engine)>> = Mutex::new(None);
static ENABLED: AtomicBool = AtomicBool::new(true);

/// Turns table recognition on or off. Off skips the model entirely and
/// releases a loaded one, so slower machines never pay for it.
pub(crate) fn configure(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
    if !enabled {
        release();
    }
}

pub(crate) fn installed(directory: &Path) -> bool {
    FILES.iter().all(|name| is_file(&directory.join(name)))
}

/// Loads the model into the shared ONNX Runtime ahead of the first capture.
pub(crate) fn prewarm(directory: &Path) {
    if !ENABLED.load(Ordering::Relaxed) || !installed(directory) {
        return;
    }
    let dll = directory.join(FILES[0]);
    let model = directory.join(FILES[1]);
    if let Err(error) = loaded(directory, &dll, &model) {
        crate::ocr_health::log(&format!("table prewarm: {error}"));
    }
}

/// Frees the session when the feature is turned off.
pub(crate) fn release() {
    let previous = ENGINE.lock().ok().and_then(|mut engine| engine.take());
    drop(previous);
}

pub(crate) fn compose(crop: &Crop, directory: &Path, blocks: &[TextBlock]) -> Option<String> {
    compose_with(crop, directory, blocks, false)
}

/// The popup's mode switch may ask for the table model on a selection the
/// routing gate would normally send elsewhere.
pub(crate) fn compose_forced(crop: &Crop, directory: &Path, blocks: &[TextBlock]) -> Option<String> {
    compose_with(crop, directory, blocks, true)
}

fn compose_with(
    crop: &Crop,
    directory: &Path,
    blocks: &[TextBlock],
    forced: bool,
) -> Option<String> {
    if !ENABLED.load(Ordering::Relaxed) || (!forced && !candidate(blocks)) {
        return None;
    }
    if !installed(directory) {
        return None;
    }
    let dll = directory.join(FILES[0]);
    let model = directory.join(FILES[1]);
    let sub = region(crop, blocks)?;
    match infer(directory, &dll, &model, crop, sub) {
        Ok(decoded) => render(blocks, &decoded),
        Err(error) => {
            crate::ocr_health::log(&format!("table structure model: {error}"));
            None
        }
    }
}

fn is_file(path: &Path) -> bool {
    path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
}

// Cheap geometry gate: at least two rows and two columns of text before the
// model is worth running. Real validation happens on the decoded grid.
fn candidate(blocks: &[TextBlock]) -> bool {
    // A grid of formula blocks can pass the geometry checks below; keep
    // math-marked text out of the table model.
    let text = blocks
        .iter()
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if blocks.len() < 4 || text.chars().any(|c| MARKS.contains(&c)) {
        return false;
    }
    let mut heights: Vec<f32> = blocks
        .iter()
        .map(|b| (b.bottom - b.y) as f32)
        .filter(|h| *h > 0.0)
        .collect();
    if heights.len() < 3 {
        return false;
    }
    heights.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = heights[heights.len() / 2];
    if median < 4.0 {
        return false;
    }
    let mut centers: Vec<f32> = blocks
        .iter()
        .map(|b| (b.y + b.bottom) as f32 / 2.0)
        .collect();
    centers.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut row_sizes: Vec<usize> = Vec::new();
    let mut anchor = f32::NEG_INFINITY;
    for center in centers {
        if center - anchor > median * 0.6 {
            row_sizes.push(1);
            anchor = center;
        } else if let Some(last) = row_sizes.last_mut() {
            *last += 1;
        }
    }
    if row_sizes.len() < 2 || !row_sizes.iter().any(|&n| n >= 2) {
        return false;
    }
    let mut lefts: Vec<f32> = blocks.iter().map(|b| b.x as f32).collect();
    lefts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut columns = 1;
    let mut anchor = lefts[0];
    for left in lefts.into_iter().skip(1) {
        if left - anchor > 24.0 {
            columns += 1;
            anchor = left;
        }
    }
    columns >= 2
}

#[derive(Clone, Copy)]
struct Sub {
    left: usize,
    top: usize,
    width: usize,
    height: usize,
}

fn region(crop: &Crop, blocks: &[TextBlock]) -> Option<Sub> {
    let left = blocks.iter().map(|b| b.x).min()? - PADDING;
    let top = blocks.iter().map(|b| b.y).min()? - PADDING;
    let right = blocks.iter().map(|b| b.right).max()? + PADDING + 1;
    let bottom = blocks.iter().map(|b| b.bottom).max()? + PADDING + 1;
    let left = left.max(0) as usize;
    let top = top.max(0) as usize;
    let right = (right.max(0) as usize).min(crop.width as usize);
    let bottom = (bottom.max(0) as usize).min(crop.height as usize);
    let width = right.saturating_sub(left);
    let height = bottom.saturating_sub(top);
    (width >= 16 && height >= 16).then_some(Sub {
        left,
        top,
        width,
        height,
    })
}

fn loaded(directory: &Path, dll: &Path, model: &Path) -> Result<(), String> {
    let mut cache = ENGINE
        .lock()
        .map_err(|_| "table engine lock is poisoned".to_string())?;
    let stale = cache
        .as_ref()
        .map(|(path, _)| path != directory)
        .unwrap_or(true);
    if !stale {
        return Ok(());
    }
    let environment = crate::onnx::environment(dll)?;
    let session = crate::onnx::session(environment.as_ref(), model, 2)?;
    let vocab: Vec<String> = session
        .metadata()
        .map_err(|e| e.to_string())?
        .custom("character")
        .ok_or("model has no character vocabulary")?
        .lines()
        .map(str::to_string)
        .collect();
    if vocab.is_empty() {
        return Err("the table model vocabulary is empty".into());
    }
    *cache = Some((
        directory.to_path_buf(),
        Engine {
            _environment: environment,
            session,
            vocab,
        },
    ));
    Ok(())
}

fn infer(
    directory: &Path,
    dll: &Path,
    model: &Path,
    crop: &Crop,
    sub: Sub,
) -> Result<Decoded, String> {
    loaded(directory, dll, model)?;
    let mut cache = ENGINE
        .lock()
        .map_err(|_| "table engine lock is poisoned".to_string())?;
    let (_, engine) = cache.as_mut().expect("engine was initialized above");
    let (input, base) = pixels(crop, sub);
    let tensor = Tensor::from_array(([1usize, 3, SIDE, SIDE], input.into_boxed_slice()))
        .map_err(|e| e.to_string())?;
    let outputs = engine
        .session
        .run(ort::inputs!["x" => tensor])
        .map_err(|e| e.to_string())?;
    let (bbox_shape, bbox_data) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|e| e.to_string())?;
    let (prob_shape, prob_data) = outputs[1]
        .try_extract_tensor::<f32>()
        .map_err(|e| e.to_string())?;
    if bbox_shape.len() != 3 || prob_shape.len() != 3 {
        return Err("unexpected table model outputs".into());
    }
    let sequence = prob_shape[1] as usize;
    let classes = prob_shape[2] as usize;
    if bbox_shape[1] as usize != sequence || bbox_shape[2] as usize != 8 {
        return Err("mismatched table model outputs".into());
    }
    let mut ids = Vec::with_capacity(sequence);
    let mut scores = Vec::with_capacity(sequence);
    for index in 0..sequence {
        let row = &prob_data[index * classes..(index + 1) * classes];
        let (id, &score) = row
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
            .expect("non-empty class row");
        ids.push(id);
        scores.push(score);
    }
    let boxes: Vec<[f32; 8]> = bbox_data
        .chunks_exact(8)
        .take(sequence)
        .map(|chunk| {
            let mut points = [0f32; 8];
            points.copy_from_slice(chunk);
            points
        })
        .collect();
    Ok(decode(
        &engine.vocab,
        &ids,
        &scores,
        &boxes,
        base,
        (sub.left as f32, sub.top as f32),
    ))
}

// Bilinear resize of the sub-region to 488x488, ImageNet normalization on
// BGR order (the reference pipeline reads frames with OpenCV), zero padding
// to the top-left corner, then CHW.
fn pixels(crop: &Crop, sub: Sub) -> (Vec<f32>, f32) {
    let mut input = vec![0f32; 3 * SIDE * SIDE];
    let ratio = SIDE as f32 / sub.width.max(sub.height) as f32;
    let width = ((sub.width as f32 * ratio) as usize).max(1).min(SIDE);
    let height = ((sub.height as f32 * ratio) as usize).max(1).min(SIDE);
    let x_rate = sub.width as f32 / width as f32;
    let y_rate = sub.height as f32 / height as f32;
    for y in 0..height {
        let sy = ((y as f32 + 0.5) * y_rate - 0.5).max(0.0);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(sub.height - 1);
        let fy = sy - y0 as f32;
        for x in 0..width {
            let sx = ((x as f32 + 0.5) * x_rate - 0.5).max(0.0);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(sub.width - 1);
            let fx = sx - x0 as f32;
            let sample = |px: usize, py: usize| -> (f32, f32, f32) {
                let offset = ((sub.top + py) * crop.width as usize + sub.left + px) * 4;
                let p = &crop.rgba[offset..offset + 4];
                (p[0] as f32, p[1] as f32, p[2] as f32)
            };
            let (r00, g00, b00) = sample(x0, y0);
            let (r10, g10, b10) = sample(x1, y0);
            let (r01, g01, b01) = sample(x0, y1);
            let (r11, g11, b11) = sample(x1, y1);
            let mix = |a: f32, b: f32, c: f32, d: f32| {
                (a * (1.0 - fx) + b * fx) * (1.0 - fy) + (c * (1.0 - fx) + d * fx) * fy
            };
            let r = mix(r00, r10, r01, r11);
            let g = mix(g00, g10, g01, g11);
            let b = mix(b00, b10, b01, b11);
            let index = y * SIDE + x;
            input[index] = (b / 255.0 - 0.485) / 0.229;
            input[SIDE * SIDE + index] = (g / 255.0 - 0.456) / 0.224;
            input[2 * SIDE * SIDE + index] = (r / 255.0 - 0.406) / 0.225;
        }
    }
    (input, sub.width.max(sub.height) as f32)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Rect {
    fn width(self) -> f32 {
        self.right - self.left
    }

    fn height(self) -> f32 {
        self.bottom - self.top
    }

    fn intersection(self, other: Rect) -> f32 {
        let width = self.right.min(other.right) - self.left.max(other.left);
        let height = self.bottom.min(other.bottom) - self.top.max(other.top);
        if width > 0.0 && height > 0.0 {
            width * height
        } else {
            0.0
        }
    }

    fn iou(self, other: Rect) -> f32 {
        let overlap = self.intersection(other);
        let union = self.width() * self.height() + other.width() * other.height() - overlap;
        if union > 0.0 {
            overlap / union
        } else {
            0.0
        }
    }
}

struct Decoded {
    tokens: Vec<String>,
    // One entry per `<td>` token, in cell order.
    boxes: Vec<Option<Rect>>,
    score: f32,
}

fn is_cell(token: &str) -> bool {
    matches!(token, "<td>" | "<td" | "<td></td>")
}

fn cell_rect(points: &[f32; 8], base: f32, offset: (f32, f32)) -> Rect {
    let xs = [points[0], points[2], points[4], points[6]].map(|v| v * base + offset.0);
    let ys = [points[1], points[3], points[5], points[7]].map(|v| v * base + offset.1);
    Rect {
        left: xs.iter().copied().fold(f32::INFINITY, f32::min),
        top: ys.iter().copied().fold(f32::INFINITY, f32::min),
        right: xs.iter().copied().fold(f32::NEG_INFINITY, f32::max),
        bottom: ys.iter().copied().fold(f32::NEG_INFINITY, f32::max),
    }
}

fn decode(
    vocab: &[String],
    ids: &[usize],
    scores: &[f32],
    boxes: &[[f32; 8]],
    base: f32,
    offset: (f32, f32),
) -> Decoded {
    let eos = vocab.len() + 1;
    let mut tokens = Vec::new();
    let mut rects = Vec::new();
    let mut total = 0.0;
    for (index, &id) in ids.iter().enumerate() {
        if index > 0 && id == eos {
            break;
        }
        if id == 0 || id == eos {
            continue;
        }
        let Some(token) = vocab.get(id - 1) else {
            continue;
        };
        if is_cell(token) {
            let rect = cell_rect(&boxes[index], base, offset);
            rects.push((rect.width() > 0.5 && rect.height() > 0.5).then_some(rect));
        }
        tokens.push(token.clone());
        total += scores[index];
    }
    let score = if tokens.is_empty() {
        0.0
    } else {
        total / tokens.len() as f32
    };
    Decoded {
        tokens,
        boxes: rects,
        score,
    }
}

struct Cell {
    row: usize,
    column: usize,
    rect: Option<Rect>,
}

// Maps the token stream onto logical grid coordinates, honoring colspan and
// rowspan the same way RapidTable does.
fn grid(tokens: &[String], boxes: &[Option<Rect>]) -> Option<(Vec<Cell>, usize, usize)> {
    let mut cells = Vec::new();
    let mut occupied: HashSet<(usize, usize)> = HashSet::new();
    let mut row = 0;
    let mut column = 0;
    let mut rows = 0;
    let mut columns = 0;
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        if token == "<tr>" {
            column = 0;
        } else if token == "</tr>" {
            row += 1;
        } else if token.starts_with("<td") {
            let mut row_span = 1;
            let mut column_span = 1;
            let mut probe = index;
            if token != "<td></td>" {
                probe += 1;
                while probe < tokens.len() && !tokens[probe].starts_with('>') {
                    let attribute = tokens[probe].trim();
                    if let Some(value) = attribute.strip_prefix("colspan=") {
                        column_span = value.trim_matches('"').parse().unwrap_or(1);
                    } else if let Some(value) = attribute.strip_prefix("rowspan=") {
                        row_span = value.trim_matches('"').parse().unwrap_or(1);
                    }
                    probe += 1;
                }
            }
            index = probe;
            while occupied.contains(&(row, column)) {
                column += 1;
            }
            let last_row = row + row_span - 1;
            let last_column = column + column_span - 1;
            if last_row >= MAX_ROWS || last_column >= MAX_COLS {
                return None;
            }
            for r in row..=last_row {
                for c in column..=last_column {
                    occupied.insert((r, c));
                }
            }
            let cell_index = cells.len();
            cells.push(Cell {
                row,
                column,
                rect: boxes.get(cell_index).copied().flatten(),
            });
            rows = rows.max(last_row + 1);
            columns = columns.max(last_column + 1);
            column += column_span;
        }
        index += 1;
    }
    if cells.len() != boxes.len() || rows == 0 || columns == 0 {
        return None;
    }
    Some((cells, rows, columns))
}

fn render(blocks: &[TextBlock], decoded: &Decoded) -> Option<String> {
    let (cells, rows, columns) = grid(&decoded.tokens, &decoded.boxes)?;
    let table_top = cells
        .iter()
        .filter_map(|c| c.rect)
        .map(|r| r.top)
        .fold(f32::INFINITY, f32::min);
    if !table_top.is_finite() {
        return None;
    }
    let mut order: Vec<usize> = (0..blocks.len()).collect();
    order.sort_by_key(|&i| (blocks[i].y, blocks[i].x));
    let mut filled = vec![String::new(); cells.len()];
    let mut used = vec![false; blocks.len()];
    for &i in &order {
        let block = &blocks[i];
        let rect = Rect {
            left: block.x as f32,
            top: block.y as f32,
            right: block.right as f32,
            bottom: block.bottom as f32,
        };
        if rect.bottom < table_top {
            continue;
        }
        let mut best: Option<(usize, f32)> = None;
        for (cell_index, cell) in cells.iter().enumerate() {
            let Some(cell_rect) = cell.rect else {
                continue;
            };
            let iou = rect.iou(cell_rect);
            if best.map_or(true, |(_, best_iou)| iou > best_iou) {
                best = Some((cell_index, iou));
            }
        }
        if let Some((cell_index, iou)) = best {
            if iou > 1e-6 {
                let cell = &mut filled[cell_index];
                if !cell.is_empty() {
                    cell.push(' ');
                }
                cell.push_str(&block.text);
                used[i] = true;
            }
        }
    }
    let text_cells = filled.iter().filter(|text| !text.is_empty()).count();
    let matched: usize = filled.iter().map(|text| text.chars().count()).sum();
    let total: usize = blocks.iter().map(|b| b.text.chars().count()).sum();
    if rows < 2
        || columns < 2
        || text_cells < 3
        || rows * columns < 4
        || decoded.score < 0.5
        || (matched as f32) < total as f32 * 0.6
        || matched > MAX_AVERAGE_CELL * text_cells
    {
        return None;
    }
    let table_bottom = cells
        .iter()
        .filter_map(|c| c.rect)
        .map(|r| r.bottom)
        .fold(f32::NEG_INFINITY, f32::max);
    let mut before = Vec::new();
    let mut after = Vec::new();
    for &i in &order {
        if used[i] {
            continue;
        }
        let block = &blocks[i];
        let center = (block.y + block.bottom) as f32 / 2.0;
        if center < table_top {
            before.push(block.text.as_str());
        } else if center > table_bottom {
            after.push(block.text.as_str());
        } else {
            after.push(block.text.as_str());
        }
    }
    let mut markdown = vec![vec![String::new(); columns]; rows];
    for (index, cell) in cells.iter().enumerate() {
        markdown[cell.row][cell.column] = escape(&filled[index]);
    }
    let mut lines = Vec::with_capacity(rows + 1);
    lines.push(row_line(&markdown[0]));
    lines.push(format!("|{}", " --- |".repeat(columns)));
    for line in &markdown[1..] {
        lines.push(row_line(line));
    }
    let mut text = String::new();
    if !before.is_empty() {
        text.push_str(&before.join("\n"));
        text.push_str("\n\n");
    }
    text.push_str(&lines.join("\n"));
    if !after.is_empty() {
        text.push_str("\n\n");
        text.push_str(&after.join("\n"));
    }
    Some(text)
}

fn row_line(cells: &[String]) -> String {
    format!("| {} |", cells.join(" | "))
}

fn escape(text: &str) -> String {
    text.replace('\r', " ").replace('\n', " ").replace('|', "\\|")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(x: i64, y: i64, right: i64, bottom: i64, text: &str) -> TextBlock {
        TextBlock {
            x,
            y,
            right,
            bottom,
            text: text.into(),
        }
    }

    fn tokens(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn gate_accepts_a_text_grid() {
        let blocks = vec![
            block(0, 0, 40, 12, "a"),
            block(100, 0, 140, 12, "b"),
            block(0, 30, 40, 42, "c"),
            block(100, 30, 140, 42, "d"),
        ];
        assert!(candidate(&blocks));
    }

    #[test]
    fn gate_rejects_a_single_column() {
        let blocks = vec![
            block(0, 0, 200, 12, "a"),
            block(0, 20, 200, 32, "b"),
            block(0, 40, 200, 52, "c"),
            block(0, 60, 200, 72, "d"),
        ];
        assert!(!candidate(&blocks));
    }

    #[test]
    fn gate_rejects_formula_grids() {
        let blocks = vec![
            block(0, 0, 40, 12, "x = a"),
            block(100, 0, 140, 12, "+ b"),
            block(0, 30, 40, 42, "y ≤ c"),
            block(100, 30, 140, 42, "− d"),
        ];
        assert!(!candidate(&blocks));
    }

    #[test]
    fn disabled_recognition_falls_back_without_touching_the_model() {
        let crop = Crop {
            width: 2,
            height: 2,
            rgba: vec![0; 16],
        };
        let blocks = [
            block(0, 0, 1, 1, "a"),
            block(1, 0, 2, 1, "b"),
            block(0, 1, 1, 2, "c"),
            block(1, 1, 2, 2, "d"),
        ];
        configure(false);
        let result = compose(&crop, Path::new("missing-directory"), &blocks);
        configure(true);
        assert!(result.is_none());
    }

    #[test]
    fn grid_handles_two_by_two() {
        let stream = tokens(&[
            "<tbody>", "<tr>", "<td", ">", "</td>", "<td></td>", "</tr>", "<tr>", "<td", ">",
            "</td>", "<td", ">", "</td>", "</tr>", "</tbody>",
        ]);
        let boxes = vec![None; 4];
        let (cells, rows, columns) = grid(&stream, &boxes).expect("valid grid");
        assert_eq!((rows, columns), (2, 2));
        assert_eq!(cells.len(), 4);
        assert_eq!((cells[3].row, cells[3].column), (1, 1));
    }

    #[test]
    fn grid_handles_spans() {
        let stream = tokens(&[
            "<tr>", "<td", " colspan=\"2\"", ">", "</td>", "</tr>", "<tr>", "<td", ">", "</td>",
            "<td></td>", "</tr>",
        ]);
        let boxes = vec![None; 3];
        let (cells, rows, columns) = grid(&stream, &boxes).expect("valid grid");
        assert_eq!((rows, columns), (2, 2));
        assert_eq!(cells.len(), 3);
        assert_eq!((cells[1].row, cells[1].column), (1, 0));
        assert_eq!((cells[2].row, cells[2].column), (1, 1));
    }

    #[test]
    fn grid_skips_cells_blocked_by_rowspan() {
        let stream = tokens(&[
            "<tr>", "<td", " rowspan=\"2\"", ">", "</td>", "<td", ">", "</td>", "</tr>", "<tr>",
            "<td></td>", "</tr>",
        ]);
        let boxes = vec![None; 3];
        let (cells, rows, columns) = grid(&stream, &boxes).expect("valid grid");
        assert_eq!((rows, columns), (2, 2));
        assert_eq!((cells[1].row, cells[1].column), (0, 1));
        assert_eq!((cells[2].row, cells[2].column), (1, 1));
    }

    fn vocab(extra: &[&str]) -> Vec<String> {
        let mut base = vec![
            "<thead>".to_string(),
            "</thead>".into(),
            "<tbody>".into(),
            "</tbody>".into(),
            "<tr>".into(),
            "</tr>".into(),
            "<td".into(),
            ">".into(),
            "</td>".into(),
            "<td></td>".into(),
        ];
        base.extend(extra.iter().map(|s| s.to_string()));
        base
    }

    #[test]
    fn decode_stops_at_end_and_collects_cell_boxes() {
        let word = vocab(&[]);
        let td = 7; // "<td"
        let close = 9; // "</td>"
        let ids = [0, td, close, td, close, word.len() + 1];
        let scores = [0.9f32; 6];
        let mut boxes = [[0f32; 8]; 6];
        boxes[1] = [0.1, 0.1, 0.4, 0.1, 0.4, 0.2, 0.1, 0.2];
        boxes[3] = [0.5, 0.1, 0.9, 0.1, 0.9, 0.2, 0.5, 0.2];
        let decoded = decode(&word, &ids, &scores, &boxes, 200.0, (10.0, 20.0));
        assert_eq!(decoded.tokens.len(), 4);
        assert_eq!(decoded.boxes.len(), 2);
        let first = decoded.boxes[0].expect("first cell box");
        assert!((first.left - 30.0).abs() < 0.01);
        assert!((first.right - 90.0).abs() < 0.01);
        assert!((first.top - 40.0).abs() < 0.01);
        assert_eq!(decoded.boxes[1].map(|r| r.left), Some(110.0));
    }

    #[test]
    fn render_builds_markdown_with_surrounding_lines() {
        let stream = tokens(&[
            "<tr>", "<td", ">", "</td>", "<td", ">", "</td>", "</tr>", "<tr>", "<td", ">",
            "</td>", "<td", ">", "</td>", "</tr>",
        ]);
        let rect = |left: f32, top: f32, right: f32, bottom: f32| Rect {
            left,
            top,
            right,
            bottom,
        };
        let decoded = Decoded {
            tokens: stream,
            boxes: vec![
                Some(rect(0.0, 20.0, 100.0, 40.0)),
                Some(rect(120.0, 20.0, 220.0, 40.0)),
                Some(rect(0.0, 50.0, 100.0, 70.0)),
                Some(rect(120.0, 50.0, 220.0, 70.0)),
            ],
            score: 0.9,
        };
        let blocks = vec![
            block(5, 2, 90, 12, "标题以上"),
            block(10, 25, 90, 38, "Name"),
            block(130, 25, 200, 38, "a|b"),
            block(10, 55, 90, 68, "x"),
            block(130, 55, 200, 68, "y"),
        ];
        let text = render(&blocks, &decoded).expect("a table");
        assert!(text.starts_with("标题以上\n\n| Name | a\\|b |"));
        assert!(text.contains("| --- | --- |"));
        assert!(text.ends_with("| x | y |"));
    }

    #[test]
    fn render_rejects_prose_columns() {
        let stream = tokens(&[
            "<tr>", "<td", ">", "</td>", "<td", ">", "</td>", "</tr>", "<tr>", "<td", ">",
            "</td>", "<td", ">", "</td>", "</tr>",
        ]);
        let long = &"这是一段很长的普通正文内容，用来模拟双栏排版中的整行文字。".repeat(2);
        let decoded = Decoded {
            tokens: stream,
            boxes: vec![
                Some(Rect { left: 0.0, top: 0.0, right: 100.0, bottom: 20.0 }),
                Some(Rect { left: 120.0, top: 0.0, right: 220.0, bottom: 20.0 }),
                Some(Rect { left: 0.0, top: 30.0, right: 100.0, bottom: 50.0 }),
                Some(Rect { left: 120.0, top: 30.0, right: 220.0, bottom: 50.0 }),
            ],
            score: 0.9,
        };
        let blocks = vec![
            block(0, 0, 100, 20, long),
            block(120, 0, 220, 20, long),
            block(0, 30, 100, 50, long),
            block(120, 30, 220, 50, long),
        ];
        assert!(render(&blocks, &decoded).is_none());
    }

    #[test]
    #[ignore = "needs the packaged table model in dist/ocr"]
    fn real_model_reads_the_sample_table() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let engine = root.join("dist/ocr");
        if !engine.join("models/slanet-plus.onnx").is_file() {
            eprintln!("skipping: dist/ocr/models/slanet-plus.onnx is missing");
            return;
        }
        let file = std::fs::File::open(root.join("tests/table_sample.png")).expect("sample image");
        let decoder = png::Decoder::new(file);
        let mut reader = decoder.read_info().expect("png header");
        let mut buffer = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut buffer).expect("png frame");
        assert_eq!(frame.color_type, png::ColorType::Rgba, "sample must be RGBA");
        let crop = crate::capture::Crop {
            width: frame.width,
            height: frame.height,
            rgba: buffer[..frame.buffer_size()].to_vec(),
        };
        let blocks = vec![
            block(40, 40, 190, 66, "Fruit stock"),
            block(52, 132, 120, 156, "Name"),
            block(232, 132, 270, 156, "Qty"),
            block(352, 132, 400, 156, "Price"),
            block(52, 188, 112, 212, "Apple"),
            block(232, 188, 262, 212, "12"),
            block(352, 188, 394, 212, "3.50"),
            block(52, 244, 100, 268, "Pear"),
            block(232, 244, 248, 268, "7"),
            block(352, 244, 396, 268, "2.20"),
        ];
        let text = compose(&crop, &engine, &blocks).expect("the sample image holds a table");
        eprintln!("{text}");
        assert!(text.contains("Fruit stock"));
        assert!(text.contains("Name") && text.contains("3.50"));
        assert!(text.lines().filter(|line| line.starts_with('|')).count() >= 3);
    }
}
