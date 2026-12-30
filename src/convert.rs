//! PDF 轉 Excel：所有表格放在同一個工作表，存在 PDF 旁邊。

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use hayro_interpret::InterpreterCache;
use hayro_interpret::hayro_syntax::{LoadPdfError, Pdf};
use rust_xlsxwriter::{Color, Format, FormatAlign, FormatBorder, Workbook, XlsxError};

use crate::pdf::{Rgb, read_page};
use crate::table::{Cell, find_tables};

pub struct Summary {
    pub output: PathBuf,
    pub tables: usize,
    /// 沒抓到表格的頁碼（從 1 起算）
    pub pages_without_table: Vec<usize>,
    /// 有字無法辨識，在 Excel 裡以 � 表示
    pub has_unreadable_text: bool,
}

pub fn convert(input: &Path) -> Result<Summary, String> {
    let data = fs::read(input).map_err(|e| format!("無法讀取檔案：{e}"))?;
    let (tables, pages_without_table) = extract(data)?;
    let table_count = tables.len();
    let cells = stack_tables(tables);
    let workbook = build_workbook(&cells).map_err(|e| format!("無法產生 Excel：{e}"))?;
    let output = save_new(input, &workbook).map_err(|e| format!("無法寫入 Excel：{e}"))?;
    Ok(Summary {
        output,
        tables: table_count,
        pages_without_table,
        has_unreadable_text: cells
            .iter()
            .any(|c| c.text().contains(char::REPLACEMENT_CHARACTER)),
    })
}

/// 依頁序回傳所有表格，以及沒有表格的頁碼。
fn extract(data: Vec<u8>) -> Result<(Vec<Vec<Cell>>, Vec<usize>), String> {
    let pdf = Pdf::new(data).map_err(|e| match e {
        LoadPdfError::Decryption(_) => "PDF 有密碼保護，請先解除密碼",
        LoadPdfError::Invalid => "不是有效的 PDF 檔",
    })?;

    let cache = InterpreterCache::new();
    let mut tables = Vec::new();
    let mut pages_without_table = Vec::new();
    let mut has_text = false;
    for (page, content) in (1..).zip(pdf.pages().iter().map(|p| read_page(p, &cache))) {
        has_text |= !content.glyphs.is_empty();
        let mut found = find_tables(&content);
        if found.is_empty() {
            pages_without_table.push(page);
        }
        tables.append(&mut found);
    }

    if !tables.is_empty() {
        Ok((tables, pages_without_table))
    } else if has_text {
        Err("找不到有框線的表格".into())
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
    let border = |color: Option<Rgb>| color.map_or(Color::Automatic, Color::RGB);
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

fn build_workbook(cells: &[Cell]) -> Result<Vec<u8>, XlsxError> {
    let base = Format::new()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin);

    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.set_name("表格")?;
    for cell in cells {
        let (top, bottom) = (cell.rows.0 as u32, cell.rows.1 as u32);
        let (left, right) = (cell.cols.0 as u16, cell.cols.1 as u16);
        let format = cell_format(&base, cell);
        if (top, left) == (bottom, right) {
            sheet.write_string_with_format(top, left, cell.text(), &format)?;
        } else {
            sheet.merge_range(top, left, bottom, right, &cell.text(), &format)?;
        }
        // 一格有多種文字顏色時，改寫成分段上色的文字
        if cell.runs.len() > 1 {
            let fonts: Vec<Format> = cell
                .runs
                .iter()
                .map(|(color, _)| Format::new().set_font_color(Color::RGB(*color)))
                .collect();
            let runs: Vec<(&Format, &str)> = fonts
                .iter()
                .zip(&cell.runs)
                .map(|(font, (_, text))| (font, text.as_str()))
                .collect();
            sheet.write_rich_string_with_format(top, left, &runs, &format)?;
        }
    }
    sheet.autofit();
    // 自動欄寬不計千分位與補零，所以先以文字算好欄寬，再換成數值
    for cell in cells {
        if let Some((number, num_format)) = parse_number(&cell.text()) {
            let format = cell_format(&base, cell).set_num_format(num_format);
            let (row, col) = (cell.rows.0 as u32, cell.cols.0 as u16);
            sheet.write_number_with_format(row, col, number, &format)?;
        }
    }
    workbook.save_to_buffer()
}

/// 轉成數值，並附上能維持原本寫法的 Excel 格式。
/// 開頭是 0 的編號，或超過 Excel 精度（15 位）的數字會失真，回傳 `None` 維持文字。
fn parse_number(text: &str) -> Option<(f64, String)> {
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
