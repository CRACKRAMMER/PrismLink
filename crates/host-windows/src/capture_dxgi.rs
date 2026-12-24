use std::time::{Duration, Instant};

use prismlink_host_core::{
    CaptureCapabilities, CaptureConfig, CaptureEvent, CaptureSource, HostError,
};
use prismlink_media_common::DisplayInfo;
use tracing::{info, warn};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_NOT_FOUND, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::core::Interface;

use crate::keymap::WinRect;

/// Metadata for a Windows monitor discovered across all DXGI adapters & outputs.
#[derive(Debug, Clone)]
pub struct WindowsDisplayDescriptor {
    pub info: DisplayInfo,
    pub rect: WinRect,
    pub adapter_index: u32,
    pub output_index: u32,
}

/// Enumerate all active monitors across ALL DXGI adapters (supports multi-GPU & multi-monitor).
pub fn enumerate_all_dxgi_displays() -> Result<Vec<WindowsDisplayDescriptor>, HostError> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()
            .map_err(|e| HostError::Capture(format!("CreateDXGIFactory1 failed: {e}")))?;
        let mut results = Vec::new();
        let mut global_id: u32 = 0;
        let mut adapter_idx: u32 = 0;
        loop {
            let adapter: IDXGIAdapter1 = match factory.EnumAdapters1(adapter_idx) {
                Ok(a) => a,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(_) => break,
            };
            let mut out_idx: u32 = 0;
            loop {
                let output: IDXGIOutput = match adapter.EnumOutputs(out_idx) {
                    Ok(o) => o,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(_) => break,
                };
                if let Ok(desc) = output.GetDesc() {
                    let r = desc.DesktopCoordinates;
                    let width = (r.right - r.left).max(1) as u32;
                    let height = (r.bottom - r.top).max(1) as u32;
                    let primary = r.left == 0 && r.top == 0;
                    let name = String::from_utf16_lossy(
                        &desc.DeviceName[..desc
                            .DeviceName
                            .iter()
                            .position(|&c| c == 0)
                            .unwrap_or(desc.DeviceName.len())],
                    );
                    results.push(WindowsDisplayDescriptor {
                        info: DisplayInfo {
                            display_id: global_id,
                            name,
                            width,
                            height,
                            refresh_mhz: 120_000,
                            primary,
                            hdr_capable: true,
                            virtual_display: false,
                        },
                        rect: WinRect {
                            left: r.left,
                            top: r.top,
                            right: r.right,
                            bottom: r.bottom,
                        },
                        adapter_index: adapter_idx,
                        output_index: out_idx,
                    });
                    global_id += 1;
                }
                out_idx += 1;
            }
            adapter_idx += 1;
        }
        if results.is_empty() {
            return Err(HostError::Capture("no active DXGI outputs found".into()));
        }
        Ok(results)
    }
}

enum WindowsCaptureBackend {
    Dxgi(IDXGIOutputDuplication),
    /// Automatic software/GDI desktop BitBlt fallback -> GPU `ID3D11Texture2D` when DXGI
    /// Desktop Duplication is denied (e.g. RDP, headless virtual session, or WGC/GDI fallback).
    GdiFallback {
        rect: WinRect,
        bgra_buf: Vec<u8>,
    },
}

/// Zero-copy GPU-resident DXGI Desktop Duplication capture source (`ID3D11Texture2D`)
/// with automatic multi-adapter display routing and GDI/BitBlt fallback.
pub struct DxgiCaptureSource {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    backend: WindowsCaptureBackend,
    gpu_copy_tex: Option<ID3D11Texture2D>,
    displays: Vec<WindowsDisplayDescriptor>,
    active_display: WindowsDisplayDescriptor,
    has_real_frame: bool,
    gdi_entered_at: Option<Instant>,
}

impl DxgiCaptureSource {
    pub fn new(display_index: u32) -> Result<Self, HostError> {
        let _ = crate::service_scm::ensure_active_input_desktop();
        let displays = enumerate_all_dxgi_displays()?;
        let active_display = displays
            .iter()
            .find(|d| d.info.display_id == display_index)
            .cloned()
            .unwrap_or_else(|| displays[0].clone());

        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()
                .map_err(|e| HostError::Capture(format!("CreateDXGIFactory1 failed: {e}")))?;
            let adapter = factory
                .EnumAdapters1(active_display.adapter_index)
                .map_err(|e| {
                    HostError::Capture(format!(
                        "EnumAdapters1({}) failed: {e}",
                        active_display.adapter_index
                    ))
                })?;
            let output = adapter
                .EnumOutputs(active_display.output_index)
                .map_err(|e| {
                    HostError::Capture(format!(
                        "EnumOutputs({}) failed: {e}",
                        active_display.output_index
                    ))
                })?;
            let output1: IDXGIOutput1 = output
                .cast()
                .map_err(|e| HostError::Capture(format!("IDXGIOutput1 cast failed: {e}")))?;

            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| HostError::Capture(format!("D3D11CreateDevice failed: {e}")))?;

            let device = device.ok_or_else(|| HostError::Capture("null ID3D11Device".into()))?;
            let context =
                context.ok_or_else(|| HostError::Capture("null ID3D11DeviceContext".into()))?;
            // P0-7: Enable D3D11 multithread protection because this device/context is shared
            // between the DXGI capture thread and asynchronous Media Foundation HW MFT workers.
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }

            let backend = match output1.DuplicateOutput(&device) {
                Ok(dupl) => {
                    info!(
                        display_id = active_display.info.display_id,
                        name = %active_display.info.name,
                        w = active_display.info.width,
                        h = active_display.info.height,
                        "DXGI Desktop Duplication active"
                    );
                    WindowsCaptureBackend::Dxgi(dupl)
                }
                Err(e) => {
                    warn!(
                        error = %e,
                        display_id = active_display.info.display_id,
                        "DXGI DuplicateOutput unavailable; activating GDI/D3D11 fallback capture"
                    );
                    let len = (active_display.info.width as usize)
                        * (active_display.info.height as usize)
                        * 4;
                    WindowsCaptureBackend::GdiFallback {
                        rect: active_display.rect,
                        bgra_buf: vec![0u8; len],
                    }
                }
            };

            let gdi_entered_at =
                matches!(backend, WindowsCaptureBackend::GdiFallback { .. }).then(Instant::now);
            Ok(Self {
                device,
                context,
                backend,
                gpu_copy_tex: None,
                displays,
                active_display,
                has_real_frame: false,
                gdi_entered_at,
            })
        }
    }

    pub fn d3d11_device(&self) -> &ID3D11Device {
        &self.device
    }

    pub fn d3d11_context(&self) -> &ID3D11DeviceContext {
        &self.context
    }

    pub fn is_gdi_fallback(&self) -> bool {
        matches!(self.backend, WindowsCaptureBackend::GdiFallback { .. })
    }

    pub fn active_display_info(&self) -> &DisplayInfo {
        &self.active_display.info
    }

    fn capture_gdi_to_gpu_texture(
        device: &ID3D11Device,
        rect: WinRect,
        bgra_buf: &mut [u8],
    ) -> Result<ID3D11Texture2D, HostError> {
        let w = rect.width().max(1);
        let h = rect.height().max(1);
        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            let old = SelectObject(mem_dc, bmp.into());
            let _ = BitBlt(
                mem_dc,
                0,
                0,
                w,
                h,
                Some(screen_dc),
                rect.left,
                rect.top,
                SRCCOPY,
            );
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down BGRA
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            GetDIBits(
                mem_dc,
                bmp,
                0,
                h as u32,
                Some(bgra_buf.as_mut_ptr().cast()),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            let desc = D3D11_TEXTURE2D_DESC {
                Width: w as u32,
                Height: h as u32,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: bgra_buf.as_ptr().cast(),
                SysMemPitch: (w as u32) * 4,
                SysMemSlicePitch: 0,
            };
            let mut tex = None;
            device
                .CreateTexture2D(&desc, Some(&init), Some(&mut tex))
                .map_err(|e| HostError::Capture(format!("GDI fallback CreateTexture2D: {e}")))?;
            tex.ok_or_else(|| HostError::Capture("null GDI fallback texture".into()))
        }
    }
}

impl CaptureSource for DxgiCaptureSource {
    type Frame = ID3D11Texture2D;

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(self.displays.iter().map(|d| d.info.clone()).collect())
    }

    fn configure(&mut self, _config: CaptureConfig) -> Result<(), HostError> {
        Ok(())
    }

    fn acquire_frame(&mut self, timeout: Duration) -> Result<CaptureEvent<Self::Frame>, HostError> {
        match &mut self.backend {
            WindowsCaptureBackend::GdiFallback { rect, bgra_buf } => {
                // Periodically probe for DXGI recovery (e.g. after UAC/lockscreen/RDP clears)
                // so the host never stays permanently stuck on software GDI BitBlt.
                let entered = *self.gdi_entered_at.get_or_insert_with(Instant::now);
                if entered.elapsed() >= Duration::from_secs(3) {
                    self.gdi_entered_at = None;
                    let _ = crate::service_scm::ensure_active_input_desktop();
                    return Ok(CaptureEvent::SourceLost);
                }
                let tex = Self::capture_gdi_to_gpu_texture(&self.device, *rect, bgra_buf)?;
                Ok(CaptureEvent::Frame(tex))
            }
            WindowsCaptureBackend::Dxgi(duplication) => unsafe {
                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource: Option<IDXGIResource> = None;
                let timeout_ms = timeout.as_millis().min(u32::MAX as u128) as u32;

                match duplication.AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource) {
                    Ok(()) => {}
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        return Ok(CaptureEvent::Timeout);
                    }
                    Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                        let _ = crate::service_scm::ensure_active_input_desktop();
                        return Ok(CaptureEvent::SourceLost);
                    }
                    Err(e) => {
                        return Err(HostError::Capture(format!(
                            "DXGI AcquireNextFrame failed: {e}"
                        )));
                    }
                }

                // RAII guard ensures `ReleaseFrame()` is ALWAYS called once `AcquireNextFrame` succeeds.
                struct DxgiFrameGuard<'a>(&'a IDXGIOutputDuplication);
                impl Drop for DxgiFrameGuard<'_> {
                    fn drop(&mut self) {
                        unsafe {
                            let _ = self.0.ReleaseFrame();
                        }
                    }
                }
                let _frame_guard = DxgiFrameGuard(duplication);

                // Skip pointer-only updates before the first real desktop present arrives;
                // otherwise `AcquireNextFrame` yields an uninitialized black desktop surface.
                if !self.has_real_frame
                    && frame_info.LastPresentTime == 0
                    && frame_info.AccumulatedFrames == 0
                {
                    return Ok(CaptureEvent::Timeout);
                }

                let src_tex: ID3D11Texture2D = resource
                    .ok_or_else(|| HostError::Capture("DXGI returned null resource".into()))?
                    .cast()
                    .map_err(|e| {
                        HostError::Capture(format!("IDXGIResource -> ID3D11Texture2D cast: {e}"))
                    })?;

                let mut src_desc = D3D11_TEXTURE2D_DESC::default();
                src_tex.GetDesc(&mut src_desc);

                let needs_realloc = match &self.gpu_copy_tex {
                    Some(t) => {
                        let mut cur_desc = D3D11_TEXTURE2D_DESC::default();
                        t.GetDesc(&mut cur_desc);
                        cur_desc.Width != src_desc.Width
                            || cur_desc.Height != src_desc.Height
                            || cur_desc.Format != src_desc.Format
                    }
                    None => true,
                };
                if needs_realloc {
                    let desc = D3D11_TEXTURE2D_DESC {
                        Width: src_desc.Width,
                        Height: src_desc.Height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: src_desc.Format,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0)
                            as u32,
                        CPUAccessFlags: 0,
                        MiscFlags: 0,
                    };
                    let mut created = None;
                    self.device
                        .CreateTexture2D(&desc, None, Some(&mut created))
                        .map_err(|e| HostError::Capture(format!("CreateTexture2D failed: {e}")))?;
                    let tex = created
                        .ok_or_else(|| HostError::Capture("null GPU copy texture".into()))?;
                    self.gpu_copy_tex = Some(tex);
                }
                let dst_tex = self.gpu_copy_tex.as_ref().unwrap().clone();

                self.context.CopyResource(&dst_tex, &src_tex);
                self.has_real_frame = true;
                Ok(CaptureEvent::Frame(dst_tex))
            },
        }
    }

    fn capabilities(&self) -> CaptureCapabilities {
        let is_dxgi = matches!(self.backend, WindowsCaptureBackend::Dxgi(_));
        CaptureCapabilities {
            backend_name: if is_dxgi {
                "windows-dxgi-desktop-duplication".into()
            } else {
                "windows-gdi-d3d11-fallback".into()
            },
            zero_copy_gpu: is_dxgi,
            supports_virtual_display: false,
            supports_hdr10: is_dxgi,
            requires_user_permission_grant: false,
        }
    }
}
