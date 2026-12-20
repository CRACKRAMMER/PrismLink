//! Native menu owned by the AppKit or Win32 main thread.
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use super::TrayLocale;
use crate::HostAdminHandle;

#[derive(Clone, Copy)]
pub enum TrayAction {
    Pin,
    Disconnect,
    ToggleDisplay,
    ToggleWeb,
    Admin,
    Quit,
}

impl TrayAction {
    fn label(self, lang: TrayLocale) -> &'static str {
        match self {
            Self::Pin => lang.text("Generate 6-Digit PIN && QR Code", "生成 6 位配对码和二维码"),
            Self::Disconnect => lang.text("Disconnect Active Sessions", "断开所有连接"),
            Self::ToggleDisplay => lang.text("Toggle Virtual Display", "切换虚拟显示器"),
            Self::ToggleWeb => lang.text("Toggle Web Portal", "切换 Web 门户"),
            Self::Admin => lang.admin(),
            Self::Quit => lang.quit_host(),
        }
    }
}

pub struct NativeTray {
    tray: TrayIcon,
    host_name: String,
    header: MenuItem,
    items: Vec<(TrayAction, MenuItem)>,
    locale: TrayLocale,
    last_check: Instant,
}

fn locale(admin: &HostAdminHandle) -> TrayLocale {
    let settings = admin.state.settings.read().unwrap();
    TrayLocale::resolve(&settings.ui_language)
}

fn title(host_name: &str, lang: TrayLocale) -> String {
    format!("PrismLink {} · {host_name}", lang.text("Host", "被控端"))
}

impl NativeTray {
    pub fn create(host_name: &str, admin: &HostAdminHandle) -> Result<Self, String> {
        use TrayAction::*;
        let locale = locale(admin);
        let title = title(host_name, locale);
        let header = MenuItem::new(&title, false, None);
        let menu = Menu::with_items(&[&header]).map_err(|e| e.to_string())?;
        let mut items = Vec::new();
        for group in [[Pin, Disconnect], [ToggleDisplay, ToggleWeb], [Admin, Quit]] {
            menu.append(&PredefinedMenuItem::separator())
                .map_err(|e| e.to_string())?;
            for action in group {
                let item = MenuItem::new(action.label(locale), true, None);
                menu.append(&item).map_err(|e| e.to_string())?;
                items.push((action, item));
            }
        }
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(title)
            .with_icon(build_rgba_prism_icon()?)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tray,
            host_name: host_name.to_owned(),
            header,
            items,
            locale,
            last_check: Instant::now(),
        })
    }

    pub fn refresh_language(&mut self, admin: &HostAdminHandle) {
        if self.last_check.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_check = Instant::now();
        let lang = locale(admin);
        if self.locale == lang {
            return;
        }
        self.locale = lang;
        let title = title(&self.host_name, lang);
        self.header.set_text(&title);
        let _ = self.tray.set_tooltip(Some(title));
        for (action, item) in &self.items {
            item.set_text(action.label(lang));
        }
    }

    pub fn next_action(&self) -> Option<TrayAction> {
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if let Some((action, _)) = self.items.iter().find(|(_, item)| event.id == item.id()) {
                return Some(*action);
            }
        }
        None
    }
}
fn build_rgba_prism_icon() -> Result<Icon, String> {
    const SIZE: u32 = 32;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let cx = x as f32 - 15.5;
            let cy = y as f32 - 15.5;
            let dist = cx.abs() + cy.abs();
            let idx = ((y * SIZE + x) * 4) as usize;
            if dist <= 13.5 {
                let accent = dist >= 10.5 || dist <= 5.5;
                let (r, g, b, a) = if accent {
                    (0x38, 0xBD, 0xF8, 0xFF)
                } else {
                    (0x12, 0x14, 0x1A, 0xF0)
                };
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = a;
            }
        }
    }
    Icon::from_rgba(rgba, SIZE, SIZE).map_err(|e| e.to_string())
}
