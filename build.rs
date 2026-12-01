fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    winres::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .set_manifest_file("assets/app.manifest")
        .set("ProductName", "SnipText")
        .set("FileDescription", "SnipText 截图翻译助手")
        .compile()
        .expect("compile the Windows manifest and application icon");
}
