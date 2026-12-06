fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "macos" {
        return;
    }

    println!("cargo:rerun-if-changed=objc/sck_vt_bridge.m");
    println!("cargo:rerun-if-changed=objc/pasteboard_tray_bridge.m");

    #[cfg(target_os = "macos")]
    {
        cc::Build::new()
            .file("objc/sck_vt_bridge.m")
            .file("objc/pasteboard_tray_bridge.m")
            .flag("-fobjc-arc")
            .flag("-Wno-deprecated-declarations")
            .compile("prismlink_macos_objc");

        for fw in [
            "ScreenCaptureKit",
            "VideoToolbox",
            "CoreMedia",
            "CoreVideo",
            "CoreGraphics",
            "AppKit",
            "Foundation",
            "IOKit",
        ] {
            println!("cargo:rustc-link-lib=framework={fw}");
        }
    }
}
