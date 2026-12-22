fn main() {
    println!("cargo:rerun-if-changed=csrc/avcodec_decoder_shim.c");
    println!("cargo:rerun-if-changed=csrc/avformat_recorder_shim.c");
    println!("cargo:rerun-if-changed=csrc/v4l2_shim.c");
    println!("cargo:rerun-if-changed=csrc/macos_app_icon.m");
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");

    let mut build = cc::Build::new();
    build.file("csrc/avcodec_decoder_shim.c");
    build.file("csrc/avformat_recorder_shim.c");
    #[cfg(target_os = "linux")]
    build.file("csrc/v4l2_shim.c");

    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        build.flag("/W4");
    } else {
        build.std("c99").flag("-Wall").flag("-Wextra");
    }

    #[cfg(not(target_os = "windows"))]
    {
        let avcodec = pkg_config::Config::new()
            .probe("libavcodec")
            .expect("libavcodec pkg-config required for client-desktop VideoDecoder");
        let avformat = pkg_config::Config::new()
            .probe("libavformat")
            .expect("libavformat pkg-config required for client-desktop zero-reencode recorder");
        let avutil = pkg_config::Config::new()
            .probe("libavutil")
            .expect("libavutil pkg-config required for client-desktop VideoDecoder");

        for lib in [&avcodec, &avformat, &avutil] {
            for inc in &lib.include_paths {
                build.include(inc);
            }
        }

        build.compile("prismlink_avcodec_dec_shim");

        for lib in [avcodec, avformat, avutil] {
            for p in lib.link_paths {
                println!("cargo:rustc-link-search=native={}", p.display());
            }
            for l in lib.libs {
                println!("cargo:rustc-link-lib={l}");
            }
        }
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("csrc/macos_app_icon.m")
            .flag("-fobjc-arc")
            .flag("-Wall")
            .flag("-Wextra")
            .flag("-Werror")
            .compile("prismlink_macos_icon");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
        println!("cargo:rustc-link-lib=framework=ApplicationServices");
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(ffmpeg_dir) = std::env::var("FFMPEG_DIR") {
            let root = std::path::PathBuf::from(ffmpeg_dir);
            build.include(root.join("include"));
            println!(
                "cargo:rustc-link-search=native={}",
                root.join("lib").display()
            );
        }
        build.compile("prismlink_avcodec_dec_shim");
        println!("cargo:rustc-link-lib=avcodec");
        println!("cargo:rustc-link-lib=avformat");
        println!("cargo:rustc-link-lib=avutil");
    }
}
