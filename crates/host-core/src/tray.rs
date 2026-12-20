//! Language selection shared by desktop tray menus and host notifications.
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub mod native;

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
