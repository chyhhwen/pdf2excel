//! PDF 轉 Excel：所有表格接在同一個工作表，每頁另外照原版面排一個工作表，存在 PDF 旁邊。

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use hayro_interpret::InterpreterCache;
use hayro_interpret::hayro_syntax::{LoadPdfError, Pdf};
use rust_xlsxwriter::{
    Color, Format, FormatAlign, FormatBorder, IgnoreError, Image, Workbook, Worksheet, XlsxError,
    cell_autofit_width,
};

use crate::layout::{Align, Sheet, SheetCell, arrange, index_of};
use crate::pdf::{TextStyle, read_page};
use crate::table::{Border, Cell, find_tables};

/// 活頁簿的預設字型。不指定的話 Excel 會依語系更換，欄寬和縮排就不準；
/// 而且這個字型列印時的字寬和螢幕上最接近，版面才不會被拉寬。
const DEFAULT_FONT: &str = "Microsoft JhengHei";
const DEFAULT_FONT_SIZE: f64 = 12.0;
/// 預設字型的欄寬（像素）與一行字的高度（pt）
const DEFAULT_COLUMN_WIDTH: u32 = 80;
const LINE_HEIGHT: f64 = 15.75;
/// Excel 允許的最大列高（pt）
const MAX_ROW_HEIGHT: f64 = 409.0;
/// 欄寬的範圍（像素），上限是 Excel 的規定
const MIN_COLUMN_WIDTH: f64 = 40.0;
const MAX_COLUMN_WIDTH: f64 = 1790.0;
/// 1 pt 是幾個像素；Excel 以 96 dpi 計算
const PIXELS_PER_POINT: f64 = 96.0 / 72.0;

pub struct Summary {
    pub output: PathBuf,
    pub tables: usize,
    /// 沒抓到表格的頁碼（從 1 起算）
    pub pages_without_table: Vec<usize>,
    /// 有字無法辨識，在 Excel 裡以 � 表示
    pub has_unreadable_text: bool,
}

/// 從 PDF 讀出來的內容
struct Document {
    tables: Vec<Vec<Cell>>,
    /// 沒有表格的頁碼
    pages_without_table: Vec<usize>,
    /// 頁碼與照原版面排好的內容，不含空白頁
    pages: Vec<(usize, Sheet)>,
}

pub fn convert(input: &Path) -> Result<Summary, String> {
    let data = fs::read(input).map_err(|e| format!("無法讀取檔案：{e}"))?;
    let document = extract(data)?;
    let table_count = document.tables.len();
    let cells = stack_tables(document.tables);
    let workbook =
        build_workbook(&cells, &document.pages).map_err(|e| format!("無法產生 Excel：{e}"))?;
    let page_cells = document
        .pages
        .iter()
        .flat_map(|(_, page)| page.cells.values());
    let output = save_new(input, &workbook).map_err(|e| format!("無法寫入 Excel：{e}"))?;
    Ok(Summary {
        output,
        tables: table_count,
        pages_without_table: document.pages_without_table,
        has_unreadable_text: page_cells
            .flat_map(|cell| &cell.runs)
            .any(|(_, text)| text.contains(char::REPLACEMENT_CHARACTER)),
    })
}

fn extract(data: Vec<u8>) -> Result<Document, String> {
    let pdf = Pdf::new(data).map_err(|e| match e {
        LoadPdfError::Decryption(_) => "PDF 有密碼保護，請先解除密碼",
        LoadPdfError::Invalid => "不是有效的 PDF 檔",
    })?;

    let cache = InterpreterCache::new();
    let mut document = Document {
        tables: Vec::new(),
        pages_without_table: Vec::new(),
        pages: Vec::new(),
    };
    let mut has_text = false;
    for (number, page) in (1..).zip(pdf.pages().iter()) {
        let mut content = read_page(page, &cache);
        has_text |= !content.glyphs.is_empty();
        let mut tables = find_tables(&content);
        // 有文字卻沒有表格時，框線可能畫在圖片裡
        if tables.is_empty() && !content.glyphs.is_empty() {
            content.use_image_borders();
            tables = find_tables(&content);
        }
        if tables.is_empty() {
            document.pages_without_table.push(number);
        }
        if let Some(sheet) = arrange(content, &tables) {
            document.pages.push((number, sheet));
        }
        let tables = tables.into_iter().map(|table| table.cells);
        document.tables.extend(tables);
    }

    if has_text {
        Ok(document)
    } else {
        Err("PDF 裡沒有文字，可能是掃描檔，目前不支援".into())
    }
}

/// 把表格由上往下接在一起。標題和前一張相同時視為同一張表的延續，不重複標題。
fn stack_tables(tables: Vec<Vec<Cell>>) -> Vec<Cell> {
    let mut stacked = Vec::new();
    let mut previous_header = Vec::new();
    let mut offset = 0;
    for table in tables {
        let height = table.iter().map(|c| c.rows.1 + 1).max().unwrap_or(0);
        let header_rows = header_height(&table);
        let header: Vec<_> = table
            .iter()
            .filter(|c| c.rows.0 < header_rows)
            .map(|c| (c.rows, c.cols, c.text()))
            .collect();
        let has_text = header.iter().any(|(_, _, text)| !text.is_empty());
        // 只有標題的表格不刪，以免整張消失
        let repeated = has_text && header_rows < height && header == previous_header;
        let skipped = if repeated { header_rows } else { 0 };
        for mut cell in table {
            if cell.rows.0 >= skipped {
                cell.rows.0 = cell.rows.0 - skipped + offset;
                cell.rows.1 = cell.rows.1 - skipped + offset;
                stacked.push(cell);
            }
        }
        offset += height - skipped;
        previous_header = header;
    }
    stacked
}

/// 標題佔幾列：第一列，連同與它跨列合併的列；橫跨整張表的大標題再加上下一列。
fn header_height(table: &[Cell]) -> usize {
    let last_col = table.iter().map(|c| c.cols.1).max().unwrap_or(0);
    let mut start = 0;
    loop {
        // 往下延伸到沒有儲存格跨過邊界為止
        let mut end = start + 1;
        while let Some(cell) = table.iter().find(|c| c.rows.0 < end && c.rows.1 >= end) {
            end = cell.rows.1 + 1;
        }
        let is_title = last_col > 0
            && table
                .iter()
                .any(|c| c.rows == (start, end - 1) && c.cols == (0, last_col));
        let has_more = table.iter().any(|c| c.rows.0 >= end);
        if !(is_title && has_more) {
            return end;
        }
        start = end;
    }
}

/// 儲存格的底色、框線色與文字色，文字色取第一段的顏色。
fn cell_format(base: &Format, cell: &Cell) -> Format {
    let border = |line: Option<Border>| line.map_or(Color::Automatic, |l| Color::RGB(l.color));
    let mut format = base
        .clone()
        .set_border_top_color(border(cell.borders.top))
        .set_border_bottom_color(border(cell.borders.bottom))
        .set_border_left_color(border(cell.borders.left))
        .set_border_right_color(border(cell.borders.right));
    if let Some((color, _)) = cell.runs.first() {
        format = format.set_font_color(Color::RGB(*color));
    }
    if let Some(color) = cell.fill {
        format = format.set_background_color(Color::RGB(color));
    }
    format
}

/// 把各欄（列）加大到放得下每一格。`sizes` 是原本的大小，`items` 是每格佔的範圍與需要的大小。
///
/// 先處理跨得少的，跨得多的才知道還缺多少，缺的平均分給它佔的各欄（列）。
pub fn fit_sizes(
    mut sizes: Vec<f64>,
    items: impl Iterator<Item = ((usize, usize), f64)>,
) -> Vec<f64> {
    let mut items: Vec<_> = items.collect();
    items.sort_by_key(|((first, last), _)| last - first);
    for ((first, last), needed) in items {
        sizes.resize(sizes.len().max(last + 1), 0.0);
        let spanned = &mut sizes[first..=last];
        let missing = needed - spanned.iter().sum::<f64>();
        if missing > 0.0 {
            let share = missing / spanned.len() as f64;
            spanned.iter_mut().for_each(|size| *size += share);
        }
    }
    sizes
}

/// Excel 不會替合併儲存格調整列高，行數多的字會被蓋住。
/// 找出要自己加高的列，回傳列號與需要容納的行數。
fn rows_to_heighten(cells: &[Cell]) -> Vec<(usize, f64)> {
    let line_count = |cell: &Cell| (cell.rows, cell.text().lines().count().max(1) as f64);
    // 一般儲存格 Excel 會自動調整
    let single = cells.iter().filter(|cell| !cell.is_merged());
    let mut automatic = fit_sizes(Vec::new(), single.map(line_count)).into_iter();
    let needed = fit_sizes(Vec::new(), cells.iter().map(line_count)).into_iter();
    needed
        .enumerate()
        .filter(|(_, lines)| *lines > automatic.next().unwrap_or(0.0).max(1.0))
        .collect()
}

/// 最長的一行需要的欄寬（像素）。
///
/// 函式庫是照 Calibri 11 估計的，預設字型約為它的 1.4 倍；它沒有算中文字寬，當成兩個數字寬。
fn text_width(text: &str) -> f64 {
    let width = |line: &str| cell_autofit_width(&line.replace(|c: char| !c.is_ascii(), "00"));
    f64::from(text.lines().map(width).max().unwrap_or(0)) * 1.4
}

/// 第一個工作表是接在一起的表格，之後每頁一個照原版面排的工作表。
fn build_workbook(cells: &[Cell], pages: &[(usize, Sheet)]) -> Result<Vec<u8>, XlsxError> {
    let mut workbook = Workbook::new();
    let line_height = (LINE_HEIGHT * PIXELS_PER_POINT).round() as u32;
    workbook.set_default_format(&default_format(), line_height, DEFAULT_COLUMN_WIDTH)?;
    if !cells.is_empty() {
        write_tables(workbook.add_worksheet().set_name("表格")?, cells)?;
    }
    for (i, (number, page)) in pages.iter().enumerate() {
        let sheet = workbook
            .add_worksheet()
            .set_name(format!("第 {number} 頁"))?;
        write_page(sheet, page)?;
        // 打開檔案先看到完整的第一頁
        sheet.set_active(i == 0);
    }
    workbook.save_to_buffer()
}

fn default_format() -> Format {
    Format::new()
        .set_font_name(DEFAULT_FONT)
        .set_font_size(DEFAULT_FONT_SIZE)
}

fn write_tables(sheet: &mut Worksheet, cells: &[Cell]) -> Result<(), XlsxError> {
    let needed = cells.iter().map(|c| (c.cols, text_width(&c.text())));
    let widths = fit_sizes(Vec::new(), needed);
    for (col, width) in (0..).zip(widths) {
        let width = width.clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH);
        sheet.set_column_width_pixels(col, width.ceil() as u32)?;
    }
    for (row, lines) in rows_to_heighten(cells) {
        sheet.set_row_height(row as u32, (lines * LINE_HEIGHT).min(MAX_ROW_HEIGHT))?;
    }

    let base = default_format()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin);
    for cell in cells {
        let runs = cell.runs.iter().map(|(color, text)| {
            let format = default_format().set_font_color(Color::RGB(*color));
            (format, text.as_str())
        });
        let last = (cell.rows.1, cell.cols.1);
        let format = cell_format(&base, cell);
        write_cell(sheet, (cell.rows.0, cell.cols.0), last, runs, format)?;
    }
    Ok(())
}

/// 寫入 `first` 到 `last` 這一格；能當數值就存成數值，有多種樣式就分段寫。
fn write_cell<'a>(
    sheet: &mut Worksheet,
    first: (usize, usize),
    last: (usize, usize),
    runs: impl Iterator<Item = (Format, &'a str)>,
    format: Format,
) -> Result<(), XlsxError> {
    let (row, col) = (first.0 as u32, first.1 as u16);
    if last != first {
        sheet.merge_range(row, col, last.0 as u32, last.1 as u16, "", &format)?;
    }
    let runs: Vec<_> = runs.collect();
    let text: String = runs.iter().map(|(_, text)| *text).collect();
    if let Some((number, num_format)) = parse_number(&text) {
        let format = format.set_num_format(num_format);
        sheet.write_number_with_format(row, col, number, &format)?;
    } else if runs.len() > 1 {
        let runs: Vec<_> = runs.iter().map(|(format, text)| (format, *text)).collect();
        sheet.write_rich_string_with_format(row, col, &runs, &format)?;
    } else {
        sheet.write_string_with_format(row, col, &text, &format)?;
        // 0001 這類編號不要顯示「數字存成文字」的綠色三角形
        if text.parse::<f64>().is_ok() {
            sheet.ignore_error(row, col, IgnoreError::NumberStoredAsText)?;
        }
    }
    Ok(())
}

/// 照原版面寫入一頁。
fn write_page(sheet: &mut Worksheet, page: &Sheet) -> Result<(), XlsxError> {
    let to_pixels = |length: f64| (length * PIXELS_PER_POINT).round() as u32;
    // 邊界先換算成像素再相減，捨入誤差才不會累積
    for (col, bounds) in (0..).zip(page.xs.windows(2)) {
        let width = to_pixels(bounds[1] - page.xs[0]) - to_pixels(bounds[0] - page.xs[0]);
        sheet.set_column_width_pixels(col, width.min(MAX_COLUMN_WIDTH as u32))?;
    }
    for (row, height) in (0..).zip(&page.row_heights) {
        sheet.set_row_height(row, *height)?;
    }

    for (first, cell) in &page.cells {
        let runs = cell.runs.iter().map(|(style, text)| {
            let format = set_text_style(default_format(), style);
            (format, text.as_str())
        });
        write_cell(sheet, *first, cell.last, runs, page_format(cell))?;
    }

    for picture in &page.pictures {
        let area = picture.area;
        let (row, col) = (index_of(&page.ys, area.y0), index_of(&page.xs, area.x0));
        let image = Image::new_from_buffer(&picture.data)?
            .set_scale_to_size(
                area.width() * PIXELS_PER_POINT,
                area.height() * PIXELS_PER_POINT,
                false,
            )
            .set_alt_text("PDF 裡的圖片");
        let (x, y) = (area.x0 - page.xs[col], area.y0 - page.ys[row]);
        sheet.insert_image_with_offset(
            row as u32,
            col as u16,
            &image,
            to_pixels(x),
            to_pixels(y),
        )?;
    }

    // 列印時和原本的頁面一樣大、位置相同
    let (width, height) = (page.page.width(), page.page.height());
    if let Some((_, _, paper)) = PAPERS.iter().find(|(short, long, _)| {
        (width.min(height) - short).abs() < 5.0 && (width.max(height) - long).abs() < 5.0
    }) {
        sheet.set_paper_size(*paper);
    }
    if width > height {
        sheet.set_landscape();
    }
    let (left, top) = (page.xs[0].max(0.0) / 72.0, page.ys[0].max(0.0) / 72.0);
    sheet
        .set_margins(left, 0.2, top, 0.2, 0.0, 0.0)
        .set_print_fit_to_pages(1, 1)
        .set_screen_gridlines(false);
    Ok(())
}

/// 紙張的短邊、長邊（pt）與 Excel 的紙張代號：A3、A4、A5、Letter
const PAPERS: [(f64, f64, u8); 4] = [
    (842.0, 1191.0, 8),
    (595.0, 842.0, 9),
    (420.0, 595.0, 11),
    (612.0, 792.0, 1),
];

fn page_format(cell: &SheetCell) -> Format {
    let mut format = default_format()
        .set_align(match cell.horizontal {
            Align::Start => FormatAlign::Left,
            Align::Center => FormatAlign::Center,
            Align::End => FormatAlign::Right,
        })
        .set_align(match cell.vertical {
            Align::Start => FormatAlign::Top,
            Align::Center => FormatAlign::VerticalCenter,
            Align::End => FormatAlign::Bottom,
        })
        .set_indent(cell.indent);
    if cell.runs.iter().any(|(_, text)| text.contains('\n')) {
        format = format.set_text_wrap();
    } else if cell.shrink {
        format = format.set_shrink();
    }
    if let Some((style, _)) = cell.runs.first() {
        format = set_text_style(format, style);
    }
    if let Some(color) = cell.fill {
        format = format.set_background_color(Color::RGB(color));
    }
    let borders = cell.borders;
    if let Some(line) = borders.top {
        format = format
            .set_border_top(border_style(line))
            .set_border_top_color(line.color);
    }
    if let Some(line) = borders.bottom {
        format = format
            .set_border_bottom(border_style(line))
            .set_border_bottom_color(line.color);
    }
    if let Some(line) = borders.left {
        format = format
            .set_border_left(border_style(line))
            .set_border_left_color(line.color);
    }
    if let Some(line) = borders.right {
        format = format
            .set_border_right(border_style(line))
            .set_border_right_color(line.color);
    }
    format
}

fn border_style(line: Border) -> FormatBorder {
    match line.width {
        width if width >= 2.0 => FormatBorder::Thick,
        width if width >= 1.2 => FormatBorder::Medium,
        _ => FormatBorder::Thin,
    }
}

fn set_text_style(format: Format, style: &TextStyle) -> Format {
    let mut format = format
        .set_font_size(style.size)
        .set_font_color(Color::RGB(style.color));
    if let Some(family) = &style.font.family {
        format = format.set_font_name(family);
    }
    if style.font.is_bold {
        format = format.set_bold();
    }
    format
}

/// 轉成數值，並附上能維持原本寫法的 Excel 格式。
/// 開頭是 0 的編號，或超過 Excel 精度（15 位）的數字會失真，回傳 `None` 維持文字。
pub fn parse_number(text: &str) -> Option<(f64, String)> {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (integer, decimals) = match unsigned.split_once('.') {
        Some((_, "")) => return None,
        Some((integer, decimals)) => (integer, decimals),
        None => (unsigned, ""),
    };
    let digits = integer.replace(',', "");
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let has_commas = integer.contains(',');
    let mut groups = integer.split(',');
    let grouped =
        groups.next().is_some_and(|g| (1..=3).contains(&g.len())) && groups.all(|g| g.len() == 3);
    if digits.is_empty()
        || !all_digits(&digits)
        || !all_digits(decimals)
        || (digits.len() > 1 && digits.starts_with('0'))
        || digits.len() + decimals.len() > 15
        || (has_commas && !grouped)
    {
        return None;
    }

    let mut format = String::from(if has_commas { "#,##0" } else { "0" });
    if !decimals.is_empty() {
        format += ".";
        format += &"0".repeat(decimals.len());
    }
    Some((text.replace(',', "").parse().ok()?, format))
}

/// 存成同名的 .xlsx；已存在就加編號，不覆蓋舊檔。
fn save_new(input: &Path, data: &[u8]) -> std::io::Result<PathBuf> {
    let stem = input.file_stem().unwrap_or_default().to_string_lossy();
    let mut number = 0;
    loop {
        let name = match number {
            0 => format!("{stem}.xlsx"),
            n => format!("{stem} ({n}).xlsx"),
        };
        let output = input.with_file_name(name);
        match File::create_new(&output) {
            Ok(mut file) => return file.write_all(data).map(|()| output),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => number += 1,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests;
