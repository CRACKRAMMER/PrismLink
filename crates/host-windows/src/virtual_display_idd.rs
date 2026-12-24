#![cfg(target_os = "windows")]

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use prismlink_host_core::{
    CreatedVirtualDisplay, HostError, VirtualDisplayBackend, VirtualDisplaySpec,
};
use prismlink_media_common::DisplayInfo;
use tracing::{info, warn};
use windows::Win32::Graphics::Gdi::{
    CDS_RESET, CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
    DISPLAY_DEVICEW, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
    EnumDisplayDevicesW, EnumDisplaySettingsW,
};
use windows::core::PCWSTR;

/// Windows Virtual Display Backend interfacing with Indirect Display Drivers (SudoVDA / Virtual-Display-Driver).
///
/// Probes attached IDD virtual display adapters via `EnumDisplayDevicesW` and switches display modes
/// cleanly via `ChangeDisplaySettingsExW` without requiring custom kernel-mode driver signing.
pub struct WindowsIddVirtualDisplayBackend {
    next_id: AtomicU32,
    active_devices: Mutex<HashMap<u32, (Vec<u16>, DEVMODEW)>>,
}

impl WindowsIddVirtualDisplayBackend {
    pub fn new() -> Self {
        Self {
            // Allocate fallback IDs in a disjoint high namespace so virtual displays never collide
            // with physical DXGI monitor indices (0, 1, 2, ...).
            next_id: AtomicU32::new(10_000),
            active_devices: Mutex::new(HashMap::new()),
        }
    }

    fn find_idd_device_name() -> Option<(Vec<u16>, String)> {
        unsafe {
            let mut idx = 0u32;
            loop {
                let mut dev = DISPLAY_DEVICEW {
                    cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                    ..Default::default()
                };
                if !EnumDisplayDevicesW(PCWSTR::null(), idx, &mut dev, 0).as_bool() {
                    break;
                }
                let desc_end = dev
                    .DeviceString
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(dev.DeviceString.len());
                let desc = String::from_utf16_lossy(&dev.DeviceString[..desc_end]);
                let lower = desc.to_ascii_lowercase();
                if lower.contains("sudo")
                    || lower.contains("virtual")
                    || lower.contains("idd")
                    || lower.contains("mtt")
                {
                    let name_end = dev
                        .DeviceName
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(dev.DeviceName.len());
                    let mut wide = dev.DeviceName[..name_end].to_vec();
                    wide.push(0);
                    return Some((wide, desc));
                }
                idx += 1;
            }
        }
        None
    }
}

impl Default for WindowsIddVirtualDisplayBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualDisplayBackend for WindowsIddVirtualDisplayBackend {
    fn is_supported(&self) -> bool {
        Self::find_idd_device_name().is_some()
    }

    fn create_virtual_display(
        &self,
        spec: VirtualDisplaySpec,
    ) -> Result<CreatedVirtualDisplay, HostError> {
        let Some((dev_wide, desc)) = Self::find_idd_device_name() else {
            return Err(HostError::Unsupported(
                "No Windows IDD virtual display driver detected. Install SudoVDA or Virtual-Display-Driver (see docs/platform-setup.md).".into(),
            ));
        };

        let mut prev_mode = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        unsafe {
            let _ = EnumDisplaySettingsW(
                PCWSTR(dev_wide.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut prev_mode,
            );
            let mut new_mode = prev_mode;
            new_mode.dmPelsWidth = spec.width;
            new_mode.dmPelsHeight = spec.height;
            new_mode.dmDisplayFrequency = (spec.refresh_mhz / 1000).clamp(30, 240);
            new_mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;

            let res = ChangeDisplaySettingsExW(
                PCWSTR(dev_wide.as_ptr()),
                Some(&new_mode),
                None,
                CDS_UPDATEREGISTRY | CDS_RESET,
                None,
            );
            if res != DISP_CHANGE_SUCCESSFUL {
                warn!(?res, "ChangeDisplaySettingsExW returned non-zero status");
            }
        }

        let dev_name_utf8 = {
            let end = dev_wide
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(dev_wide.len());
            String::from_utf16_lossy(&dev_wide[..end])
        };
        // Resolve the real DXGI display_id matching `\\.\DISPLAYn` so DXGI capture targets the
        // actual IDD output rather than colliding with physical monitor #2.
        let display_id = crate::capture_dxgi::enumerate_all_dxgi_displays()
            .ok()
            .and_then(|list| {
                list.into_iter()
                    .find(|d| d.info.name.eq_ignore_ascii_case(&dev_name_utf8))
                    .map(|d| d.info.display_id)
            })
            .unwrap_or_else(|| self.next_id.fetch_add(1, Ordering::Relaxed));
        self.active_devices
            .lock()
            .unwrap()
            .insert(display_id, (dev_wide, prev_mode));

        info!(
            display_id,
            adapter = %desc,
            width = spec.width,
            height = spec.height,
            "Configured Windows IDD virtual display"
        );

        Ok(CreatedVirtualDisplay {
            display: DisplayInfo {
                display_id,
                name: format!("PrismLink-IDD ({desc})"),
                width: spec.width,
                height: spec.height,
                refresh_mhz: spec.refresh_mhz,
                hdr_capable: spec.hdr,
                primary: false,
                virtual_display: true,
            },
            override_video_factory: None,
        })
    }

    fn destroy_virtual_display(&self, display_id: u32) -> Result<(), HostError> {
        if let Some((dev_wide, prev_mode)) = self.active_devices.lock().unwrap().remove(&display_id)
        {
            unsafe {
                let _ = ChangeDisplaySettingsExW(
                    PCWSTR(dev_wide.as_ptr()),
                    Some(&prev_mode),
                    None,
                    CDS_UPDATEREGISTRY | CDS_RESET,
                    None,
                );
            }
            info!(display_id, "Restored Windows IDD virtual display mode");
        }
        Ok(())
    }
}
