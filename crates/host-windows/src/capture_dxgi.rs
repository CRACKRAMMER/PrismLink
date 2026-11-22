use std::time::Duration;

use prismlink_host_core::{
    CaptureCapabilities, CaptureConfig, CaptureEvent, CaptureSource, HostError,
};
use prismlink_media_common::DisplayInfo;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
};
use windows::core::Interface;

/// Zero-copy GPU-resident DXGI Desktop Duplication capture source (`ID3D11Texture2D`).
pub struct DxgiCaptureSource {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    gpu_copy_tex: Option<ID3D11Texture2D>,
    display_info: DisplayInfo,
}

impl DxgiCaptureSource {
    pub fn new(display_index: u32) -> Result<Self, HostError> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()
                .map_err(|e| HostError::Capture(format!("CreateDXGIFactory1 failed: {e}")))?;
            let adapter = factory
                .EnumAdapters1(0)
                .map_err(|e| HostError::Capture(format!("EnumAdapters1(0) failed: {e}")))?;
            let output = adapter.EnumOutputs(display_index).map_err(|e| {
                HostError::Capture(format!("EnumOutputs({display_index}) failed: {e}"))
            })?;
            let output1: IDXGIOutput1 = output
                .cast()
                .map_err(|e| HostError::Capture(format!("IDXGIOutput1 cast failed: {e}")))?;
            let desc = output
                .GetDesc()
                .map_err(|e| HostError::Capture(format!("IDXGIOutput::GetDesc failed: {e}")))?;

            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                None,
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

            let duplication = output1.DuplicateOutput(&device).map_err(|e| {
                HostError::Capture(format!("IDXGIOutput1::DuplicateOutput failed: {e}"))
            })?;

            let width =
                (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left).max(1) as u32;
            let height =
                (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top).max(1) as u32;
            let name = String::from_utf16_lossy(
                &desc.DeviceName[..desc
                    .DeviceName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.DeviceName.len())],
            );

            Ok(Self {
                device,
                context,
                duplication,
                gpu_copy_tex: None,
                display_info: DisplayInfo {
                    display_id: display_index,
                    name,
                    width,
                    height,
                    refresh_mhz: 120_000,
                    primary: display_index == 0,
                    hdr_capable: false,
                    virtual_display: false,
                },
            })
        }
    }

    pub fn d3d11_device(&self) -> &ID3D11Device {
        &self.device
    }

    pub fn d3d11_context(&self) -> &ID3D11DeviceContext {
        &self.context
    }
}

impl CaptureSource for DxgiCaptureSource {
    type Frame = ID3D11Texture2D;

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(vec![self.display_info.clone()])
    }

    fn configure(&mut self, _config: CaptureConfig) -> Result<(), HostError> {
        Ok(())
    }

    fn acquire_frame(&mut self, timeout: Duration) -> Result<CaptureEvent<Self::Frame>, HostError> {
        unsafe {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            let timeout_ms = timeout.as_millis().min(u32::MAX as u128) as u32;

            match self
                .duplication
                .AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource)
            {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    return Ok(CaptureEvent::Timeout);
                }
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    return Ok(CaptureEvent::SourceLost);
                }
                Err(e) => {
                    return Err(HostError::Capture(format!(
                        "DXGI AcquireNextFrame failed: {e}"
                    )));
                }
            }

            let src_tex: ID3D11Texture2D = resource
                .ok_or_else(|| HostError::Capture("DXGI returned null resource".into()))?
                .cast()
                .map_err(|e| {
                    HostError::Capture(format!("IDXGIResource -> ID3D11Texture2D cast: {e}"))
                })?;

            let mut src_desc = D3D11_TEXTURE2D_DESC::default();
            src_tex.GetDesc(&mut src_desc);

            // GPU-only CopyResource into our persistent DEFAULT-usage texture (ZERO CPU staging readback!)
            let dst_tex = match &self.gpu_copy_tex {
                Some(t) => t.clone(),
                None => {
                    let desc = D3D11_TEXTURE2D_DESC {
                        Width: src_desc.Width,
                        Height: src_desc.Height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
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
                    self.gpu_copy_tex = Some(tex.clone());
                    tex
                }
            };

            self.context.CopyResource(&dst_tex, &src_tex);
            let _ = self.duplication.ReleaseFrame();
            Ok(CaptureEvent::Frame(dst_tex))
        }
    }

    fn capabilities(&self) -> CaptureCapabilities {
        CaptureCapabilities {
            backend_name: "windows-dxgi-desktop-duplication".into(),
            zero_copy_gpu: true,
            supports_virtual_display: false,
            supports_hdr10: true,
            requires_user_permission_grant: false,
        }
    }
}
