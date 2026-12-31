use super::*;

/// 用繪圖指令組出 PDF，每個字串一頁。F1 是英文字型，F2 是未內嵌的繁體中文字型。
fn pdf(pages: &[&str]) -> Vec<u8> {
    let kids: String = (0..pages.len())
        .map(|i| format!("{} 0 R ", 7 + i * 2))
        .collect();
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_string(),
        format!("<</Type/Pages/Kids[{kids}]/Count {}>>", pages.len()),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_string(),
        "<</Type/Font/Subtype/Type0/BaseFont/MSung-Light\
         /Encoding/UniCNS-UTF16-H/DescendantFonts[5 0 R]>>"
            .to_string(),
        "<</Type/Font/Subtype/CIDFontType0/BaseFont/MSung-Light\
         /CIDSystemInfo<</Registry(Adobe)/Ordering(CNS1)/Supplement 4>>\
         /FontDescriptor 6 0 R>>"
            .to_string(),
        "<</Type/FontDescriptor/FontName/MSung-Light/Flags 4>>".to_string(),
    ];
    for content in pages {
        objects.push(format!(
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 400 400]/Contents {} 0 R\
             /Resources<</Font<</F1 3 0 R/F2 4 0 R>>>>>>",
            objects.len() + 2
        ));
        objects.push(format!(
            "<</Length {}>>stream\n{content}\nendstream",
            content.len()
        ));
    }
    let mut out = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (number, object) in (1..).zip(&objects) {
        offsets.push(out.len());
        out += &format!("{number} 0 obj\n{object}\nendobj\n");
    }
    let xref = out.len();
    out += &format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for offset in offsets {
        out += &format!("{offset:010} 00000 n \n");
    }
    out += &format!(
        "trailer<</Size {}/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF",
        objects.len() + 1
    );
    out.into_bytes()
}

fn text(x: i32, y: i32, value: &str) -> String {
    format!("BT /F1 12 Tf {x} {y} Td ({value}) Tj ET\n")
}

/// 儲存格的列範圍、欄範圍與文字
type Layout = ((usize, usize), (usize, usize), String);

fn cell(rows: (usize, usize), cols: (usize, usize), text: &str) -> Layout {
    (rows, cols, text.into())
}

fn layout(cells: &[Cell]) -> Vec<Layout> {
    let cells = cells.iter();
    cells.map(|c| (c.rows, c.cols, c.text())).collect()
}

fn only_table(content: &str) -> Vec<Layout> {
    let tables = extract(pdf(&[content])).unwrap().tables;
    assert_eq!(tables.len(), 1);
    layout(&tables[0])
}

/// 2 欄 3 列：第一列跨欄，第一欄第 2、3 列跨列
#[test]
fn merged_cells() {
    let lines = "50 350 200 -90 re S 50 320 m 250 320 l S 150 290 m 250 290 l S \
                 150 320 m 150 260 l S\n";
    let content = lines.to_string()
        + &text(60, 330, "Title")
        + &text(60, 285, "Left")
        + &text(160, 300, "A 1")
        + &text(160, 270, "00123");
    assert_eq!(
        only_table(&content),
        [
            cell((0, 0), (0, 1), "Title"),
            cell((1, 2), (0, 0), "Left"),
            cell((1, 1), (1, 1), "A 1"),
            cell((2, 2), (1, 1), "00123"),
        ]
    );
}

/// 左右沒封口的表格，最外側兩欄不能漏
#[test]
fn open_sides() {
    let lines = "50 350 m 350 350 l S 50 320 m 350 320 l S 200 350 m 200 320 l S\n";
    let content = lines.to_string() + &text(60, 330, "L") + &text(210, 330, "R");
    assert_eq!(
        only_table(&content),
        [cell((0, 0), (0, 0), "L"), cell((0, 0), (1, 1), "R")]
    );
}

/// 同頁與跨頁的表格都接在同一個工作表；沒有表格的頁不佔位置
#[test]
fn all_tables_share_a_sheet() {
    let lines = "50 350 200 -60 re S 50 320 m 250 320 l S 150 350 m 150 290 l S\n\
                 50 200 200 -30 re S 150 200 m 150 170 l S\n";
    let content = lines.to_string()
        + &text(60, 330, "A")
        + &text(160, 330, "B")
        + &text(60, 300, "1")
        + &text(160, 300, "2")
        + &text(60, 180, "C")
        + &text(160, 180, "3");
    let last = "50 350 100 -30 re S 100 350 m 100 320 l S\n".to_string() + &text(60, 330, "D");
    let document = extract(pdf(&[&content, "", &last])).unwrap();
    assert_eq!(document.tables.len(), 3);
    assert_eq!(document.pages_without_table, [2]);
    let numbers: Vec<_> = document.pages.iter().map(|(number, _)| *number).collect();
    assert_eq!(numbers, [1, 3]);
    let cells = stack_tables(document.tables);
    assert_eq!(
        layout(&cells),
        [
            cell((0, 0), (0, 0), "A"),
            cell((0, 0), (1, 1), "B"),
            cell((1, 1), (0, 0), "1"),
            cell((1, 1), (1, 1), "2"),
            cell((2, 2), (0, 0), "C"),
            cell((2, 2), (1, 1), "3"),
            cell((3, 3), (0, 0), "D"),
            cell((3, 3), (1, 1), ""),
        ]
    );
    build_workbook(&cells, &document.pages).unwrap();
}

fn table(cells: &[Layout]) -> Vec<Cell> {
    let cells = cells.iter().cloned();
    cells
        .map(|(rows, cols, text)| Cell {
            rows,
            cols,
            runs: if text.is_empty() {
                vec![]
            } else {
                vec![(0, text)]
            },
            fill: None,
            borders: crate::table::Borders {
                top: None,
                bottom: None,
                left: None,
                right: None,
            },
        })
        .collect()
}

/// 每列兩格的表格
fn rows(texts: &[[&str; 2]]) -> Vec<Cell> {
    let cells: Vec<_> = (0..)
        .zip(texts)
        .flat_map(|(r, [a, b])| [cell((r, r), (0, 0), a), cell((r, r), (1, 1), b)])
        .collect();
    table(&cells)
}

fn stacked_texts(tables: Vec<Vec<Cell>>) -> Vec<String> {
    stack_tables(tables).iter().map(Cell::text).collect()
}

/// 只刪標題，內容和標題下第一列相同也要留著
#[test]
fn repeated_header_is_dropped() {
    let page = || rows(&[["品名", "數量"], ["筆", "1"]]);
    assert_eq!(
        layout(&stack_tables(vec![page(), page(), page()])),
        layout(&rows(&[
            ["品名", "數量"],
            ["筆", "1"],
            ["筆", "1"],
            ["筆", "1"]
        ]))
    );
}

/// 大標題加上有跨列合併的兩列標題，共三列
#[test]
fn multi_row_header_is_dropped() {
    let page = |value| {
        table(&[
            cell((0, 0), (0, 2), "報表"),
            cell((1, 2), (0, 0), "品名"),
            cell((1, 1), (1, 2), "數量"),
            cell((2, 2), (1, 1), "進"),
            cell((2, 2), (2, 2), "出"),
            cell((3, 4), (0, 0), value),
            cell((3, 4), (1, 1), "1"),
            cell((3, 4), (2, 2), "2"),
        ])
    };
    let cells = layout(&stack_tables(vec![page("筆"), page("紙")]));
    assert_eq!(cells.len(), 11);
    assert_eq!(cells[8], cell((5, 6), (0, 0), "紙"));
}

/// 中間隔著別張表、只有標題，或第一列空白時都不能刪
#[test]
fn other_first_rows_are_kept() {
    let a = || rows(&[["A", "B"], ["1", "2"]]);
    let b = || rows(&[["C", "D"], ["3", "4"]]);
    assert_eq!(stacked_texts(vec![a(), b(), a()]).len(), 12);
    let only_header = || rows(&[["A", "B"]]);
    assert_eq!(stacked_texts(vec![a(), only_header()]).len(), 6);
    let blank = || rows(&[["", ""], ["1", "2"]]);
    assert_eq!(stacked_texts(vec![blank(), blank()]).len(), 8);
}

/// 跨欄的字有三行、跨兩列的字有四行，Excel 不會自動加高；其餘的列放得下
#[test]
fn merged_cells_get_enough_height() {
    let cells = table(&[
        cell((0, 0), (0, 1), "1\n2\n3"),
        cell((1, 1), (0, 0), "1\n2"),
        cell((1, 1), (1, 1), "1"),
        cell((2, 3), (0, 0), "1\n2\n3\n4"),
        cell((2, 2), (1, 1), "1"),
        cell((3, 3), (1, 1), "1"),
        cell((4, 5), (0, 0), "1\n2"),
        cell((4, 4), (1, 1), ""),
        cell((5, 5), (1, 1), ""),
    ]);
    assert_eq!(rows_to_heighten(&cells), [(0, 3.0), (2, 2.0), (3, 2.0)]);
    build_workbook(&cells, &[]).unwrap();
}

/// 紅框、藍底白字；第二格沒底色，黑字後接紅字，白字改黑字才看得到
#[test]
fn keeps_colors() {
    let content = "0 0 1 rg 50 300 100 50 re f 1 0 0 RG\n\
        50 350 200 -50 re S 150 350 m 150 300 l S\n\
        1 g BT /F1 12 Tf 60 320 Td (Head) Tj ET\n\
        0 g BT /F1 12 Tf 160 330 Td (A) Tj 1 0 0 rg (B) Tj ET\n\
        1 g BT /F1 12 Tf 160 310 Td (C) Tj ET\n";
    let tables = extract(pdf(&[content])).unwrap().tables;
    let [head, body] = &tables[0][..] else {
        panic!("應該有兩格");
    };
    assert_eq!(head.fill, Some(0x0000FF));
    assert_eq!(head.runs, [(0xFFFFFF, "Head".to_string())]);
    for border in [&head.borders, &body.borders] {
        let sides = [border.top, border.bottom, border.left, border.right];
        assert_eq!(sides.map(|line| line.unwrap().color), [0xFF0000; 4]);
    }
    assert_eq!(body.fill, None);
    assert_eq!(
        body.runs,
        [
            (0x000000, "A".to_string()),
            (0xFF0000, "B\n".to_string()),
            (0x000000, "C".to_string()),
        ]
    );
    build_workbook(&tables[0], &[]).unwrap();
}

/// 裁切範圍外的底色看不到；後畫的白色會蓋住先畫的顏色
#[test]
fn hidden_fills_are_ignored() {
    let content = "q 50 300 100 50 re W n 0 1 0 rg 0 0 400 400 re f Q\n\
        0 0 1 rg 250 300 100 50 re f 1 g 250 300 100 50 re f 0 g\n\
        50 350 300 -50 re S 150 350 m 150 300 l S 250 350 m 250 300 l S\n";
    let content = content.to_string() + &text(60, 320, "A");
    let tables = extract(pdf(&[&content])).unwrap().tables;
    let fills: Vec<_> = tables[0].iter().map(|c| c.fill).collect();
    assert_eq!(fills, [Some(0x00FF00), None, None]);
}

/// 框線畫在圖片裡，且被切成上下兩張圖；第一列是灰底，文字是真的文字
#[test]
fn borders_inside_images() {
    // 200x60 的 2x2 表格，外框貼著圖片邊緣，中間的橫線在 y=30、直線在 x=100
    let strip = |rows: std::ops::Range<usize>| {
        let mut hex = String::new();
        for y in rows.clone() {
            for x in 0..200 {
                let line = [0, 30, 59].contains(&y) || [0, 100, 199].contains(&x);
                hex += match line {
                    true => "00",
                    false if y < 30 => "C0",
                    false => "FF",
                };
            }
        }
        let height = rows.len();
        format!(
            "q 200 0 0 {height} 50 {} cm BI /W 200 /H {height} /CS /G /BPC 8 /F /AHx ID {hex}> EI Q\n",
            350 - rows.end
        )
    };
    // 切在橫線下方 5pt，剩下的一小段直線也要接得起來
    let content = strip(0..35)
        + &strip(35..60)
        + &text(60, 330, "A")
        + &text(160, 330, "B")
        + &text(60, 300, "1")
        + &text(160, 300, "2");
    assert_eq!(
        only_table(&content),
        [
            cell((0, 0), (0, 0), "A"),
            cell((0, 0), (1, 1), "B"),
            cell((1, 1), (0, 0), "1"),
            cell((1, 1), (1, 1), "2"),
        ]
    );
}

/// 整頁版面中有字的儲存格
fn page_layout(page: &Sheet) -> Vec<Layout> {
    let cells = page.cells.iter().filter(|(_, cell)| !cell.runs.is_empty());
    cells
        .map(|((row, col), cell)| {
            let text = cell.runs.iter().map(|(_, text)| text.as_str()).collect();
            ((*row, cell.last.0), (*col, cell.last.1), text)
        })
        .collect()
}

/// 表格外的字照原位置排；橫跨整張表的格子拆開來放，裡面的數字合併到放得下，框線不能少
#[test]
fn page_sheet_keeps_text_outside_tables() {
    let content = "50 300 300 -60 re S 50 270 m 350 270 l S\n\
        150 300 m 150 270 l S 250 300 m 250 270 l S\n"
        .to_string()
        + &text(60, 340, "Title")
        + &text(300, 340, "No. 5")
        + &text(60, 280, "A")
        + &text(160, 280, "B")
        + &text(260, 280, "C")
        + &text(60, 250, "Total")
        + &text(230, 250, "1,234,567")
        + &text(60, 200, "Note");
    let document = extract(pdf(&[&content])).unwrap();
    let (_, page) = &document.pages[0];
    assert_eq!(page.xs, [50.0, 150.0, 250.0, 350.0]);
    assert_eq!(
        page_layout(page),
        [
            cell((0, 0), (0, 0), "Title"),
            cell((0, 0), (2, 2), "No. 5"),
            cell((1, 1), (0, 0), "A"),
            cell((1, 1), (1, 1), "B"),
            cell((1, 1), (2, 2), "C"),
            cell((3, 3), (0, 0), "Total"),
            cell((3, 3), (1, 2), "1,234,567"),
            cell((5, 5), (0, 0), "Note"),
        ]
    );
    // 縮排讓字對準原本的位置；表格裡的字放不下時縮小，表格外的字則往右延伸
    let number_label = &page.cells[&(0, 2)];
    assert_eq!((number_label.indent, number_label.shrink), (5, false));
    assert!(page.cells[&(1, 0)].shrink);
    let total = &page.cells[&(3, 1)];
    assert_eq!((total.horizontal, total.shrink), (Align::End, true));
    let borders = total.borders;
    let sides = [borders.top, borders.bottom, borders.left, borders.right];
    assert_eq!(sides.map(|line| line.is_some()), [false, true, false, true]);
    // 最後一列原本只有一個字高，在 Excel 裡放不下一行字
    assert!(page.row_heights[5] > 16.0);
    build_workbook(&[], &document.pages).unwrap();
}

/// 跨兩列的字有四行，原本的行距比 Excel 的小，兩列都要加高
#[test]
fn page_rows_grow_for_merged_cells() {
    let content = (0..4).fold(
        "50 300 200 -50 re S 150 300 m 150 250 l S 150 275 m 250 275 l S\n".to_string()
            + &text(160, 285, "1")
            + &text(160, 260, "2"),
        |content, line| content + &text(60, 290 - line * 12, "Line"),
    );
    let document = extract(pdf(&[&content])).unwrap();
    let (_, page) = &document.pages[0];
    assert_eq!(page_layout(page)[0].0, (0, 1));
    assert!(page.row_heights.iter().sum::<f64>() > 65.0);
}

/// 沒有表格的頁面也要輸出，圖片放在原本的位置
#[test]
fn page_without_table_keeps_pictures() {
    let content = "q 40 0 0 20 300 340 cm BI /W 2 /H 1 /CS /G /BPC 8 /F /AHx ID 0080> EI Q\n";
    let document = extract(pdf(&[&(content.to_string() + &text(60, 340, "Hello"))])).unwrap();
    assert!(document.tables.is_empty());
    let (_, page) = &document.pages[0];
    let [picture] = &page.pictures[..] else {
        panic!("應該有一張圖片");
    };
    let area = picture.area;
    assert_eq!(
        [area.x0, area.y0, area.x1, area.y1].map(f64::round),
        [300.0, 40.0, 340.0, 60.0]
    );
    let workbook = build_workbook(&[], &document.pages).unwrap();
    let name = b"xl/media/image1.png";
    assert!(workbook.windows(name.len()).any(|bytes| bytes == name));
}

/// 海報或浮水印的字可能比 Excel 允許的還大，照抄的話整個檔案都打不開
#[test]
fn font_size_stays_within_excel_limits() {
    let content = "BT /F1 600 Tf 10 100 Td (Big) Tj ET\n";
    let document = extract(pdf(&[content])).unwrap();
    let (_, page) = &document.pages[0];
    let runs = page.cells.values().flat_map(|cell| &cell.runs);
    let largest = runs.map(|(style, _)| style.size).fold(0.0, f64::max);
    assert_eq!(largest, 409.0);
}

/// 疊在字上面的空白不能把字拆開，真正的空白要留著
#[test]
fn overlaid_spaces_do_not_split_words() {
    let content = "50 350 200 -50 re S 150 350 m 150 300 l S\n".to_string()
        + &text(60, 320, "12345 678")
        + &text(62, 320, "      ")
        // 字寬標成實際的兩倍，空白和前後的字看起來重疊
        + "BT /F2 12 Tf 160 320 Td <0041> Tj 6 0 Td <0020> Tj 6 0 Td <0042> Tj ET\n";
    assert_eq!(
        only_table(&content),
        [
            cell((0, 0), (0, 0), "12345 678"),
            cell((0, 0), (1, 1), "A B")
        ]
    );
}

/// 中文、格內換行、重複疊字的假粗體
#[test]
fn chinese_multiline_and_fake_bold() {
    let content = "50 350 200 -50 re S 150 350 m 150 300 l S\n\
        BT /F2 12 Tf 60 330 Td <59D3540D> Tj ET\n\
        BT /F2 12 Tf 60 310 Td <6578> Tj ET\n\
        BT /F1 12 Tf 160 320 Td (11) Tj ET\n\
        BT /F1 12 Tf 160.4 320 Td (11) Tj ET\n";
    assert_eq!(
        only_table(content),
        [cell((0, 0), (0, 0), "姓名\n數"), cell((0, 0), (1, 1), "11")]
    );
}

#[test]
fn explains_why_nothing_was_found() {
    let error = |data| extract(data).err().unwrap();
    assert!(error(pdf(&[""])).contains("掃描檔"));
    assert!(error(b"not a pdf".to_vec()).contains("有效"));
}

#[test]
fn never_overwrites_existing_output() {
    let dir = std::env::temp_dir().join(format!("pdf2excel-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("a.b.pdf");
    let first = save_new(&input, b"1").unwrap();
    let second = save_new(&input, b"2").unwrap();
    let kept = fs::read(&first).unwrap();
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(first.file_name().unwrap(), "a.b.xlsx");
    assert_eq!(second.file_name().unwrap(), "a.b (1).xlsx");
    assert_eq!(kept, b"1");
}

#[test]
fn numbers_keep_their_written_form() {
    let number = |value, format: &str| Some((value, format.to_string()));
    assert_eq!(parse_number("97"), number(97.0, "0"));
    assert_eq!(parse_number("0"), number(0.0, "0"));
    assert_eq!(parse_number("-1,234,567"), number(-1234567.0, "#,##0"));
    assert_eq!(parse_number("1,234.50"), number(1234.5, "#,##0.00"));
    assert_eq!(parse_number("0.05"), number(0.05, "0.00"));
    assert_eq!(
        parse_number("123456789012345"),
        number(123456789012345.0, "0")
    );
}

#[test]
fn text_that_would_change_stays_text() {
    for text in [
        "",
        "-",
        ".",
        ".5",
        "5.",
        "00123",
        "1,23",
        "1234,567",
        "1.2.3",
        "--1",
        "12%",
        "1e5",
        "inf",
        "NaN",
        "2026-12-30",
        "1\n2",
        "1 2",
        "1234567890123456",
        "１２",
    ] {
        assert_eq!(parse_number(text), None, "{text:?}");
    }
}
