fn main() {
    println!("cargo:rerun-if-changed=src/macos_bridge.m");
    println!("cargo:rerun-if-changed=src/macos_vt.m");
    println!("cargo:rerun-if-changed=src/macos_audio.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }

    cc::Build::new()
        .file("src/macos_bridge.m")
        .file("src/macos_vt.m")
        .file("src/macos_audio.m")
        .flag("-fobjc-arc")
        .flag("-ObjC")
        .flag("-Wno-deprecated-declarations")
        .compile("agentdesk_macos_bridge");

    for fw in [
        "ScreenCaptureKit",
        "VideoToolbox",
        "AudioToolbox",
        "CoreGraphics",
        "CoreFoundation",
        "CoreMedia",
        "CoreVideo",
        "ApplicationServices",
        "AppKit",
        "Foundation",
        "IOSurface",
    ] {
        println!("cargo:rustc-link-lib=framework={fw}");
    }
}
