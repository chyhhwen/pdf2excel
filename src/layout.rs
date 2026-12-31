//! 照原版面把一頁的文字、表格和圖片排進一張工作表，座標單位為 pt。

use std::collections::BTreeMap;

use hayro_interpret::kurbo::Rect;

use crate::canvas::Picture;
use crate::convert::{fit_sizes, parse_number};
use crate::pdf::{BLACK, Glyph, PageContent, Rgb, TextStyle, is_white};
use crate::table::{Border, Borders, Cell, Table, add_line_text, text_lines};

/// 相距在此範圍內視為對齊
const SNAP: f64 = 3.0;
/// 同一行的字隔了這麼多個字高，就分開放在不同儲存格
const SEGMENT_GAP: f64 = 3.0;
/// Excel 儲存格左側的留白，以及一級縮排的寬度（以活頁簿的預設字型量得）
const PADDING: f64 = 2.0;
const INDENT: f64 = 9.75;
/// Excel 一行字所需的列高是字高的幾倍
const LINE_HEIGHT: f64 = 1.4;
/// Excel 的列高上限是 409
const MAX_ROW_HEIGHT: f64 = 400.0;

/// 排好的一張工作表
pub struct Sheet {
    /// 整頁的範圍
    pub page: Rect,
    /// 欄與列的邊界，比欄數、列數多一個
    pub xs: Vec<f64>,
    pub ys: Vec<f64>,
    /// 列高。原本的高度放不下字時會加高，所以不一定等於 `ys` 的間隔
    pub row_heights: Vec<f64>,
    /// 以左上角的列、欄為索引
    pub cells: BTreeMap<(usize, usize), SheetCell>,
    pub pictures: Vec<Picture>,
}

#[derive(Default)]
pub struct SheetCell {
    /// 右下角的列、欄，和左上角不同就是合併儲存格
    pub last: (usize, usize),
    pub runs: Vec<(TextStyle, String)>,
    pub fill: Option<Rgb>,
    pub borders: Borders,
    pub horizontal: Align,
    pub vertical: Align,
    pub indent: u8,
    /// 比儲存格寬時縮小字，不延伸到右邊的儲存格
    pub shrink: bool,
}

/// 靠左（上）、置中、靠右（下）
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

/// 一行裡連在一起的一段字
struct Segment<'a> {
    glyphs: Vec<&'a Glyph>,
    area: Rect,
}

/// 表格裡的一格
struct Boxed<'a> {
    /// 第幾張表格
    table: usize,
    cell: &'a Cell,
    area: Rect,
    lines: Vec<Vec<&'a Glyph>>,
    /// 文字的範圍，沒有字時為 `None`
    text: Option<Rect>,
}

impl Boxed<'_> {
    /// 文字和左右兩邊的距離
    fn sides(&self) -> Option<(f64, f64)> {
        let text = self.text?;
        Some((text.x0 - self.area.x0, self.area.x1 - text.x1))
    }
    /// 文字和上下兩邊的距離
    fn ends(&self) -> Option<(f64, f64)> {
        let text = self.text?;
        Some((text.y0 - self.area.y0, self.area.y1 - text.y1))
    }
}

/// 整頁空白時回傳 `None`。
pub fn arrange(content: PageContent, tables: &[Table]) -> Option<Sheet> {
    let glyphs = &content.glyphs;
    // 橫跨整張表、裡面又分行分欄的格子，拆成一般文字來排，才能維持原本的位置
    let (mut open, mut boxed) = (Vec::new(), Vec::new());
    for (i, table) in tables.iter().enumerate() {
        for cell in &table.cells {
            let area = table.area(cell);
            let lines = text_lines(glyphs.iter().filter(|g| area.contains(g.center())));
            let is_full_width = cell.cols == (0, table.xs.len() - 2);
            if is_full_width
                && (lines.len() > 1 || lines.iter().any(|line| split_line(line).len() > 1))
            {
                open.push((area, cell));
            } else {
                let visible = lines.iter().flatten().filter(|g| !g.is_blank());
                boxed.push(Boxed {
                    table: i,
                    cell,
                    area,
                    text: visible.map(|g| g.area()).reduce(|a, b| a.union(b)),
                    lines,
                });
            }
        }
    }

    let is_boxed = |g: &&Glyph| boxed.iter().any(|b| b.area.contains(g.center()));
    let lines: Vec<Vec<Segment>> = text_lines(glyphs.iter().filter(|g| !is_boxed(g)))
        .iter()
        .map(|line| split_line(line))
        .filter(|segments| !segments.is_empty())
        .collect();

    let pictures = {
        let texts = glyphs.iter().filter(|g| !g.is_blank());
        let texts: Vec<Rect> = texts.map(|g| g.area().inflate(1.0, 1.0)).collect();
        let borders = content.image_lines.iter().map(|line| line.area());
        let borders: Vec<Rect> = borders
            .filter(|&line| tables.iter().any(|table| table.has_border(line)))
            .map(|line| line.inflate(0.5, 0.5))
            .collect();
        content.canvas.into_pictures(&texts, &borders, |point| {
            let tables = tables.iter().enumerate();
            tables
                .filter_map(|(i, table)| Some((i, table.cell_at(point)?)))
                .next()
        })
    };

    let bounds = lines
        .iter()
        .flatten()
        .map(|segment| segment.area)
        .chain(tables.iter().map(Table::bounds))
        .chain(pictures.iter().map(|picture| picture.area))
        .reduce(|a, b| a.union(b))?;
    let xs = column_bounds(tables, &lines, bounds);
    let ys = row_bounds(tables, &lines, bounds, |y| {
        boxed.iter().any(|b| b.area.y0 < y && y < b.area.y1)
    });

    let mut cells = BTreeMap::new();
    for item in &boxed {
        let cell = item.cell;
        let (first, last) = cell_range(&xs, &ys, item.area);
        let slot = claim(&mut cells, first, last);
        slot.fill = cell.fill;
        slot.borders = cell.borders;
        slot.shrink = true;
        if let (Some(sides), Some(ends)) = (item.sides(), item.ends()) {
            let others = boxed.iter().filter(|other| other.table == item.table);
            let same_cols = others.clone().filter(|other| other.cell.cols == cell.cols);
            let same_rows = others.filter(|other| other.cell.rows == cell.rows);
            slot.horizontal = align(sides, same_cols.filter_map(Boxed::sides));
            slot.vertical = align(ends, same_rows.filter_map(Boxed::ends));
            slot.indent = match slot.horizontal {
                Align::Start => indent(sides.0),
                Align::Center => 0,
                Align::End => indent(sides.1),
            };
        }
        for line in &item.lines {
            add_line_text(&mut slot.runs, line, true, |g| style_on(g, cell.fill));
        }
    }
    for line in &lines {
        for segment in line {
            let center = segment.area.center();
            let background = open.iter().find(|(area, _)| area.contains(center));
            let fill = background.and_then(|(_, cell)| cell.fill);
            place_segment(&mut cells, &xs, &ys, line, segment, fill);
        }
    }
    // 底色和框線留到最後才加，放字的時候才能視需要合併儲存格
    for (area, cell) in &open {
        let (first, last) = cell_range(&xs, &ys, *area);
        for row in first.0..=last.0 {
            for col in first.1..=last.1 {
                let on_edge = |is_edge: bool, line: Option<Border>| line.filter(|_| is_edge);
                let borders = Borders {
                    top: on_edge(row == first.0, cell.borders.top),
                    bottom: on_edge(row == last.0, cell.borders.bottom),
                    left: on_edge(col == first.1, cell.borders.left),
                    right: on_edge(col == last.1, cell.borders.right),
                };
                if cell.fill.is_some() || borders != Borders::default() {
                    let slot = claim(&mut cells, (row, col), (row, col));
                    slot.fill = slot.fill.or(cell.fill);
                    // 合併儲存格的框線來自它佔的每一格
                    slot.borders = Borders {
                        top: slot.borders.top.or(borders.top),
                        bottom: slot.borders.bottom.or(borders.bottom),
                        left: slot.borders.left.or(borders.left),
                        right: slot.borders.right.or(borders.right),
                    };
                }
            }
        }
    }

    let row_heights = row_heights(&ys, &cells);
    Some(Sheet {
        page: content.page,
        xs,
        ys,
        row_heights,
        cells,
        pictures,
    })
}

/// 把一行字從間隔很大的地方切開。
fn split_line<'a>(line: &[&'a Glyph]) -> Vec<Segment<'a>> {
    let mut segments: Vec<Segment> = Vec::new();
    for &glyph in line {
        match segments.last_mut() {
            Some(last) if glyph.is_blank() => last.glyphs.push(glyph),
            Some(last) if glyph.left - last.area.x1 <= glyph.size * SEGMENT_GAP => {
                last.glyphs.push(glyph);
                last.area = last.area.union(glyph.area());
            }
            _ if glyph.is_blank() => {}
            _ => segments.push(Segment {
                glyphs: vec![glyph],
                area: glyph.area(),
            }),
        }
    }
    segments
}

/// 排序，並把相距在 `SNAP` 以內的邊界併成一條。
fn snap(mut bounds: Vec<f64>) -> Vec<f64> {
    bounds.sort_by(f64::total_cmp);
    bounds.dedup_by(|b, a| *b - *a <= SNAP);
    bounds
}

/// 欄的邊界盡量只用表格的欄線，其餘文字用縮排對齊，表格才不會被切得很碎。
fn column_bounds(tables: &[Table], lines: &[Vec<Segment>], bounds: Rect) -> Vec<f64> {
    let table_xs = tables.iter().flat_map(|table| table.xs.iter().copied());
    // 字的右邊留一點空間，在 Excel 裡稍微變寬時才不會超出最後一欄
    let text_end = lines.iter().map(|line| line_area(line).x1 + PADDING * 2.0);
    let end = text_end.fold(bounds.x1, f64::max);
    let mut xs = snap(table_xs.chain([bounds.x0, end]).collect());
    if xs.len() < 2 {
        xs.push(bounds.x0 + SNAP * 2.0);
    }
    // 前一段字會被後一段字所在的儲存格截斷，所以兩段字之間至少要有一條邊界。
    // 依右端由小到大處理，能用最少的邊界滿足所有間隔。
    let mut gaps: Vec<(f64, f64)> = lines
        .iter()
        .flat_map(|line| line.windows(2).map(|w| (w[0].area.x1, w[1].area.x0)))
        .collect();
    gaps.sort_by(|a, b| a.1.total_cmp(&b.1));
    for (from, to) in gaps {
        if !xs.iter().any(|&x| from - 1.0 <= x && x <= to + 1.0) {
            xs.push(to);
        }
    }
    xs.sort_by(f64::total_cmp);
    xs
}

/// 列的邊界是表格的列線，加上表格外每一行字的頂端。
fn row_bounds(
    tables: &[Table],
    lines: &[Vec<Segment>],
    bounds: Rect,
    in_table_row: impl Fn(f64) -> bool,
) -> Vec<f64> {
    let table_ys = tables.iter().flat_map(|table| table.ys.iter().copied());
    let mut ys = snap(table_ys.chain([bounds.y0, bounds.y1]).collect());
    if ys.len() < 2 {
        ys.push(bounds.y0 + SNAP * 2.0);
    }
    for line in lines {
        let area = line_area(line);
        let is_aligned = ys.iter().any(|y| (y - area.y0).abs() <= SNAP);
        if !is_aligned && !in_table_row(area.center().y) {
            ys.push(area.y0);
        }
    }
    ys.sort_by(f64::total_cmp);
    // 太高的列切成幾段
    let tall: Vec<f64> = ys
        .windows(2)
        .flat_map(|w| {
            let parts = ((w[1] - w[0]) / MAX_ROW_HEIGHT).ceil() as usize;
            let (start, step) = (w[0], (w[1] - w[0]) / parts as f64);
            (1..parts).map(move |i| start + step * i as f64)
        })
        .collect();
    ys.extend(tall);
    ys.sort_by(f64::total_cmp);
    ys
}

fn line_area(line: &[Segment]) -> Rect {
    let areas = line.iter().map(|segment| segment.area);
    areas.reduce(|a, b| a.union(b)).unwrap_or_default()
}

/// 最接近的邊界
fn nearest(bounds: &[f64], pos: f64) -> usize {
    let distance = |i: &usize| (bounds[*i] - pos).abs();
    let indices = 0..bounds.len();
    indices
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
        .unwrap_or(0)
}

/// `pos` 在第幾欄（列）
pub fn index_of(bounds: &[f64], pos: f64) -> usize {
    let index = bounds.iter().rposition(|&bound| bound <= pos).unwrap_or(0);
    index.min(bounds.len().saturating_sub(2))
}

/// 頁面上的範圍佔了哪些儲存格，回傳左上角與右下角
fn cell_range(xs: &[f64], ys: &[f64], area: Rect) -> ((usize, usize), (usize, usize)) {
    let range = |bounds: &[f64], from: f64, to: f64| {
        let first = nearest(bounds, from).min(bounds.len() - 2);
        (first, nearest(bounds, to).saturating_sub(1).max(first))
    };
    let (top, bottom) = range(ys, area.y0, area.y1);
    let (left, right) = range(xs, area.x0, area.x1);
    ((top, left), (bottom, right))
}

type Cells = BTreeMap<(usize, usize), SheetCell>;

/// 取得 `first` 到 `last` 的儲存格。Excel 不允許重疊，範圍裡已有別的儲存格時就不合併；
/// 連 `first` 都在別的合併儲存格裡時，回傳那一格，字才不會被蓋住。
fn claim(cells: &mut Cells, first: (usize, usize), last: (usize, usize)) -> &mut SheetCell {
    let overlapping = |last: (usize, usize)| {
        let mut positions = cells.iter().filter(|((row, col), cell)| {
            *row <= last.0 && cell.last.0 >= first.0 && *col <= last.1 && cell.last.1 >= first.1
        });
        positions.next().map(|(position, _)| *position)
    };
    let (position, last) = match overlapping(last) {
        None => (first, last),
        Some(_) => (overlapping(first).unwrap_or(first), first),
    };
    cells.entry(position).or_insert_with(|| SheetCell {
        last,
        ..Default::default()
    })
}

/// 白字配白底會看不到，改成黑字
fn style_on(glyph: &Glyph, fill: Option<Rgb>) -> TextStyle {
    let mut style = glyph.style();
    if fill.is_none() && is_white(style.color) {
        style.color = BLACK;
    }
    style
}

/// 放一段表格外的字，`fill` 是它底下的底色。文字太長會自然延伸到右邊的空白儲存格。
fn place_segment(
    cells: &mut Cells,
    xs: &[f64],
    ys: &[f64],
    line: &[Segment],
    segment: &Segment,
    fill: Option<Rgb>,
) {
    let area = segment.area;
    let row = index_of(ys, line_area(line).y0 + SNAP);
    let col = index_of(xs, area.x0 + 1.0);
    let mut text = Vec::new();
    add_line_text(&mut text, &segment.glyphs, true, |_| ());
    let is_number = text.iter().all(|(_, text)| parse_number(text).is_some());

    // 左右兩欄的行距錯開時列會很矮，要往下合併才放得下
    let mut last = (row, col);
    while ys[last.0 + 1] - ys[row] < area.height() * 0.9 && last.0 + 2 < ys.len() {
        last.0 += 1;
    }
    // 數字不會延伸到右邊的儲存格，放不下會變成 ####，也要合併
    if last.0 > row || is_number {
        last.1 = index_of(xs, area.x1 - 1.0).max(col);
    }

    let slot = claim(cells, (row, col), last);
    if slot.runs.is_empty() && is_number {
        slot.horizontal = Align::End;
        slot.indent = indent(xs[slot.last.1 + 1] - area.x1);
        slot.shrink = true;
    } else if slot.runs.is_empty() {
        slot.indent = indent(area.x0 - xs[col]);
    }
    let fill = slot.fill.or(fill);
    add_line_text(&mut slot.runs, &segment.glyphs, true, |g| style_on(g, fill));
}

fn indent(space: f64) -> u8 {
    ((space - PADDING) / INDENT).round().clamp(0.0, 100.0) as u8
}

/// 從文字和儲存格兩邊的距離判斷對齊方式。
///
/// `others` 是同一欄（列）每一格的距離。長短不同的字都貼齊同一邊，就是靠那一邊；
/// 看不出來時才只看這一格，不確定就靠左（上），反正位置可以用縮排對準。
fn align((before, after): (f64, f64), others: impl Iterator<Item = (f64, f64)>) -> Align {
    let (mut start, mut center, mut end) = (0, 0, 0);
    for (other_before, other_after) in others {
        let (d1, d2) = (before - other_before, after - other_after);
        if (d1 + d2).abs() <= 2.0 {
            continue;
        }
        start += usize::from(d1.abs() <= 1.0);
        center += usize::from((d1 - d2).abs() <= 1.0);
        end += usize::from(d2.abs() <= 1.0);
    }
    if start > center.max(end) {
        Align::Start
    } else if center > start.max(end) {
        Align::Center
    } else if end > start.max(center) {
        Align::End
    } else if before.max(after) <= 4.0 {
        Align::Start
    } else if (before - after).abs() <= 2.0 {
        Align::Center
    } else if after < before && after <= 8.0 {
        Align::End
    } else {
        Align::Start
    }
}

/// 維持原本的列高，放不下字的才加高。
fn row_heights(ys: &[f64], cells: &Cells) -> Vec<f64> {
    let original = ys.windows(2).map(|w| w[1] - w[0]).collect();
    let texts = cells.iter().filter(|(_, cell)| !cell.runs.is_empty());
    let needed = texts.map(|(first, cell)| {
        let sizes = cell.runs.iter().map(|(style, _)| style.size);
        let breaks = cell.runs.iter().map(|(_, text)| text.matches('\n').count());
        let lines = breaks.sum::<usize>() + 1;
        let height = sizes.fold(0.0, f64::max) * LINE_HEIGHT * lines as f64;
        ((first.0, cell.last.0), height)
    });
    let heights = fit_sizes(original, needed).into_iter();
    heights.map(|height| height.min(MAX_ROW_HEIGHT)).collect()
}
