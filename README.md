# pdf2excel

把 PDF 裡有框線的表格轉成 Excel 的 Windows 小工具。

## 使用

1. 開啟 `pdf2excel.exe`
2. 把 PDF 拖進視窗，或按一下選擇檔案（可多選）
3. Excel 會存在 PDF 旁邊，檔名相同；已存在就加編號，不覆蓋舊檔

## 輸出

- 整份 PDF 的表格都放在同一個工作表，依頁序由上往下接在一起
- 表格開頭的標題和前一張完全相同時，只保留第一次
- 保留合併儲存格、格內換行，以及文字、底色、框線的顏色
- 數字存成數值；`00123` 這類編號維持文字

## 限制

- 只轉有框線的表格，表格外的文字不會輸出
- 不支援掃描檔和有密碼的 PDF
- 漸層或圖片做的底色不會保留
- 無法辨識的字會顯示為 `�`

## 建置

需要 Rust：

```
cargo test
cargo build --release
```

產出在 `target/release/pdf2excel.exe`。

## 上架 Microsoft Store

見 [msix/README.md](msix/README.md)。
