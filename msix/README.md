# MSIX 打包

產生上架 Microsoft Store 用的套件。

## 檔案

- `identity.psd1`：Partner Center 的產品身分識別，**上架前必填**
- `AppxManifest.xml`：套件資訊範本，`{{...}}` 由腳本填入
- `Assets/`：各尺寸圖示
- `build.ps1`：打包腳本

## 打包

1. 在 Partner Center 保留應用程式名稱，把「產品管理 → 產品身分識別」的值原樣填進 `identity.psd1`
2. 打包，兩種方式擇一：
   - 本機（需要 Rust 與 Windows SDK），在專案根目錄執行，產出在 `target/msix/`：

     ```
     powershell -ExecutionPolicy Bypass -File msix/build.ps1
     ```

   - GitHub Actions：推到 `main` 後，從執行結果下載 `pdf2excel-msix-x64`，解壓縮取得 `.msix`
3. 把 `.msix` 上傳到 Partner Center

## 注意

- 套件沒有簽章，不能直接點兩下安裝；上架後由商店簽章
- 更新版本要調高 `Cargo.toml` 的 `version`，第一碼不能是 0
- 送審時要說明 `runFullTrust` 的用途：執行 Win32 桌面程式，並把 Excel 存在使用者選的 PDF 旁邊
