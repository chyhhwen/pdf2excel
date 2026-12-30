//! 把作者寫進 exe 的版本資訊（檔案內容 > 詳細資料）。

fn main() -> std::io::Result<()> {
    println!("cargo::rerun-if-changed=build.rs");
    winresource::WindowsResource::new()
        .set("CompanyName", "chyhhwen")
        .set("LegalCopyright", "Copyright (c) 2026 chyhhwen")
        .compile()
}
