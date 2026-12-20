fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=assets/VoiceDrop.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    winresource::WindowsResource::new()
        .set_icon("assets/VoiceDrop.ico")
        .set_manifest_file("assets/app.manifest")
        .set("ProductName", "VoiceDrop")
        .set("OriginalFilename", "VoiceDrop.exe")
        .compile()
}
