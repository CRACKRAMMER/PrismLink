use prismlink_host_core::PlatformHealthItem;

unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> u8;
    fn AXIsProcessTrusted() -> u8;
}

/// Preflight macOS TCC permissions (`Screen Recording` + `Accessibility`) at startup so
/// PrismLink surfaces exact actionable onboarding hints before starting capture/input.
pub fn collect_tcc_health_checks() -> Vec<PlatformHealthItem> {
    let screen_ok = unsafe { CGPreflightScreenCaptureAccess() != 0 };
    let access_ok = unsafe { AXIsProcessTrusted() != 0 };

    vec![
        PlatformHealthItem {
            component: "macos-tcc-screen-recording".into(),
            ok: screen_ok,
            detail: if screen_ok {
                "Screen Recording TCC permission granted (ScreenCaptureKit ready)".into()
            } else {
                "Grant Screen Recording in System Settings -> Privacy & Security -> Screen Recording".into()
            },
        },
        PlatformHealthItem {
            component: "macos-tcc-accessibility".into(),
            ok: access_ok,
            detail: if access_ok {
                "Accessibility TCC permission granted (CGEventPost relative mouse ready)".into()
            } else {
                "Grant Accessibility in System Settings -> Privacy & Security -> Accessibility"
                    .into()
            },
        },
    ]
}
