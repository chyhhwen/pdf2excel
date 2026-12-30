use super::*;

/// 用頁面繪圖指令組出單頁 PDF。F1 是英文字型，F2 是未內嵌的繁體中文字型。
fn pdf(content: &str) -> Vec<u8> {
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_string(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_string(),
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 400 400]/Contents 4 0 R\
         /Resources<</Font<</F1 5 0 R/F2 6 0 R>>>>>>"
            .to_string(),
        format!("<</Length {}>>stream\n{content}\nendstream", content.len()),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_string(),
        "<</Type/Font/Subtype/Type0/BaseFont/MSung-Light\
         /Encoding/UniCNS-UTF16-H/DescendantFonts[7 0 R]>>"
            .to_string(),
        "<</Type/Font/Subtype/CIDFontType0/BaseFont/MSung-Light\
         /CIDSystemInfo<</Registry(Adobe)/Ordering(CNS1)/Supplement 4>>\
         /FontDescriptor 8 0 R>>"
            .to_string(),
        "<</Type/FontDescriptor/FontName/MSung-Light/Flags 4>>".to_string(),
    ];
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

fn layout(sheet: &PageSheet) -> Vec<Layout> {
    let cells = sheet.cells.iter();
    cells.map(|c| (c.rows, c.cols, c.text())).collect()
}

fn only_sheet(content: &str) -> Vec<Layout> {
    let (sheets, _) = extract(pdf(content)).unwrap();
    assert_eq!(sheets.len(), 1);
    layout(&sheets[0])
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
        only_sheet(&content),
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
        only_sheet(&content),
        [cell((0, 0), (0, 0), "L"), cell((0, 0), (1, 1), "R")]
    );
}

/// 同一頁的多張表格放在同一個工作表，中間空一列
#[test]
fn tables_on_one_page_share_a_sheet() {
    let lines = "50 350 200 -60 re S 50 320 m 250 320 l S 150 350 m 150 290 l S\n\
                 50 200 200 -30 re S 150 200 m 150 170 l S\n";
    let content = lines.to_string()
        + &text(60, 330, "A")
        + &text(160, 330, "B")
        + &text(60, 300, "1")
        + &text(160, 300, "2")
        + &text(60, 180, "C")
        + &text(160, 180, "3");
    let (sheets, _) = extract(pdf(&content)).unwrap();
    assert_eq!(sheets.len(), 1);
    assert_eq!(
        layout(&sheets[0]),
        [
            cell((0, 0), (0, 0), "A"),
            cell((0, 0), (1, 1), "B"),
            cell((1, 1), (0, 0), "1"),
            cell((1, 1), (1, 1), "2"),
            cell((3, 3), (0, 0), "C"),
            cell((3, 3), (1, 1), "3"),
        ]
    );
    build_workbook(&sheets).unwrap();
}

/// 紅框、藍底白字；第二格沒底色，黑字後接紅字，白字改黑字才看得到
#[test]
fn keeps_colors() {
    let content = "0 0 1 rg 50 300 100 50 re f 1 0 0 RG\n\
        50 350 200 -50 re S 150 350 m 150 300 l S\n\
        1 g BT /F1 12 Tf 60 320 Td (Head) Tj ET\n\
        0 g BT /F1 12 Tf 160 330 Td (A) Tj 1 0 0 rg (B) Tj ET\n\
        1 g BT /F1 12 Tf 160 310 Td (C) Tj ET\n";
    let (sheets, _) = extract(pdf(content)).unwrap();
    let [head, body] = &sheets[0].cells[..] else {
        panic!("應該有兩格");
    };
    assert_eq!(head.fill, Some(0x0000FF));
    assert_eq!(head.runs, [(0xFFFFFF, "Head".to_string())]);
    for border in [&head.borders, &body.borders] {
        let sides = [border.top, border.bottom, border.left, border.right];
        assert_eq!(sides, [Some(0xFF0000); 4]);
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
    build_workbook(&sheets).unwrap();
}

/// 裁切範圍外的底色看不到；後畫的白色會蓋住先畫的顏色
#[test]
fn hidden_fills_are_ignored() {
    let content = "q 50 300 100 50 re W n 0 1 0 rg 0 0 400 400 re f Q\n\
        0 0 1 rg 250 300 100 50 re f 1 g 250 300 100 50 re f 0 g\n\
        50 350 300 -50 re S 150 350 m 150 300 l S 250 350 m 250 300 l S\n";
    let content = content.to_string() + &text(60, 320, "A");
    let (sheets, _) = extract(pdf(&content)).unwrap();
    let fills: Vec<_> = sheets[0].cells.iter().map(|c| c.fill).collect();
    assert_eq!(fills, [Some(0x00FF00), None, None]);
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
        only_sheet(content),
        [cell((0, 0), (0, 0), "姓名\n數"), cell((0, 0), (1, 1), "11")]
    );
}

#[test]
fn explains_why_nothing_was_found() {
    let error = |data| extract(data).err().unwrap();
    assert!(error(pdf(&text(60, 330, "no table"))).contains("框線"));
    assert!(error(pdf("")).contains("掃描檔"));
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
