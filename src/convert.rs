//! PDF 轉 Excel：每張表格一個工作表，存在 PDF 旁邊。

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use hayro_interpret::InterpreterCache;
use hayro_interpret::hayro_syntax::{LoadPdfError, Pdf};
use rust_xlsxwriter::{Format, FormatAlign, FormatBorder, Workbook, XlsxError};

use crate::pdf::read_page;
use crate::table::{Cell, find_tables};

pub struct Summary {
    pub output: PathBuf,
    pub tables: usize,
    /// 沒抓到表格的頁碼（從 1 起算）
    pub pages_without_table: Vec<usize>,
    /// 有字無法辨識，在 Excel 裡以 � 表示
    pub has_unreadable_text: bool,
}

struct PageTable {
    page: usize,
    index: usize,
    cells: Vec<Cell>,
}

pub fn convert(input: &Path) -> Result<Summary, String> {
    let data = fs::read(input).map_err(|e| format!("無法讀取檔案：{e}"))?;
    let (tables, pages_without_table) = extract(data)?;
    let workbook = build_workbook(&tables).map_err(|e| format!("無法產生 Excel：{e}"))?;
    let output = save_new(input, &workbook).map_err(|e| format!("無法寫入 Excel：{e}"))?;
    Ok(Summary {
        output,
        tables: tables.len(),
        pages_without_table,
        has_unreadable_text: tables
            .iter()
            .flat_map(|t| &t.cells)
            .any(|c| c.text.contains(char::REPLACEMENT_CHARACTER)),
    })
}

fn extract(data: Vec<u8>) -> Result<(Vec<PageTable>, Vec<usize>), String> {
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
        let found = find_tables(&content);
        if found.is_empty() {
            pages_without_table.push(page);
        }
        tables.extend(
            (1..)
                .zip(found)
                .map(|(index, cells)| PageTable { page, index, cells }),
        );
    }

    if !tables.is_empty() {
        Ok((tables, pages_without_table))
    } else if has_text {
        Err("找不到有框線的表格".into())
    } else {
        Err("PDF 裡沒有文字，可能是掃描檔，目前不支援".into())
    }
}

fn build_workbook(tables: &[PageTable]) -> Result<Vec<u8>, XlsxError> {
    let format = Format::new()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin);

    let mut workbook = Workbook::new();
    for table in tables {
        let sheet = workbook.add_worksheet();
        sheet.set_name(format!("第{}頁-表{}", table.page, table.index))?;
        for cell in &table.cells {
            let (top, bottom) = (cell.rows.0 as u32, cell.rows.1 as u32);
            let (left, right) = (cell.cols.0 as u16, cell.cols.1 as u16);
            if (top, left) == (bottom, right) {
                sheet.write_string_with_format(top, left, &cell.text, &format)?;
            } else {
                sheet.merge_range(top, left, bottom, right, &cell.text, &format)?;
            }
        }
        sheet.autofit();
        // 自動欄寬不計千分位與補零，所以先以文字算好欄寬，再換成數值
        for cell in &table.cells {
            if let Some((number, num_format)) = parse_number(&cell.text) {
                let format = format.clone().set_num_format(num_format);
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
