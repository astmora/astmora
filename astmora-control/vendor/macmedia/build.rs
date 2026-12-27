fn main() {
    println!("cargo:rerun-if-changed=native/macmedia_bridge.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }

    cc::Build::new()
        .file("native/macmedia_bridge.m")
        .flag("-fobjc-arc")
        .flag("-Wno-deprecated-declarations")
        .flag("-mmacosx-version-min=12.3")
        .compile("macmedia_bridge");

    for fw in [
        "Foundation",
        "CoreFoundation",
        "CoreGraphics",
        "CoreMedia",
        "CoreVideo",
        "VideoToolbox",
        "ScreenCaptureKit",
        "ImageIO",
        "UniformTypeIdentifiers",
        "ApplicationServices",
        "AVFoundation",
        "AudioToolbox",
    ] {
        println!("cargo:rustc-link-lib=framework={fw}");
    }
}
