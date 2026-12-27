//! Gắn biểu tượng và tên phần mềm vào file .exe.
fn main() {
    println!("cargo:rerun-if-changed=web/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("web/icon.ico")
            .set("ProductName", "Wool-Fi")
            .set("FileDescription", "Wool-Fi")
            .set("OriginalFilename", "Wool-Fi.exe")
            .compile()
            .expect("không gắn được biểu tượng");
    }
}