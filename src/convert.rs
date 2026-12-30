//! PDF 轉 Excel：每頁一個工作表，存在 PDF 旁邊。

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
    pub sheets: usize,
    /// 沒抓到表格的頁碼（從 1 起算）
    pub pages_without_table: Vec<usize>,
    /// 有字無法辨識，在 Excel 裡以 � 表示
    pub has_unreadable_text: bool,
}

/// 一頁的所有表格，已排進同一個工作表
struct PageSheet {
    page: usize,
    cells: Vec<Cell>,
}

pub fn convert(input: &Path) -> Result<Summary, String> {
    let data = fs::read(input).map_err(|e| format!("無法讀取檔案：{e}"))?;
    let (sheets, pages_without_table) = extract(data)?;
    let workbook = build_workbook(&sheets).map_err(|e| format!("無法產生 Excel：{e}"))?;
    let output = save_new(input, &workbook).map_err(|e| format!("無法寫入 Excel：{e}"))?;
    Ok(Summary {
        output,
        sheets: sheets.len(),
        pages_without_table,
        has_unreadable_text: sheets
            .iter()
            .flat_map(|s| &s.cells)
            .any(|c| c.text().contains(char::REPLACEMENT_CHARACTER)),
    })
}

fn extract(data: Vec<u8>) -> Result<(Vec<PageSheet>, Vec<usize>), String> {
    let pdf = Pdf::new(data).map_err(|e| match e {
        LoadPdfError::Decryption(_) => "PDF 有密碼保護，請先解除密碼",
        LoadPdfError::Invalid => "不是有效的 PDF 檔",
    })?;

    let cache = InterpreterCache::new();
    let mut sheets = Vec::new();
    let mut pages_without_table = Vec::new();
    let mut has_text = false;
    for (page, content) in (1..).zip(pdf.pages().iter().map(|p| read_page(p, &cache))) {
        has_text |= !content.glyphs.is_empty();
        let found = find_tables(&content);
        if found.is_empty() {
            pages_without_table.push(page);
        } else {
            let cells = stack_tables(found);
            sheets.push(PageSheet { page, cells });
        }
    }

    if !sheets.is_empty() {
        Ok((sheets, pages_without_table))
    } else if has_text {
        Err("找不到有框線的表格".into())
    } else {
        Err("PDF 裡沒有文字，可能是掃描檔，目前不支援".into())
    }
}

/// 把同一頁的表格由上往下排，中間空一列。
fn stack_tables(tables: Vec<Vec<Cell>>) -> Vec<Cell> {
    let mut stacked = Vec::new();
    let mut offset = 0;
    for mut table in tables {
        let height = table.iter().map(|c| c.rows.1 + 1).max().unwrap_or(0);
        for cell in &mut table {
            cell.rows.0 += offset;
            cell.rows.1 += offset;
        }
        stacked.append(&mut table);
        offset += height + 1;
    }
    stacked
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

fn build_workbook(sheets: &[PageSheet]) -> Result<Vec<u8>, XlsxError> {
    let base = Format::new()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin);

    let mut workbook = Workbook::new();
    for page_sheet in sheets {
        let sheet = workbook.add_worksheet();
        sheet.set_name(format!("第{}頁", page_sheet.page))?;
        for cell in &page_sheet.cells {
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
        for cell in &page_sheet.cells {
            if let Some((number, num_format)) = parse_number(&cell.text()) {
                let format = cell_format(&base, cell).set_num_format(num_format);
                let (row, col) = (cell.rows.0 as u32, cell.cols.0 as u16);
                sheet.write_number_with_format(row, col, number, &format)?;
            }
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
