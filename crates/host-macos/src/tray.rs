use std::process::Command;
use std::time::Duration;

use prismlink_host_core::tray::native::{NativeTray, TrayAction};
use prismlink_host_core::{AdminSettingsPatch, HostAdminHandle};
use tokio::runtime::Handle as TokioHandle;
use tracing::warn;

/// macOS menu bar tray icon — MUST be created and driven on the macOS AppKit main thread.
pub struct MacOsTray {
    tray: NativeTray,
    web_enabled: bool,
    vd_active: bool,
}

impl MacOsTray {
    pub fn create(
        host_name: &str,
        web_enabled: bool,
        admin: &HostAdminHandle,
    ) -> Result<Self, String> {
        Ok(Self {
            tray: NativeTray::create(host_name, admin)?,
            web_enabled,
            vd_active: false,
        })
    }

    pub fn poll_events(&mut self, admin: &HostAdminHandle, rt: &TokioHandle) {
        self.tray.refresh_language(admin);
        while let Some(action) = self.tray.next_action() {
            match action {
                TrayAction::Pin => {
                    let admin_c = admin.clone();
                    rt.spawn(async move {
                        let _ = admin_c.issue_pin().await;
                        let url = admin_c.build_tray_admin_url(Some("pair"));
                        let _ = Command::new("open").arg(&url).spawn();
                    });
                }
                TrayAction::Admin => {
                    let url = admin.build_tray_admin_url(None);
                    let _ = Command::new("open").arg(&url).spawn();
                }
                TrayAction::Disconnect => {
                    admin.disconnect_all_sessions();
                }
                TrayAction::ToggleWeb => {
                    self.web_enabled = !self.web_enabled;
                    let want = self.web_enabled;
                    let admin_c = admin.clone();
                    rt.spawn(async move {
                        if let Err(e) = admin_c
                            .update_settings(AdminSettingsPatch {
                                enable_webrtc_gateway: Some(want),
                                ..Default::default()
                            })
                            .await
                        {
                            warn!(error = %e, "macOS tray web toggle failed");
                        }
                    });
                }
                TrayAction::ToggleDisplay => {
                    self.vd_active = !self.vd_active;
                    let want = self.vd_active;
                    let admin_c = admin.clone();
                    rt.spawn(async move {
                        if let Err(e) = admin_c
                            .update_settings(AdminSettingsPatch {
                                virtual_display_active: Some(want),
                                ..Default::default()
                            })
                            .await
                        {
                            warn!(error = %e, "macOS tray virtual display toggle failed");
                        }
                    });
                }
                TrayAction::Quit => {
                    admin.request_shutdown();
                }
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}
