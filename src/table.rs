//! 由框線組出表格，再把文字放進格子。

use hayro_interpret::kurbo::{Point, Rect};

use crate::pdf::{BLACK, Glyph, Line, PageContent, Rgb, is_white};

/// 線與線相距在此範圍內視為相接或同一條（pt）
const TOLERANCE: f64 = 3.0;
/// 合併後仍比這短的線不是框線（pt）
const MIN_LINE_LENGTH: f64 = 5.0;

/// 一個儲存格，列與欄的範圍含頭含尾；合併儲存格會跨多列或多欄。
#[derive(Debug)]
pub struct Cell {
    pub rows: (usize, usize),
    pub cols: (usize, usize),
    /// 依顏色分段的文字，沒有空的分段
    pub runs: Vec<(Rgb, String)>,
    /// 底色，白色為 `None`
    pub fill: Option<Rgb>,
    pub borders: Borders,
}

/// 四邊框線的顏色，沒有線的邊為 `None`
#[derive(Debug)]
pub struct Borders {
    pub top: Option<Rgb>,
    pub bottom: Option<Rgb>,
    pub left: Option<Rgb>,
    pub right: Option<Rgb>,
}

impl Cell {
    pub fn text(&self) -> String {
        self.runs.iter().map(|(_, text)| text.as_str()).collect()
    }
}

/// 依閱讀順序（上到下、左到右）回傳頁面上的表格。
pub fn find_tables(page: &PageContent) -> Vec<Vec<Cell>> {
    let horizontal = merge_lines(&page.horizontal);
    let vertical = merge_lines(&page.vertical);

    let mut tables: Vec<_> = connected_groups(&horizontal, &vertical)
        .into_iter()
        .filter_map(|(h, v)| {
            let cells = build_cells(&h, &v, page);
            let has_text = cells.iter().any(|c| !c.runs.is_empty());
            (cells.len() > 1 && has_text)
                .then(|| (min_of(&h, |l| l.pos), min_of(&v, |l| l.pos), cells))
        })
        .collect();
    tables.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    tables.into_iter().map(|(_, _, cells)| cells).collect()
}

fn min_of(lines: &[Line], key: fn(&Line) -> f64) -> f64 {
    lines.iter().map(key).fold(f64::INFINITY, f64::min)
}

fn max_of(lines: &[Line], key: fn(&Line) -> f64) -> f64 {
    lines.iter().map(key).fold(f64::NEG_INFINITY, f64::max)
}

/// 把同一直線上相接的線段接成一條。
fn merge_lines(lines: &[Line]) -> Vec<Line> {
    let mut sorted = lines.to_vec();
    sorted.sort_by(|a, b| a.pos.total_cmp(&b.pos));

    let mut merged = Vec::new();
    for group in sorted.chunk_by_mut(|a, b| b.pos - a.pos <= 1.0) {
        group.sort_by(|a, b| a.start.total_cmp(&b.start));
        let mut current = group[0];
        for line in &group[1..] {
            if line.start <= current.end + TOLERANCE {
                current.end = current.end.max(line.end);
            } else {
                merged.push(current);
                current = *line;
            }
        }
        merged.push(current);
    }
    merged.retain(|l| l.end - l.start >= MIN_LINE_LENGTH);
    merged
}

/// 互相接觸的水平線與垂直線歸為同一張表。
fn connected_groups(horizontal: &[Line], vertical: &[Line]) -> Vec<(Vec<Line>, Vec<Line>)> {
    let touches = |pos: f64, l: &Line| pos >= l.start - TOLERANCE && pos <= l.end + TOLERANCE;
    let mut h_seen = vec![false; horizontal.len()];
    let mut v_seen = vec![false; vertical.len()];
    let mut groups = Vec::new();

    for first in 0..horizontal.len() {
        if std::mem::replace(&mut h_seen[first], true) {
            continue;
        }
        let (mut h_group, mut v_group) = (vec![horizontal[first]], Vec::new());
        let (mut h_done, mut v_done) = (0, 0);
        while h_done < h_group.len() || v_done < v_group.len() {
            if let Some(&h) = h_group.get(h_done) {
                h_done += 1;
                for (i, v) in vertical.iter().enumerate() {
                    if !v_seen[i] && touches(v.pos, &h) && touches(h.pos, v) {
                        v_seen[i] = true;
                        v_group.push(*v);
                    }
                }
            } else {
                let v = v_group[v_done];
                v_done += 1;
                for (i, h) in horizontal.iter().enumerate() {
                    if !h_seen[i] && touches(v.pos, h) && touches(h.pos, &v) {
                        h_seen[i] = true;
                        h_group.push(*h);
                    }
                }
            }
        }
        if !v_group.is_empty() {
            groups.push((h_group, v_group));
        }
    }
    groups
}

/// 格線位置。頭尾納入另一方向線段的端點，左右或上下沒封口的表格才不會少一欄或一列。
fn grid_positions(lines: &[Line], crossing: &[Line]) -> Vec<f64> {
    let mut positions: Vec<f64> = lines.iter().map(|l| l.pos).collect();
    positions.push(min_of(crossing, |l| l.start));
    positions.push(max_of(crossing, |l| l.end));
    positions.sort_by(f64::total_cmp);
    positions.dedup_by(|b, a| *b - *a <= TOLERANCE);
    positions
}

/// `pos` 上的 `from..to` 這一段是否有線（蓋住一半以上）。
fn has_border(lines: &[Line], pos: f64, from: f64, to: f64) -> bool {
    lines
        .iter()
        .filter(|l| (l.pos - pos).abs() <= TOLERANCE)
        .any(|l| l.end.min(to) - l.start.max(from) > (to - from) / 2.0)
}

/// `pos` 上的 `from..to` 這一段框線的顏色，取重疊最長的線。
fn border_color(lines: &[Line], pos: f64, from: f64, to: f64) -> Option<Rgb> {
    let overlap = |l: &Line| l.end.min(to) - l.start.max(from);
    lines
        .iter()
        .filter(|l| (l.pos - pos).abs() <= TOLERANCE && overlap(l) > 0.0)
        .max_by(|a, b| overlap(a).total_cmp(&overlap(b)))
        .map(|l| l.color)
}

/// 在格內均勻取樣，取最多樣本點看到的底色；有些軟體會把一格的底色分成好幾塊畫。
fn fill_color(fills: &[(Rect, Rgb)], area: Rect) -> Option<Rgb> {
    const SAMPLES: usize = 5;
    let fills: Vec<_> = fills.iter().filter(|(r, _)| r.overlaps(area)).collect();
    let at = |i: usize| (i as f64 + 0.5) / SAMPLES as f64;
    let mut counts: Vec<(Option<Rgb>, usize)> = Vec::new();
    for i in 0..SAMPLES * SAMPLES {
        let point = Point::new(
            area.x0 + area.width() * at(i % SAMPLES),
            area.y0 + area.height() * at(i / SAMPLES),
        );
        let color = fills
            .iter()
            .rev()
            .find(|(r, _)| r.contains(point))
            .map(|(_, color)| *color)
            .filter(|color| !is_white(*color));
        match counts.iter_mut().find(|(c, _)| *c == color) {
            Some((_, count)) => *count += 1,
            None => counts.push((color, 1)),
        }
    }
    counts.into_iter().max_by_key(|c| c.1).and_then(|c| c.0)
}

fn build_cells(horizontal: &[Line], vertical: &[Line], page: &PageContent) -> Vec<Cell> {
    let xs = grid_positions(vertical, horizontal);
    let ys = grid_positions(horizontal, vertical);
    let (rows, cols) = (ys.len() - 1, xs.len() - 1);

    let mut seen = vec![vec![false; cols]; rows];
    let mut cells = Vec::new();
    for row in 0..rows {
        for col in 0..cols {
            if seen[row][col] {
                continue;
            }
            // 往沒有框線隔開的鄰格擴張，找出合併儲存格
            seen[row][col] = true;
            let mut region = vec![(row, col)];
            let mut next = 0;
            while let Some(&(r, c)) = region.get(next) {
                next += 1;
                let open_v = |x: usize| !has_border(vertical, xs[x], ys[r], ys[r + 1]);
                let open_h = |y: usize| !has_border(horizontal, ys[y], xs[c], xs[c + 1]);
                let neighbours = [
                    (c + 1 < cols && open_v(c + 1)).then(|| (r, c + 1)),
                    (c > 0 && open_v(c)).then(|| (r, c - 1)),
                    (r + 1 < rows && open_h(r + 1)).then(|| (r + 1, c)),
                    (r > 0 && open_h(r)).then(|| (r - 1, c)),
                ];
                for (r, c) in neighbours.into_iter().flatten() {
                    if !std::mem::replace(&mut seen[r][c], true) {
                        region.push((r, c));
                    }
                }
            }

            let top = region.iter().map(|p| p.0).min().unwrap_or(row);
            let bottom = region.iter().map(|p| p.0).max().unwrap_or(row);
            let left = region.iter().map(|p| p.1).min().unwrap_or(col);
            let right = region.iter().map(|p| p.1).max().unwrap_or(col);
            let mut add = |rows: (usize, usize), cols: (usize, usize)| {
                let (x0, x1) = (xs[cols.0], xs[cols.1 + 1]);
                let (y0, y1) = (ys[rows.0], ys[rows.1 + 1]);
                let fill = fill_color(&page.fills, Rect::new(x0, y0, x1, y1));
                let mut runs = cell_runs(&page.glyphs, (x0, x1), (y0, y1));
                // 白字配白底在 Excel 裡會看不到
                for (color, _) in &mut runs {
                    if fill.is_none() && is_white(*color) {
                        *color = BLACK;
                    }
                }
                let borders = Borders {
                    top: border_color(&page.horizontal, y0, x0, x1),
                    bottom: border_color(&page.horizontal, y1, x0, x1),
                    left: border_color(&page.vertical, x0, y0, y1),
                    right: border_color(&page.vertical, x1, y0, y1),
                };
                cells.push(Cell {
                    rows,
                    cols,
                    runs,
                    fill,
                    borders,
                });
            };
            if region.len() == (bottom - top + 1) * (right - left + 1) {
                add((top, bottom), (left, right));
            } else {
                // Excel 只能合併矩形，不規則的區域維持單格
                for (r, c) in region {
                    add((r, r), (c, c));
                }
            }
        }
    }
    cells
}

fn cell_runs(glyphs: &[Glyph], x: (f64, f64), y: (f64, f64)) -> Vec<(Rgb, String)> {
    let mut inside: Vec<&Glyph> = glyphs
        .iter()
        .filter(|g| {
            let center = (g.left + g.right) / 2.0;
            center >= x.0 && center < x.1 && g.y >= y.0 && g.y < y.1
        })
        .collect();
    inside.sort_by(|a, b| a.y.total_cmp(&b.y));

    let mut runs = Vec::new();
    for line in inside.chunk_by_mut(|a, b| b.y - a.y <= a.size.max(b.size) * 0.4) {
        add_line_text(&mut runs, line);
    }
    runs
}

/// 接上一段文字，顏色和前一段相同就併在一起。分隔用的空白或換行跟著前一段。
fn push_text(runs: &mut Vec<(Rgb, String)>, separator: &str, text: &str, color: Rgb) {
    if let Some((last_color, last)) = runs.last_mut() {
        last.push_str(separator);
        if *last_color == color {
            last.push_str(text);
            return;
        }
    }
    runs.push((color, text.into()));
}

fn add_line_text(runs: &mut Vec<(Rgb, String)>, line: &mut [&Glyph]) {
    line.sort_by(|a, b| a.left.total_cmp(&b.left));

    let mut previous: Option<&Glyph> = None;
    let mut space = false;
    for glyph in line {
        if glyph.text.trim().is_empty() {
            space = true;
            continue;
        }
        let mut separator = "\n";
        if let Some(prev) = previous {
            // 有些軟體把同一個字錯開一點重複畫來模擬粗體
            if prev.text == glyph.text && glyph.left - prev.left < glyph.size * 0.1 {
                continue;
            }
            // 中文分散對齊會拉開字距，門檻放寬以免插入多餘空白
            let both_wide = !prev.text.is_ascii() && !glyph.text.is_ascii();
            let threshold = if both_wide { 1.0 } else { 0.25 };
            let has_gap = space || glyph.left - prev.right > glyph.size * threshold;
            separator = if has_gap { " " } else { "" };
        }
        push_text(runs, separator, &glyph.text, glyph.color);
        previous = Some(glyph);
        space = false;
    }
}
