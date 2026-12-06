fn main() {
    #[cfg(target_os = "linux")]
    linux_build::compile_shims();
}

#[cfg(target_os = "linux")]
mod linux_build {
    pub fn compile_shims() {
        println!("cargo:rerun-if-changed=csrc/vaapi_encoder_shim.c");
        println!("cargo:rerun-if-changed=csrc/sw_encoder_shim.c");
        println!("cargo:rerun-if-changed=csrc/pw_capture_shim.c");
        println!("cargo:rerun-if-changed=csrc/pw_audio_shim.c");
        println!("cargo:rerun-if-changed=csrc/pw_camera_shim.c");
        println!("cargo:rerun-if-changed=csrc/drm_kms_shim.c");

        let va = pkg_config::Config::new()
            .probe("libva")
            .expect("libva pkg-config required on Linux");
        let va_drm = pkg_config::Config::new()
            .probe("libva-drm")
            .expect("libva-drm pkg-config required on Linux");
        let avcodec = pkg_config::Config::new()
            .probe("libavcodec")
            .expect("libavcodec pkg-config required on Linux");
        let avutil = pkg_config::Config::new()
            .probe("libavutil")
            .expect("libavutil pkg-config required on Linux");
        let swscale = pkg_config::Config::new()
            .probe("libswscale")
            .expect("libswscale pkg-config required on Linux");
        let pipewire = pkg_config::Config::new()
            .probe("libpipewire-0.3")
            .expect("libpipewire-0.3 pkg-config required on Linux");
        let drm = pkg_config::Config::new()
            .probe("libdrm")
            .expect("libdrm pkg-config required on Linux");

        let mut build = cc::Build::new();
        build
            .file("csrc/vaapi_encoder_shim.c")
            .file("csrc/sw_encoder_shim.c")
            .file("csrc/pw_capture_shim.c")
            .file("csrc/pw_audio_shim.c")
            .file("csrc/pw_camera_shim.c")
            .file("csrc/drm_kms_shim.c")
            .std("c99")
            .flag("-Wall")
            .flag("-Wextra")
            .flag("-D_GNU_SOURCE");

        for lib in [&va, &va_drm, &avcodec, &avutil, &swscale, &pipewire, &drm] {
            for inc in &lib.include_paths {
                build.include(inc);
            }
        }

        build.compile("prismlink_linux_shims");

        // Re-emit link flags after static shim library so GNU ld resolves symbols cleanly.
        for lib in [va, va_drm, avcodec, avutil, swscale, pipewire, drm] {
            for p in lib.link_paths {
                println!("cargo:rustc-link-search=native={}", p.display());
            }
            for l in lib.libs {
                println!("cargo:rustc-link-lib={l}");
            }
        }
    }
}
