use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use egui::{FontData, FontDefinitions, FontFamily};
#[cfg(not(target_os = "linux"))]
use tracing::info;
#[cfg(target_os = "linux")]
use tracing::{debug, info};

/// Non-blocking background CJK system font loader so large `.ttc` font files NEVER block
/// first-frame presentation on the render thread.
pub struct BackgroundCjkFontLoader {
    rx: Option<mpsc::Receiver<Option<FontDefinitions>>>,
}

impl BackgroundCjkFontLoader {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("prismlink-cjk-font-loader".into())
            .spawn(move || {
                let fonts = build_system_cjk_font_definitions();
                let _ = tx.send(fonts);
            })
            .ok();
        Self { rx: Some(rx) }
    }

    /// Non-blocking poll: returns `Some(FontDefinitions)` once ready and stops polling afterward.
    pub fn try_take_ready(&mut self) -> Option<FontDefinitions> {
        let rx = self.rx.as_ref()?;
        match rx.try_recv() {
            Ok(Some(defs)) => {
                self.rx = None;
                Some(defs)
            }
            Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                None
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }
}

/// Synchronous loader used by offscreen HUD visual snapshot verification and unit tests.
pub fn build_system_cjk_font_definitions() -> Option<FontDefinitions> {
    let cjk_path = discover_system_cjk_font_path()?;
    let bytes = std::fs::read(&cjk_path).ok()?;
    if bytes.len() < 4096 {
        return None;
    }

    let mut defs = FontDefinitions::default();
    let mut font_data = FontData::from_owned(bytes);
    // For `.ttc` collections (such as NotoSansCJK-Regular.ttc), select Simplified Chinese face when present.
    if cjk_path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ttc"))
    {
        font_data.index = select_cjk_ttc_index(&cjk_path);
    }

    defs.font_data
        .insert("prismlink_system_cjk".to_owned(), Arc::new(font_data));

    if let Some(prop) = defs.families.get_mut(&FontFamily::Proportional) {
        prop.push("prismlink_system_cjk".to_owned());
    }
    if let Some(mono) = defs.families.get_mut(&FontFamily::Monospace) {
        mono.push("prismlink_system_cjk".to_owned());
    }

    info!(path = %cjk_path.display(), "Loaded system CJK fallback font for egui HUD");
    Some(defs)
}

fn select_cjk_ttc_index(path: &Path) -> u32 {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    // Standard Google NotoSansCJK-Regular.ttc packs: 0=JP, 1=KR, 2=SC, 3=TC, 4=HK
    if lower.contains("notosanscjk-regular.ttc") || lower.contains("notosanscjk-medium.ttc") {
        2
    } else {
        0
    }
}

pub fn discover_system_cjk_font_path() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        // Fast well-known Arch / Debian / Fedora / NixOS font paths first (zero subprocess overhead)
        let candidates = [
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJKsc-Regular.otf",
            "/usr/share/fonts/wenquanyi/wqy-zenhei/wqy-zenhei.ttc",
            "/usr/share/fonts/wqy-zenhei/wqy-zenhei.ttc",
            "/usr/share/fonts/adobe-source-han-sans/SourceHanSansCN-Regular.otf",
        ];
        for p in candidates {
            let pb = PathBuf::from(p);
            if pb.exists() {
                return Some(pb);
            }
        }
        // Fallback: ask fontconfig once on the background thread
        if let Ok(out) = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", ":lang=zh-cn"])
            .output()
            && out.status.success()
        {
            let matched = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if !matched.is_empty() {
                let pb = PathBuf::from(matched);
                if pb.exists() {
                    debug!(path = %pb.display(), "Resolved CJK font via fc-match");
                    return Some(pb);
                }
            }
        }
        None
    }

    #[cfg(target_os = "windows")]
    {
        let candidates = [
            r"C:\Windows\Fonts\msyh.ttc",
            r"C:\Windows\Fonts\msyh.ttf",
            r"C:\Windows\Fonts\simhei.ttf",
        ];
        for p in candidates {
            let pb = PathBuf::from(p);
            if pb.exists() {
                return Some(pb);
            }
        }
        None
    }

    #[cfg(target_os = "macos")]
    {
        let candidates = [
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Medium.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
        ];
        for p in candidates {
            let pb = PathBuf::from(p);
            if pb.exists() {
                return Some(pb);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_cjk_font_loads_cleanly_when_installed() {
        if let Some(path) = discover_system_cjk_font_path() {
            assert!(path.exists());
            let defs = build_system_cjk_font_definitions().expect("CJK font should load");
            assert!(defs.font_data.contains_key("prismlink_system_cjk"));
        }
    }
}
