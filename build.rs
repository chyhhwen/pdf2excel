//! 把圖示與作者寫進 exe（檔案內容 > 詳細資料）。

fn main() -> std::io::Result<()> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=assets/icon.ico");
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .set("CompanyName", "chyhhwen")
        .set("LegalCopyright", "Copyright (c) 2026 chyhhwen")
        .compile()
}
