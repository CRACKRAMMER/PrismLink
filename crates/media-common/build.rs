use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=csrc/opus_shim.c");
    println!("cargo:rerun-if-changed=csrc/aec3_shim.cpp");
    println!("cargo:rerun-if-env-changed=OPUS_DIR");
    println!("cargo:rustc-check-cfg=cfg(prismlink_has_webrtc_aec3)");
    println!("cargo:rustc-check-cfg=cfg(prismlink_no_libopus)");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let is_msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");

    // 1. Opus Multistream C99 shim (Linux/Windows/macOS, or Android when OPUS_DIR is provided)
    let has_opus_dir = env::var("OPUS_DIR").is_ok();
    let skip_system_opus = target_os == "android" && !has_opus_dir;

    if skip_system_opus {
        println!("cargo:rustc-cfg=prismlink_no_libopus");
    } else {
        let mut build = cc::Build::new();
        build.file("csrc/opus_shim.c");

        if is_msvc {
            build.flag("/W4");
        } else {
            build.std("c99").flag("-Wall").flag("-Wextra");
        }

        let mut link_paths: Vec<PathBuf> = Vec::new();
        let mut link_libs: Vec<String> = Vec::new();

        if let Ok(opus_dir) = env::var("OPUS_DIR") {
            let root = PathBuf::from(opus_dir);
            build.include(root.join("include"));
            build.include(root.join("include").join("opus"));
            let lib_dir = root.join("lib");
            link_paths.push(lib_dir.clone());
            if lib_dir.join("libopus.a").is_file()
                || (is_msvc
                    && lib_dir.join("opus.lib").is_file()
                    && !root.join("bin").join("opus.dll").is_file())
            {
                link_libs.push("static=opus".to_owned());
            } else {
                link_libs.push("opus".to_owned());
            }
        } else if let Ok(lib) = pkg_config::Config::new().probe("opus") {
            for inc in lib.include_paths {
                if inc.file_name().and_then(|n| n.to_str()) == Some("opus")
                    && let Some(parent) = inc.parent()
                {
                    build.include(parent);
                }
                build.include(inc);
            }
            link_paths.extend(lib.link_paths);
            link_libs.extend(lib.libs);
        } else {
            link_libs.push("opus".to_owned());
        }

        build.compile("prismlink_opus_shim");

        for p in link_paths {
            println!("cargo:rustc-link-search=native={}", p.display());
        }
        for l in link_libs {
            println!("cargo:rustc-link-lib={l}");
        }
    }

    // 2. Native Google WebRTC AEC3 C++17 shim when `webrtc-audio-processing-1` is installed on Linux
    if target_os == "linux"
        && let Ok(wap) = pkg_config::Config::new().probe("webrtc-audio-processing-1")
    {
        let mut cpp = cc::Build::new();
        cpp.cpp(true)
            .std("c++17")
            .flag("-Wall")
            .flag("-Wextra")
            .file("csrc/aec3_shim.cpp");
        for inc in &wap.include_paths {
            if inc != std::path::Path::new("/usr/include") {
                cpp.flag("-isystem").flag(inc);
            }
        }
        for (k, v) in &wap.defines {
            match v {
                Some(val) => cpp.define(k, val.as_str()),
                None => cpp.define(k, None),
            };
        }
        cpp.compile("prismlink_aec3_shim");
        for p in &wap.link_paths {
            println!("cargo:rustc-link-search=native={}", p.display());
        }
        for l in &wap.libs {
            println!("cargo:rustc-link-lib={l}");
        }
        println!("cargo:rustc-cfg=prismlink_has_webrtc_aec3");
    }
}
