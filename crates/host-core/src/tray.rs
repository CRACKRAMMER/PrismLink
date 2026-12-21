//! Language selection shared by desktop tray menus and host notifications.
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub mod native;

/// Resolve the executable for a new launcher, host or stream process. On
/// Linux a package upgrade can unlink the running image while it stays alive.
pub fn current_executable() -> std::io::Result<std::path::PathBuf> {
    let path = std::env::current_exe()?;
    #[cfg(target_os = "linux")]
    if let Some(replacement) = updated_launcher(&path) {
        return Ok(replacement);
    }
    Ok(path)
}

#[cfg(target_os = "linux")]
fn updated_launcher(path: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    // Match only the kernel's deleted marker on our unified binary. Never
    // search PATH or reinterpret the standalone prismlink-host as a launcher.
    if !path.is_absolute() || path.file_name()? != "prismlink (deleted)" {
        return None;
    }
    let candidate = path.with_file_name("prismlink");
    let file = candidate.symlink_metadata().ok()?;
    let owner = std::fs::metadata("/proc/self/exe").ok()?.uid();
    (file.is_file()
        && (file.uid() == owner || file.uid() == 0)
        && file.mode() & 0o111 != 0
        && file.mode() & 0o022 == 0)
        .then_some(candidate)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayLocale {
    En,
    Zh,
}

impl TrayLocale {
    pub fn resolve(mode: &str) -> Self {
        Self::parse(mode).unwrap_or_else(|| Self::from_system(sys_locale::get_locales()))
    }

    fn parse(tag: &str) -> Option<Self> {
        let lang = tag.trim().split(['-', '_', '.']).next()?;
        if lang.eq_ignore_ascii_case("zh") {
            Some(Self::Zh)
        } else if lang.eq_ignore_ascii_case("en") {
            Some(Self::En)
        } else {
            None
        }
    }

    fn from_system(languages: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        languages
            .into_iter()
            .find_map(|tag| Self::parse(tag.as_ref()))
            .unwrap_or(Self::En)
    }

    pub fn text(self, en: &'static str, zh: &'static str) -> &'static str {
        match self {
            Self::En => en,
            Self::Zh => zh,
        }
    }

    pub fn open(self) -> &'static str {
        self.text("Open PrismLink", "打开 PrismLink")
    }

    pub fn generate_pin(self) -> &'static str {
        self.text("Generate 6-Digit PIN & QR Code", "生成 6 位配对码和二维码")
    }

    pub fn admin(self) -> &'static str {
        self.text(
            "Open Local Admin Console (/admin)",
            "打开本地管理控制台 (/admin)",
        )
    }

    pub fn quit_host(self) -> &'static str {
        self.text("Quit PrismLink Host", "退出 PrismLink 被控端")
    }
}

#[cfg(test)]
mod tests {
    use super::TrayLocale::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn tray_only_reopens_a_local_unified_replacement_after_upgrade() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir =
            std::env::temp_dir().join(format!("prismlink-tray-upgrade-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let exe = dir.join("prismlink");
        let old = dir.join("prismlink (deleted)");
        assert_eq!(super::updated_launcher(&old), None);
        std::fs::write(&exe, b"").unwrap();
        for mode in [0o644, 0o777, 0o755] {
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(
                super::updated_launcher(&old).as_ref(),
                (mode == 0o755).then_some(&exe)
            );
        }
        for name in ["prismlink", "prismlink-host (deleted)", "other (deleted)"] {
            assert_eq!(super::updated_launcher(&dir.join(name)), None);
        }
        std::fs::remove_file(&exe).unwrap();
        symlink("/proc/self/exe", &exe).unwrap();
        assert_eq!(super::updated_launcher(&old), None);
        std::fs::remove_file(exe).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn tray_respects_explicit_and_system_preferences() {
        assert_eq!(super::TrayLocale::resolve("zh-CN"), Zh);
        assert_eq!(super::TrayLocale::resolve("en"), En);
        assert_eq!(
            super::TrayLocale::from_system(["de", "ZH_Hans_CN.UTF-8", "en-US"]),
            Zh
        );
        assert_eq!(super::TrayLocale::from_system(["en-GB", "zh-TW"]), En);
        assert_eq!(super::TrayLocale::from_system(["ja", "C"]), En);
        assert_eq!(
            super::TrayLocale::resolve("auto"),
            super::TrayLocale::resolve("system")
        );
    }

    #[test]
    fn tray_keeps_pairing_and_admin_actions_identifiable() {
        assert_eq!(Zh.generate_pin(), "生成 6 位配对码和二维码");
        assert_eq!(En.generate_pin(), "Generate 6-Digit PIN & QR Code");
        for lang in [En, Zh] {
            assert!(lang.admin().ends_with("(/admin)"));
            assert!(lang.open().contains("PrismLink"));
            assert!(lang.quit_host().contains("PrismLink"));
        }
    }
}
