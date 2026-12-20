fn main() -> std::io::Result<()> {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // 缺少媒体功能包时仍可使用 WAV 和 Opus。试听压缩音频前再加载系统解码器。
        println!("cargo:rustc-link-arg-bin=VoiceDrop=/DELAYLOAD:mfplat.dll");
        println!("cargo:rustc-link-arg-bin=VoiceDrop=/DELAYLOAD:mfreadwrite.dll");
        println!("cargo:rustc-link-arg-bin=VoiceDrop=delayimp.lib");
    }
    println!("cargo:rerun-if-changed=assets/VoiceDrop.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    winresource::WindowsResource::new()
        .set_icon("assets/VoiceDrop.ico")
        .set_manifest_file("assets/app.manifest")
        .set("ProductName", "VoiceDrop")
        .set("FileDescription", "VoiceDrop")
        .set("LegalCopyright", "Copyright (c) 2026 yk4464")
        .set("OriginalFilename", "VoiceDrop.exe")
        .compile()
}
