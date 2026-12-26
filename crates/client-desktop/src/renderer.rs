use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use egui_wgpu::ScreenDescriptor;
use prismlink_client_core::ScaleMode;
use tracing::{debug, info, warn};

use crate::decoder::{ColorMatrix, DecodedVideoFrame, PixelLayout, TransferFn};
#[cfg(target_os = "linux")]
use crate::vulkan_dmabuf::{
    ImportedZeroCopyPlanes, VulkanDmaBufImporter, create_vulkan_device_with_dmabuf_extensions,
};

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable, PartialEq, Eq)]
struct ColorUniform {
    matrix_kind: u32,
    full_range: u32,
    transfer_fn: u32,
    pixel_layout: u32,
    rotation_quarter_turns: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

pub(crate) fn compute_viewport_rect(
    surface_w: u32,
    surface_h: u32,
    video_w: u32,
    video_h: u32,
    scale_mode: ScaleMode,
    rotation_quarter_turns: u32,
) -> (f32, f32, f32, f32) {
    let sw = surface_w.max(1) as f32;
    let sh = surface_h.max(1) as f32;
    let (disp_w, disp_h) = if (rotation_quarter_turns & 1) == 1 {
        (video_h.max(1) as f32, video_w.max(1) as f32)
    } else {
        (video_w.max(1) as f32, video_h.max(1) as f32)
    };
    match scale_mode {
        ScaleMode::Stretch => (0.0, 0.0, sw, sh),
        ScaleMode::Native1To1 => {
            // Preserve aspect ratio even when portrait/high-res frames exceed window bounds.
            let scale = (sw / disp_w).min(sh / disp_h).min(1.0);
            let w = (disp_w * scale).max(1.0);
            let h = (disp_h * scale).max(1.0);
            (((sw - w) * 0.5).max(0.0), ((sh - h) * 0.5).max(0.0), w, h)
        }
        ScaleMode::AspectFit => {
            let src_aspect = disp_w / disp_h;
            let dst_aspect = sw / sh;
            if (src_aspect - dst_aspect).abs() < 0.002 {
                (0.0, 0.0, sw, sh)
            } else if src_aspect > dst_aspect {
                let h = (sw / src_aspect).max(1.0).min(sh);
                (0.0, ((sh - h) * 0.5).max(0.0), sw, h)
            } else {
                let w = (sh * src_aspect).max(1.0).min(sw);
                (((sw - w) * 0.5).max(0.0), 0.0, w, sh)
            }
        }
    }
}

pub(crate) fn unrotate_norm_point(nx: f32, ny: f32, rotation_quarter_turns: u32) -> (f32, f32) {
    match rotation_quarter_turns & 3 {
        1 => (ny, 1.0 - nx),
        2 => (1.0 - nx, 1.0 - ny),
        3 => (1.0 - ny, nx),
        _ => (nx, ny),
    }
}

/// Optional `egui` overlay pass data. When `None`, the renderer completely skips all `egui`
/// buffer updates and draw calls (zero performance impact when OSD is hidden).
pub struct EguiOverlayFrame {
    pub clipped_primitives: Vec<egui::ClippedPrimitive>,
    pub textures_delta: egui::TexturesDelta,
    pub screen_descriptor: ScreenDescriptor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UploadTextureKind {
    Nv12,
    P010,
    Yuv444p,
    Yuv420p,
}

/// Zero-queue `wgpu` / Vulkan video & Precision Telemetry Dark UI renderer.
///
/// - Swapchain prefers `PresentMode::Immediate` -> `PresentMode::Mailbox` (zero FIFO VSync queue).
/// - Supports `NV12` (8-bit 4:2:0), `P010` (10-bit HDR10 BT.2020 PQ -> ACES Filmic), and
///   `YUV444P` (full-resolution 3-plane 4:4:4 crisp text).
/// - On Linux Vulkan, explicitly injects `VK_KHR_external_memory_fd`,
///   `VK_EXT_external_memory_dma_buf`, and `VK_EXT_image_drm_format_modifier` via `wgpu_hal`,
///   performs single-probe + latched fallback on DRM modifiers, strictly `dup()`s DMA-BUF fds,
///   and pins imported `VkImage`/`VkDeviceMemory`/`AVFrame` through `queue.on_submitted_work_done`.
pub struct WgpuVideoRenderer {
    surface: wgpu::Surface<'static>,
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    config: wgpu::SurfaceConfiguration,
    present_mode: wgpu::PresentMode,
    supported_present_modes: Vec<wgpu::PresentMode>,
    scale_mode: ScaleMode,
    rotation_quarter_turns: u32,
    supports_16bit_norm: bool,

    // Video -> RGB pipeline (NV12 / P010 HDR10 PQ / YUV444P)
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    color_uniform_buf: wgpu::Buffer,
    last_color_uniform: ColorUniform,
    _dummy_tex_v: wgpu::Texture,
    dummy_tex_v_view: wgpu::TextureView,

    // CPU-uploaded multi-plane video textures (allocated lazily on dimension/layout change)
    video_width: u32,
    video_height: u32,
    upload_kind: Option<UploadTextureKind>,
    tex_y: Option<wgpu::Texture>,
    tex_uv: Option<wgpu::Texture>,
    tex_v: Option<wgpu::Texture>,
    bind_group: Option<std::sync::Arc<wgpu::BindGroup>>,
    has_video_frame: bool,
    render_path_label: &'static str,

    // Scratch buffers for rare 10-bit -> 8-bit fallback on adapters lacking TEXTURE_FORMAT_16BIT_NORM
    p010_fallback_y: Vec<u8>,
    p010_fallback_uv: Vec<u8>,

    // Linux zero-copy DMA-BUF importer & currently bound frame pin
    #[cfg(target_os = "linux")]
    dmabuf_importer: VulkanDmaBufImporter,
    #[cfg(target_os = "linux")]
    active_zero_copy_pin: Option<ImportedZeroCopyPlanes>,

    // egui-wgpu renderer (skipped entirely when HUD is hidden!)
    egui_renderer: egui_wgpu::Renderer,
}

impl WgpuVideoRenderer {
    pub fn new(
        surface: wgpu::Surface<'static>,
        instance: &wgpu::Instance,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let adapter = match pollster_block(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        })) {
            Ok(a) => a,
            Err(primary_err) => {
                warn!(
                    error = %primary_err,
                    "No hardware GPU adapter found; retrying with fallback/software adapter"
                );
                pollster_block(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: true,
                }))
                .map_err(|e| format!("wgpu request_adapter failed: {primary_err}; fallback: {e}"))?
            }
        };

        let adapter_backend = adapter.get_info().backend;
        let backend_label = match adapter_backend {
            wgpu::Backend::Vulkan => "Vulkan",
            wgpu::Backend::Metal => "Metal",
            wgpu::Backend::Dx12 => "DX12",
            wgpu::Backend::Gl => "OpenGL/EGL",
            _ => "wgpu",
        };

        let supports_16bit_norm = adapter
            .features()
            .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
        let required_features = if supports_16bit_norm {
            wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
        } else {
            wgpu::Features::empty()
        };

        #[cfg(target_os = "linux")]
        let (device, queue, dmabuf_ext_enabled) = if adapter_backend == wgpu::Backend::Vulkan {
            create_vulkan_device_with_dmabuf_extensions(&adapter, required_features, |fut| {
                pollster_block(fut)
            })?
        } else {
            // Compatibility (OpenGL/EGL) strictly bypasses Vulkan DMA-BUF import and uses Multi-Plane Upload.
            let (d, q) = pollster_block(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("prismlink-gpu-device-compat"),
                required_features,
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::Performance,
                trace: wgpu::Trace::Off,
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
            }))
            .map_err(|e| format!("wgpu request_device failed: {e}"))?;
            (d, q, false)
        };

        #[cfg(not(target_os = "linux"))]
        let (device, queue, dmabuf_ext_enabled) = {
            let (d, q) = pollster_block(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("prismlink-gpu-device"),
                required_features,
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::Performance,
                trace: wgpu::Trace::Off,
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
            }))
            .map_err(|e| format!("wgpu request_device failed: {e}"))?;
            (d, q, false)
        };
        let _ = backend_label;

        let device = Arc::new(device);
        let queue = Arc::new(queue);

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| "surface reported no supported formats".to_owned())?;

        // Zero-queue present priority: Immediate > Mailbox > Fifo
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Immediate) {
            wgpu::PresentMode::Immediate
        } else if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };

        // On macOS Metal, `desired_maximum_frame_latency = 2` prevents `CAMetalLayer nextDrawable`
        // from stalling the SDL3 main thread for up to 1s on `SurfaceError::Timeout` at 120Hz.
        let initial_frame_latency = if cfg!(target_os = "macos") { 2 } else { 1 };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode,
            desired_maximum_frame_latency: initial_frame_latency,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
        };
        surface.configure(&device, &config);

        info!(
            adapter = %adapter.get_info().name,
            backend = ?adapter.get_info().backend,
            ?present_mode,
            ?format,
            supports_16bit_norm,
            dmabuf_ext_enabled,
            "Initialized zero-queue wgpu renderer (NV12 / P010 HDR10 / YUV444P)"
        );

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("video-yuv-to-rgb-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/nv12_to_rgb.wgsl").into()),
        });

        let bind_group_layout = create_video_bind_group_layout(&device);

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("video-pipeline-layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("video-yuv-to-rgb-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("video-linear-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let initial_color = ColorUniform {
            matrix_kind: ColorMatrix::Bt709 as u32,
            full_range: 0,
            transfer_fn: TransferFn::SdrBt709 as u32,
            pixel_layout: PixelLayout::Nv12 as u32,
            rotation_quarter_turns: 0,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        };
        let color_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("video-color-uniform"),
            size: std::mem::size_of::<ColorUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&color_uniform_buf, 0, bytemuck::bytes_of(&initial_color));

        // 1x1 neutral chroma dummy texture for binding 4 (`tex_v`) when rendering 2-plane NV12/P010
        let dummy_tex_v = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dummy-v-plane"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &dummy_tex_v,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[128u8],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(1),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );

        let dummy_tex_v_view = dummy_tex_v.create_view(&wgpu::TextureViewDescriptor::default());
        let egui_renderer = egui_wgpu::Renderer::new(
            &device,
            format,
            egui_wgpu::RendererOptions {
                depth_stencil_format: None,
                msaa_samples: 1,
                dithering: false,
                predictable_texture_filtering: false,
            },
        );

        Ok(Self {
            surface,
            device,
            queue,
            config,
            present_mode,
            supported_present_modes: caps.present_modes,
            scale_mode: ScaleMode::AspectFit,
            rotation_quarter_turns: 0,
            supports_16bit_norm,
            pipeline,
            bind_group_layout,
            sampler,
            color_uniform_buf,
            last_color_uniform: initial_color,
            _dummy_tex_v: dummy_tex_v,
            dummy_tex_v_view,
            video_width: 0,
            video_height: 0,
            upload_kind: None,
            tex_y: None,
            tex_uv: None,
            tex_v: None,
            bind_group: None,
            has_video_frame: false,
            render_path_label: "Multi-Plane Upload",
            p010_fallback_y: Vec::new(),
            p010_fallback_uv: Vec::new(),
            #[cfg(target_os = "linux")]
            dmabuf_importer: VulkanDmaBufImporter::new(dmabuf_ext_enabled),
            #[cfg(target_os = "linux")]
            active_zero_copy_pin: None,
            egui_renderer,
        })
    }

    pub fn present_mode(&self) -> wgpu::PresentMode {
        self.present_mode
    }

    pub fn set_present_config(&mut self, vsync: bool, frame_pacing: bool) {
        let desired = if vsync {
            if frame_pacing
                && self
                    .supported_present_modes
                    .contains(&wgpu::PresentMode::Fifo)
            {
                wgpu::PresentMode::Fifo
            } else if self
                .supported_present_modes
                .contains(&wgpu::PresentMode::Mailbox)
            {
                wgpu::PresentMode::Mailbox
            } else {
                wgpu::PresentMode::Fifo
            }
        } else if self
            .supported_present_modes
            .contains(&wgpu::PresentMode::Immediate)
        {
            wgpu::PresentMode::Immediate
        } else if self
            .supported_present_modes
            .contains(&wgpu::PresentMode::Mailbox)
        {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };
        let latency = if cfg!(target_os = "macos") || (vsync && frame_pacing) {
            2
        } else {
            1
        };
        if self.config.present_mode != desired
            || self.config.desired_maximum_frame_latency != latency
        {
            self.present_mode = desired;
            self.config.present_mode = desired;
            self.config.desired_maximum_frame_latency = latency;
            self.surface.configure(&self.device, &self.config);
        }
    }

    pub fn set_scale_mode(&mut self, mode: ScaleMode) {
        self.scale_mode = mode;
    }

    pub fn set_rotation_quarter_turns(&mut self, quarter_turns: u32) {
        let q = quarter_turns & 3;
        if self.rotation_quarter_turns != q {
            self.rotation_quarter_turns = q;
            let mut u = self.last_color_uniform;
            u.rotation_quarter_turns = q;
            self.write_color_uniform_if_changed(u);
        }
    }

    pub fn video_dimensions(&self) -> (u32, u32) {
        if (self.rotation_quarter_turns & 1) == 1 {
            (self.video_height, self.video_width)
        } else {
            (self.video_width, self.video_height)
        }
    }

    /// Map a logical SDL window point `(x, y)` inside `(win_w, win_h)` to normalized `[0.0, 1.0]`
    /// coordinates within the active letterboxed/pillarboxed video viewport (pixel-accurate across
    /// AspectFit, Native1To1, Stretch, rotation, and HiDPI fractional scaling).
    pub fn map_logical_point_to_video_norm(
        &self,
        x: f32,
        y: f32,
        win_w: u32,
        win_h: u32,
    ) -> (f32, f32) {
        let lw = win_w.max(1) as f32;
        let lh = win_h.max(1) as f32;
        if self.video_width == 0 || self.video_height == 0 {
            let nx = (x / lw).clamp(0.0, 1.0);
            let ny = (y / lh).clamp(0.0, 1.0);
            return unrotate_norm_point(nx, ny, self.rotation_quarter_turns);
        }
        let (vx, vy, vw, vh) = self.compute_video_viewport();
        let sx = self.config.width.max(1) as f32 / lw;
        let sy = self.config.height.max(1) as f32 / lh;
        let px = x * sx;
        let py = y * sy;
        let nx = ((px - vx) / vw.max(1.0)).clamp(0.0, 1.0);
        let ny = ((py - vy) / vh.max(1.0)).clamp(0.0, 1.0);
        unrotate_norm_point(nx, ny, self.rotation_quarter_turns)
    }

    /// Returns true if a logical SDL window point `(x, y)` lies strictly inside the rendered video
    /// rectangle (excluding letterbox/pillarbox black bars). Used to hide the local OS cursor over
    /// the active remote desktop canvas while restoring it cleanly over margins and HUD areas.
    pub fn is_logical_point_in_video_rect(&self, x: f32, y: f32, win_w: u32, win_h: u32) -> bool {
        let lw = win_w.max(1) as f32;
        let lh = win_h.max(1) as f32;
        if x < 0.0 || y < 0.0 || x > lw || y > lh {
            return false;
        }
        if self.video_width == 0 || self.video_height == 0 {
            return true;
        }
        let (vx, vy, vw, vh) = self.compute_video_viewport();
        let sx = self.config.width.max(1) as f32 / lw;
        let sy = self.config.height.max(1) as f32 / lh;
        let px = x * sx;
        let py = y * sy;
        px >= vx && px <= vx + vw && py >= vy && py <= vy + vh
    }

    fn compute_video_viewport(&self) -> (f32, f32, f32, f32) {
        compute_viewport_rect(
            self.config.width,
            self.config.height,
            self.video_width,
            self.video_height,
            self.scale_mode,
            self.rotation_quarter_turns,
        )
    }

    /// Active GPU ingestion path label for OSD & diagnostics (`Zero-Copy DMA-BUF` vs `Multi-Plane Upload (...)`).
    pub fn render_path_label(&self) -> &'static str {
        self.render_path_label
    }

    /// True if Linux Vulkan DMA-BUF import is still active/probing; false if GL/fallback is latched
    /// (allowing the decoder thread to skip redundant `av_hwframe_map(DRM_PRIME)` work).
    pub fn wants_drm_prime(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.dmabuf_importer.wants_drm_prime()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if self.config.width != width || self.config.height != height {
            self.config.width = width;
            self.config.height = height;
            self.surface.configure(&self.device, &self.config);
        }
    }

    pub fn has_video_frame(&self) -> bool {
        self.has_video_frame
    }

    pub fn clear_video_frame(&mut self) {
        self.has_video_frame = false;
        #[cfg(target_os = "linux")]
        {
            self.active_zero_copy_pin = None;
            self.dmabuf_importer.clear_cache();
        }
    }

    fn write_color_uniform_if_changed(&mut self, uniform: ColorUniform) {
        if uniform != self.last_color_uniform {
            self.queue
                .write_buffer(&self.color_uniform_buf, 0, bytemuck::bytes_of(&uniform));
            self.last_color_uniform = uniform;
        }
    }

    /// Ingest one decoded hardware/software frame into GPU textures.
    ///
    /// Takes ownership of `DecodedVideoFrame` so that on Linux Zero-Copy DMA-BUF import, the
    /// backing `AVFrame` + `VkImage` + `VkDeviceMemory` can be pinned via `Arc` until
    /// `queue.on_submitted_work_done` fires!
    pub fn upload_decoded_frame(&mut self, frame: DecodedVideoFrame) -> Result<(), String> {
        let w = frame.width();
        let h = frame.height();
        let max_dim = self.device.limits().max_texture_dimension_2d;
        if w < 2 || h < 2 {
            return Ok(());
        }
        if w > max_dim || h > max_dim {
            return Err(format!(
                "decoded video frame {w}x{h} exceeds GPU max texture dimension {max_dim}"
            ));
        }

        let matrix_kind = frame.color_matrix() as u32;
        let full_range = u32::from(frame.full_range());
        let transfer_fn = frame.transfer_fn() as u32;
        #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
        let frame_layout = frame.pixel_layout();

        // 1. Linux Vulkan Zero-Copy DMA-BUF attempt (single-probe + latched fallback, with
        //    DRM GEM inode LRU cache reusing VkImage/VkDeviceMemory/wgpu::BindGroup across frames)
        #[cfg(target_os = "linux")]
        let mut frame = {
            let frame_arc = Arc::new(frame);
            let bind_group_layout = &self.bind_group_layout;
            let sampler = &self.sampler;
            let color_uniform_buf = &self.color_uniform_buf;
            let dummy_tex_v_view = &self.dummy_tex_v_view;
            let dev = &self.device;
            if let Some(imported) = self.dmabuf_importer.try_import(
                dev,
                &frame_arc,
                self.supports_16bit_norm,
                |tex_y, tex_uv| {
                    let view_y = tex_y.create_view(&wgpu::TextureViewDescriptor::default());
                    let view_uv = tex_uv.create_view(&wgpu::TextureViewDescriptor::default());
                    dev.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("dmabuf-zero-copy-bind-group"),
                        layout: bind_group_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(&view_y),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&view_uv),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: color_uniform_buf.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: wgpu::BindingResource::TextureView(dummy_tex_v_view),
                            },
                        ],
                    })
                },
            ) {
                self.write_color_uniform_if_changed(ColorUniform {
                    matrix_kind,
                    full_range,
                    transfer_fn,
                    pixel_layout: frame_layout as u32,
                    rotation_quarter_turns: self.rotation_quarter_turns,
                    _pad0: 0,
                    _pad1: 0,
                    _pad2: 0,
                });

                self.bind_group = Some(std::sync::Arc::clone(&imported.bind_group));
                self.active_zero_copy_pin = Some(imported);
                self.upload_kind = None; // force re-bind if we later fall back to CPU upload
                self.video_width = w;
                self.video_height = h;
                self.has_video_frame = true;
                self.render_path_label = match frame_layout {
                    PixelLayout::P010 => "Zero-Copy DMA-BUF (P010 HDR10)",
                    _ => "Zero-Copy DMA-BUF (NV12)",
                };
                return Ok(());
            }
            self.active_zero_copy_pin = None;
            self.dmabuf_importer.mark_fallback_active();
            Arc::try_unwrap(frame_arc)
                .unwrap_or_else(|_| unreachable!("sole owner after try_import returned None"))
        };

        #[cfg(not(target_os = "linux"))]
        let mut frame = frame;

        // 2. Multi-Plane Upload path (latched fallback on incompatible modifier, SW 4:4:4, Win/macOS)
        let planes = frame.map_planes()?;
        if planes.width < 2
            || planes.height < 2
            || planes.width > max_dim
            || planes.height > max_dim
        {
            return Err(format!(
                "mapped plane dimensions {}x{} out of bounds (max {max_dim})",
                planes.width, planes.height
            ));
        }
        let need_even = !matches!(planes.layout, PixelLayout::Yuv444p);
        if need_even && ((planes.width & 1) != 0 || (planes.height & 1) != 0) {
            return Err(format!(
                "chroma-subsampled frame has odd dimensions {}x{}",
                planes.width, planes.height
            ));
        }
        match planes.layout {
            PixelLayout::Nv12 => {
                self.ensure_upload_textures(planes.width, planes.height, UploadTextureKind::Nv12);
                self.write_color_uniform_if_changed(ColorUniform {
                    matrix_kind,
                    full_range,
                    transfer_fn,
                    pixel_layout: PixelLayout::Nv12 as u32,
                    rotation_quarter_turns: self.rotation_quarter_turns,
                    _pad0: 0,
                    _pad1: 0,
                    _pad2: 0,
                });
                self.upload_2d_plane(
                    self.tex_y.as_ref().unwrap(),
                    planes.plane0,
                    planes.plane0_stride,
                    planes.width,
                    planes.height,
                );
                self.upload_2d_plane(
                    self.tex_uv.as_ref().unwrap(),
                    planes.plane1,
                    planes.plane1_stride,
                    planes.width / 2,
                    planes.height / 2,
                );
                self.render_path_label = "Multi-Plane Upload (NV12)";
            }
            PixelLayout::P010 => {
                if self.supports_16bit_norm {
                    self.ensure_upload_textures(
                        planes.width,
                        planes.height,
                        UploadTextureKind::P010,
                    );
                    self.write_color_uniform_if_changed(ColorUniform {
                        matrix_kind,
                        full_range,
                        transfer_fn,
                        pixel_layout: PixelLayout::P010 as u32,
                        rotation_quarter_turns: self.rotation_quarter_turns,
                        _pad0: 0,
                        _pad1: 0,
                        _pad2: 0,
                    });
                    self.upload_2d_plane(
                        self.tex_y.as_ref().unwrap(),
                        planes.plane0,
                        planes.plane0_stride,
                        planes.width,
                        planes.height,
                    );
                    self.upload_2d_plane(
                        self.tex_uv.as_ref().unwrap(),
                        planes.plane1,
                        planes.plane1_stride,
                        planes.width / 2,
                        planes.height / 2,
                    );
                    self.render_path_label = "Multi-Plane Upload (P010 HDR10)";
                } else {
                    // Graceful 8-bit MSB extraction for GL/software adapters lacking TEXTURE_FORMAT_16BIT_NORM
                    self.ensure_upload_textures(
                        planes.width,
                        planes.height,
                        UploadTextureKind::Nv12,
                    );
                    self.write_color_uniform_if_changed(ColorUniform {
                        matrix_kind,
                        full_range,
                        transfer_fn,
                        pixel_layout: PixelLayout::Nv12 as u32,
                        rotation_quarter_turns: self.rotation_quarter_turns,
                        _pad0: 0,
                        _pad1: 0,
                        _pad2: 0,
                    });
                    let w_u = planes.width as usize;
                    let h_u = planes.height as usize;
                    let y_stride = planes.plane0_stride as usize;
                    let uv_h = h_u / 2;
                    let uv_stride = planes.plane1_stride as usize;
                    let min_y_bytes = h_u
                        .checked_sub(1)
                        .and_then(|r| r.checked_mul(y_stride))
                        .and_then(|o| o.checked_add(w_u.saturating_mul(2)))
                        .unwrap_or(usize::MAX);
                    let min_uv_bytes = uv_h
                        .checked_sub(1)
                        .and_then(|r| r.checked_mul(uv_stride))
                        .and_then(|o| o.checked_add(w_u.saturating_mul(2)))
                        .unwrap_or(usize::MAX);
                    if y_stride < w_u * 2
                        || uv_stride < w_u * 2
                        || planes.plane0.len() < min_y_bytes
                        || planes.plane1.len() < min_uv_bytes
                    {
                        return Err("P010 fallback plane buffer too small for stride/dims".into());
                    }
                    self.p010_fallback_y.resize(w_u * h_u, 0);
                    for row in 0..h_u {
                        let src = &planes.plane0[row * y_stride..row * y_stride + w_u * 2];
                        let dst = &mut self.p010_fallback_y[row * w_u..(row + 1) * w_u];
                        for x in 0..w_u {
                            // P010 is little-endian 16-bit with top 10 bits MSB-aligned -> byte 1 is top 8 bits!
                            dst[x] = src[x * 2 + 1];
                        }
                    }
                    self.p010_fallback_uv.resize(w_u * uv_h, 128);
                    for row in 0..uv_h {
                        let src = &planes.plane1[row * uv_stride..row * uv_stride + w_u * 2];
                        let dst = &mut self.p010_fallback_uv[row * w_u..(row + 1) * w_u];
                        for x in 0..w_u {
                            dst[x] = src[x * 2 + 1];
                        }
                    }
                    self.upload_2d_plane(
                        self.tex_y.as_ref().unwrap(),
                        &self.p010_fallback_y,
                        planes.width,
                        planes.width,
                        planes.height,
                    );
                    self.upload_2d_plane(
                        self.tex_uv.as_ref().unwrap(),
                        &self.p010_fallback_uv,
                        planes.width,
                        planes.width / 2,
                        planes.height / 2,
                    );
                    self.render_path_label = "Multi-Plane Upload (P010->8b Fallback)";
                }
            }
            PixelLayout::Yuv444p => {
                self.ensure_upload_textures(
                    planes.width,
                    planes.height,
                    UploadTextureKind::Yuv444p,
                );
                self.write_color_uniform_if_changed(ColorUniform {
                    matrix_kind,
                    full_range,
                    transfer_fn,
                    pixel_layout: PixelLayout::Yuv444p as u32,
                    rotation_quarter_turns: self.rotation_quarter_turns,
                    _pad0: 0,
                    _pad1: 0,
                    _pad2: 0,
                });
                self.upload_2d_plane(
                    self.tex_y.as_ref().unwrap(),
                    planes.plane0,
                    planes.plane0_stride,
                    planes.width,
                    planes.height,
                );
                self.upload_2d_plane(
                    self.tex_uv.as_ref().unwrap(),
                    planes.plane1,
                    planes.plane1_stride,
                    planes.width,
                    planes.height,
                );
                if let Some((plane2, stride2)) = planes.plane2 {
                    self.upload_2d_plane(
                        self.tex_v.as_ref().unwrap(),
                        plane2,
                        stride2,
                        planes.width,
                        planes.height,
                    );
                }
                self.render_path_label = "Multi-Plane Upload (YUV444P 4:4:4)";
            }
            PixelLayout::Yuv420p => {
                self.ensure_upload_textures(
                    planes.width,
                    planes.height,
                    UploadTextureKind::Yuv420p,
                );
                self.write_color_uniform_if_changed(ColorUniform {
                    matrix_kind,
                    full_range,
                    transfer_fn,
                    pixel_layout: PixelLayout::Yuv420p as u32,
                    rotation_quarter_turns: self.rotation_quarter_turns,
                    _pad0: 0,
                    _pad1: 0,
                    _pad2: 0,
                });
                self.upload_2d_plane(
                    self.tex_y.as_ref().unwrap(),
                    planes.plane0,
                    planes.plane0_stride,
                    planes.width,
                    planes.height,
                );
                self.upload_2d_plane(
                    self.tex_uv.as_ref().unwrap(),
                    planes.plane1,
                    planes.plane1_stride,
                    planes.width / 2,
                    planes.height / 2,
                );
                if let Some((plane2, stride2)) = planes.plane2 {
                    self.upload_2d_plane(
                        self.tex_v.as_ref().unwrap(),
                        plane2,
                        stride2,
                        planes.width / 2,
                        planes.height / 2,
                    );
                }
                self.render_path_label = "Multi-Plane Upload (YUV420P)";
            }
        }

        self.has_video_frame = true;
        Ok(())
    }

    fn upload_2d_plane(
        &self,
        texture: &wgpu::Texture,
        data: &[u8],
        bytes_per_row: u32,
        width: u32,
        height: u32,
    ) {
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    fn ensure_upload_textures(&mut self, width: u32, height: u32, kind: UploadTextureKind) {
        if self.video_width == width
            && self.video_height == height
            && self.upload_kind == Some(kind)
            && self.bind_group.is_some()
        {
            return;
        }
        debug!(width, height, ?kind, "allocating GPU video textures");

        let (fmt_y, fmt_uv, uv_w, uv_h, alloc_v) = match kind {
            UploadTextureKind::Nv12 => (
                wgpu::TextureFormat::R8Unorm,
                wgpu::TextureFormat::Rg8Unorm,
                width / 2,
                height / 2,
                false,
            ),
            UploadTextureKind::P010 => (
                wgpu::TextureFormat::R16Unorm,
                wgpu::TextureFormat::Rg16Unorm,
                width / 2,
                height / 2,
                false,
            ),
            UploadTextureKind::Yuv444p => (
                wgpu::TextureFormat::R8Unorm,
                wgpu::TextureFormat::R8Unorm,
                width,
                height,
                true,
            ),
            UploadTextureKind::Yuv420p => (
                wgpu::TextureFormat::R8Unorm,
                wgpu::TextureFormat::R8Unorm,
                width / 2,
                height / 2,
                true,
            ),
        };

        let tex_y = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("video-y-plane"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: fmt_y,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        let tex_uv = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("video-uv-or-u-plane"),
            size: wgpu::Extent3d {
                width: uv_w,
                height: uv_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: fmt_uv,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        let tex_v = if alloc_v {
            Some(self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("video-v-plane"),
                size: wgpu::Extent3d {
                    width: uv_w,
                    height: uv_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            }))
        } else {
            None
        };

        let view_y = tex_y.create_view(&wgpu::TextureViewDescriptor::default());
        let view_uv = tex_uv.create_view(&wgpu::TextureViewDescriptor::default());
        let owned_view_v = tex_v
            .as_ref()
            .map(|t| t.create_view(&wgpu::TextureViewDescriptor::default()));
        let view_v = owned_view_v.as_ref().unwrap_or(&self.dummy_tex_v_view);

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("video-upload-bind-group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view_y),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view_uv),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.color_uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(view_v),
                },
            ],
        });

        self.video_width = width;
        self.video_height = height;
        self.upload_kind = Some(kind);
        self.tex_y = Some(tex_y);
        self.tex_uv = Some(tex_uv);
        self.tex_v = tex_v;
        self.bind_group = Some(std::sync::Arc::new(bind_group));
    }

    /// Render the current video frame (if streaming) and optional `egui` overlay pass.
    /// When `egui_overlay` is `None`, zero `egui` GPU work is performed!
    pub fn render_frame(&mut self, egui_overlay: Option<EguiOverlayFrame>) {
        // Apply one-shot `egui` font/image texture updates BEFORE acquiring the swapchain surface
        // so `SurfaceError::Outdated` / `Lost` (e.g. during window resize or fullscreen switch)
        // NEVER drops pending texture deltas and corrupts subsequent HUD frames.
        if let Some(overlay) = &egui_overlay {
            for (id, image_delta) in &overlay.textures_delta.set {
                self.egui_renderer
                    .update_texture(&self.device, &self.queue, *id, image_delta);
            }
        }

        let output = match self.surface.get_current_texture() {
            Ok(tex) => tex,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                if let Some(overlay) = egui_overlay {
                    for id in overlay.textures_delta.free {
                        self.egui_renderer.free_texture(&id);
                    }
                }
                self.surface.configure(&self.device, &self.config);
                return;
            }
            Err(e) => {
                if let Some(overlay) = egui_overlay {
                    for id in overlay.textures_delta.free {
                        self.egui_renderer.free_texture(&id);
                    }
                }
                warn!(error = %e, "wgpu surface acquire error");
                return;
            }
        };

        let view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("prismlink-frame-encoder"),
            });

        // Pass 1: Clear to Obsidian #0B0E14 and draw Video->RGB fullscreen triangle if streaming
        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("video-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.043,
                            g: 0.055,
                            b: 0.078,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
            });

            if self.has_video_frame
                && let Some(bg) = &self.bind_group
            {
                let (vx, vy, vw, vh) = self.compute_video_viewport();
                rpass.set_viewport(vx, vy, vw, vh, 0.0, 1.0);
                rpass.set_pipeline(&self.pipeline);
                rpass.set_bind_group(0, bg.as_ref(), &[]);
                rpass.draw(0..3, 0..1);
            }
        }

        // Pass 2: Optional Precision Telemetry Dark egui pass (COMPLETELY SKIPPED when hidden!)
        let mut free_textures = Vec::new();
        if let Some(overlay) = egui_overlay {
            self.egui_renderer.update_buffers(
                &self.device,
                &self.queue,
                &mut encoder,
                &overlay.clipped_primitives,
                &overlay.screen_descriptor,
            );
            {
                let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui-hud-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                });
                let mut rpass = rpass.forget_lifetime();
                self.egui_renderer.render(
                    &mut rpass,
                    &overlay.clipped_primitives,
                    &overlay.screen_descriptor,
                );
            }
            free_textures = overlay.textures_delta.free;
        }

        self.queue.submit(std::iter::once(encoder.finish()));

        // STRICT ASYNC GPU LIFECYCLE PINNING:
        // Hold imported VkImage / VkDeviceMemory / backing AVFrame alive until Vulkan finishes sampling!
        #[cfg(target_os = "linux")]
        if let Some(pin) = self.active_zero_copy_pin.clone() {
            self.queue.on_submitted_work_done(move || {
                drop(pin);
            });
        }

        output.present();

        // Non-blocking poll so completed `on_submitted_work_done` callbacks recycle AVFrames promptly
        let _ = self.device.poll(wgpu::PollType::Poll);

        for id in free_textures {
            self.egui_renderer.free_texture(&id);
        }
    }
}

fn create_video_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("video-bind-group-layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    multisampled: false,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    multisampled: false,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    multisampled: false,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                },
                count: None,
            },
        ],
    })
}

/// Headless GPU verification helper: renders imported zero-copy `tex_y` + `tex_uv` through the
/// production `nv12_to_rgb.wgsl` shader into an offscreen 64x64 RGBA8 target and reads back
/// `(center_rgba, top_band_max_r)` to verify pixel fidelity on real Vulkan drivers.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
pub fn sample_zero_copy_textures_gpu(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tex_y: &wgpu::Texture,
    tex_uv: &wgpu::Texture,
    matrix: ColorMatrix,
    full_range: bool,
    transfer_fn: TransferFn,
    layout: PixelLayout,
) -> ([u8; 4], u8) {
    let dummy_v = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("zc-verify-dummy-v"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let data = render_and_readback_64x64_impl(
        device,
        queue,
        tex_y,
        tex_uv,
        &dummy_v,
        ColorUniform {
            matrix_kind: matrix as u32,
            full_range: u32::from(full_range),
            transfer_fn: transfer_fn as u32,
            pixel_layout: layout as u32,
            rotation_quarter_turns: 0,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        },
        wgpu::FilterMode::Linear,
    );
    let c = &data[(32 * 256 + 32 * 4)..(32 * 256 + 32 * 4 + 4)];
    let mut top_max_r = 0u8;
    for row in 0..8 {
        for col in 0..64 {
            let r = data[row * 256 + col * 4];
            top_max_r = top_max_r.max(r);
        }
    }
    ([c[0], c[1], c[2], c[3]], top_max_r)
}

#[cfg(any(test, target_os = "linux"))]
#[allow(clippy::too_many_arguments)]
fn render_and_readback_64x64_impl(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tex_y: &wgpu::Texture,
    tex_uv: &wgpu::Texture,
    tex_v: &wgpu::Texture,
    color_cfg: ColorUniform,
    filter: wgpu::FilterMode,
) -> Vec<u8> {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("video-verify-shader"),
        source: wgpu::ShaderSource::Wgsl(include_str!("shaders/nv12_to_rgb.wgsl").into()),
    });
    let bgl = create_video_bind_group_layout(device);
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[&bgl],
        push_constant_ranges: &[],
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    });

    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: filter,
        min_filter: filter,
        ..Default::default()
    });
    let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: std::mem::size_of::<ColorUniform>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&color_cfg));

    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(
                    &tex_y.create_view(&wgpu::TextureViewDescriptor::default()),
                ),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(
                    &tex_uv.create_view(&wgpu::TextureViewDescriptor::default()),
                ),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: ubuf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(
                    &tex_v.create_view(&wgpu::TextureViewDescriptor::default()),
                ),
            },
        ],
    });

    let (w, h) = (64u32, 64u32);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (256 * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    {
        let tv = target.create_view(&wgpu::TextureViewDescriptor::default());
        let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &tv,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            occlusion_query_set: None,
            timestamp_writes: None,
        });
        rp.set_pipeline(&pipeline);
        rp.set_bind_group(0, &bg, &[]);
        rp.draw(0..3, 0..1);
    }
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(enc.finish()));

    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().unwrap().unwrap();
    slice.get_mapped_range().to_vec()
}

/// Minimal synchronous future poller using Tokio's current-thread runtime.
fn pollster_block<F: std::future::Future>(fut: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("init helper runtime");
    rt.block_on(fut)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn create_test_device(need_16bit: bool) -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN | wgpu::Backends::METAL | wgpu::Backends::DX12,
            ..Default::default()
        });
        let adapter = pollster_block(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .ok()?;
        let features = if need_16bit {
            if !adapter
                .features()
                .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM)
            {
                return None;
            }
            wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
        } else {
            wgpu::Features::empty()
        };
        pollster_block(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("video-shader-test-device"),
            required_features: features,
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
        }))
        .ok()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_and_readback_64x64(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex_y: &wgpu::Texture,
        tex_uv: &wgpu::Texture,
        tex_v: &wgpu::Texture,
        color_cfg: ColorUniform,
        filter: wgpu::FilterMode,
    ) -> Vec<u8> {
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("video-test-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/nv12_to_rgb.wgsl").into()),
        });
        let bgl = create_video_bind_group_layout(device);
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&bgl],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: filter,
            min_filter: filter,
            ..Default::default()
        });
        let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: std::mem::size_of::<ColorUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&color_cfg));

        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &tex_y.create_view(&wgpu::TextureViewDescriptor::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &tex_uv.create_view(&wgpu::TextureViewDescriptor::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: ubuf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(
                        &tex_v.create_view(&wgpu::TextureViewDescriptor::default()),
                    ),
                },
            ],
        });

        let w = 64u32;
        let h = 64u32;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (256 * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut enc =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let tv = target.create_view(&wgpu::TextureViewDescriptor::default());
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &tv,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
            });
            rp.set_pipeline(&pipeline);
            rp.set_bind_group(0, &bg, &[]);
            rp.draw(0..3, 0..1);
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(enc.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        slice.get_mapped_range().to_vec()
    }

    /// Serialize headless Vulkan/wgpu test creation so concurrent Mesa ICD loader threads
    /// never race in sandboxed/headless CI environments.
    pub(crate) static GPU_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn wgsl_nv12_bt709_limited_renders_exact_red_and_grey_not_green() {
        let _gpu_guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some((device, queue)) = create_test_device(false) else {
            return;
        };
        let (w, h) = (64u32, 64u32);
        let tex_y = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let tex_uv = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: w / 2,
                height: h / 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rg8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let dummy_v = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        // BT.709 Limited RED: Y=63, Cb=102, Cr=240
        let y_bytes = vec![63u8; (w * h) as usize];
        let mut uv_bytes = Vec::with_capacity(((w / 2) * (h / 2) * 2) as usize);
        for _ in 0..((w / 2) * (h / 2)) {
            uv_bytes.push(102u8);
            uv_bytes.push(240u8);
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex_y,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &y_bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex_uv,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &uv_bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w),
                rows_per_image: Some(h / 2),
            },
            wgpu::Extent3d {
                width: w / 2,
                height: h / 2,
                depth_or_array_layers: 1,
            },
        );

        let data = render_and_readback_64x64(
            &device,
            &queue,
            &tex_y,
            &tex_uv,
            &dummy_v,
            ColorUniform {
                matrix_kind: ColorMatrix::Bt709 as u32,
                full_range: 0,
                transfer_fn: TransferFn::SdrBt709 as u32,
                pixel_layout: PixelLayout::Nv12 as u32,
                rotation_quarter_turns: 0,
                _pad0: 0,
                _pad1: 0,
                _pad2: 0,
            },
            wgpu::FilterMode::Linear,
        );
        let px = &data[(32 * 256 + 32 * 4)..(32 * 256 + 32 * 4 + 4)];
        assert!(
            px[0] > 240 && px[1] < 15 && px[2] < 15 && px[3] == 255,
            "expected bright RED RGBA, got {:?}",
            px
        );
    }

    #[test]
    fn wgsl_p010_hdr10_bt2020_pq_tonemaps_vivid_red_not_washed_out() {
        let _gpu_guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some((device, queue)) = create_test_device(true) else {
            return;
        };
        let (w, h) = (64u32, 64u32);
        let tex_y = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let tex_uv = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: w / 2,
                height: h / 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rg16Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let dummy_v = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        // 10-bit BT.2020 Limited PQ ~203 nits bright red (PQ R' ≈ 0.58, G'=0, B'=0):
        // Y_norm = 0.2627 * 0.58 = 0.1524 -> 10-bit limited Y = 64 + 876*0.1524 ≈ 198 (MSB << 6)
        // Cb_norm = -0.1524 / 1.8814 = -0.0810 -> 10-bit Cb = 512 - 896*0.0810 ≈ 439 (MSB << 6)
        // Cr_norm = (0.58 - 0.1524) / 1.4746 = +0.2900 -> 10-bit Cr = 512 + 896*0.2900 ≈ 772 (MSB << 6)
        let y16: u16 = 198 << 6;
        let u16_val: u16 = 439 << 6;
        let v16_val: u16 = 772 << 6;
        let mut y_bytes = Vec::with_capacity((w * h * 2) as usize);
        for _ in 0..(w * h) {
            y_bytes.extend_from_slice(&y16.to_le_bytes());
        }
        let mut uv_bytes = Vec::with_capacity(((w / 2) * (h / 2) * 4) as usize);
        for _ in 0..((w / 2) * (h / 2)) {
            uv_bytes.extend_from_slice(&u16_val.to_le_bytes());
            uv_bytes.extend_from_slice(&v16_val.to_le_bytes());
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex_y,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &y_bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 2),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex_uv,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &uv_bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 2),
                rows_per_image: Some(h / 2),
            },
            wgpu::Extent3d {
                width: w / 2,
                height: h / 2,
                depth_or_array_layers: 1,
            },
        );

        let data = render_and_readback_64x64(
            &device,
            &queue,
            &tex_y,
            &tex_uv,
            &dummy_v,
            ColorUniform {
                matrix_kind: ColorMatrix::Bt2020 as u32,
                full_range: 0,
                transfer_fn: TransferFn::Hdr10Pq as u32,
                pixel_layout: PixelLayout::P010 as u32,
                rotation_quarter_turns: 0,
                _pad0: 0,
                _pad1: 0,
                _pad2: 0,
            },
            wgpu::FilterMode::Linear,
        );
        let px = &data[(32 * 256 + 32 * 4)..(32 * 256 + 32 * 4 + 4)];
        assert!(
            px[0] > 190 && px[1] < 40 && px[2] < 40 && px[3] == 255,
            "expected vivid ACES-tonemapped HDR10 RED, got {:?}",
            px
        );
    }

    #[test]
    fn wgsl_yuv444p_preserves_crisp_1px_alternating_red_and_blue_columns() {
        let _gpu_guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some((device, queue)) = create_test_device(false) else {
            return;
        };
        let (w, h) = (64u32, 64u32);
        let mk_r8 = || {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let tex_y = mk_r8();
        let tex_u = mk_r8();
        let tex_v = mk_r8();

        // Alternating 1px columns: even X = BT.709 Limited RED (Y=63, U=102, V=240),
        // odd X = BT.709 Limited BLUE (Y=32, U=240, V=118). Zero 4:2:0 chroma blur!
        let mut y_bytes = vec![0u8; (w * h) as usize];
        let mut u_bytes = vec![0u8; (w * h) as usize];
        let mut v_bytes = vec![0u8; (w * h) as usize];
        for row in 0..h as usize {
            for col in 0..w as usize {
                let idx = row * w as usize + col;
                if col % 2 == 0 {
                    y_bytes[idx] = 63;
                    u_bytes[idx] = 102;
                    v_bytes[idx] = 240;
                } else {
                    y_bytes[idx] = 32;
                    u_bytes[idx] = 240;
                    v_bytes[idx] = 118;
                }
            }
        }
        for (tex, bytes) in [(&tex_y, &y_bytes), (&tex_u, &u_bytes), (&tex_v, &v_bytes)] {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        }

        let data = render_and_readback_64x64(
            &device,
            &queue,
            &tex_y,
            &tex_u,
            &tex_v,
            ColorUniform {
                matrix_kind: ColorMatrix::Bt709 as u32,
                full_range: 0,
                transfer_fn: TransferFn::SdrBt709 as u32,
                pixel_layout: PixelLayout::Yuv444p as u32,
                rotation_quarter_turns: 0,
                _pad0: 0,
                _pad1: 0,
                _pad2: 0,
            },
            wgpu::FilterMode::Nearest,
        );
        let even_px = &data[(32 * 256 + 32 * 4)..(32 * 256 + 32 * 4 + 4)];
        let odd_px = &data[(32 * 256 + 33 * 4)..(32 * 256 + 33 * 4 + 4)];
        assert!(
            even_px[0] > 235 && even_px[2] < 20,
            "even 1px column must stay crisp RED, got {:?}",
            even_px
        );
        assert!(
            odd_px[2] > 235 && odd_px[0] < 20,
            "odd 1px column must stay crisp BLUE (zero chroma bleed!), got {:?}",
            odd_px
        );
    }

    #[test]
    fn viewport_rect_preserves_portrait_aspect_in_native1to1_and_rotation() {
        // Portrait Android frame (1080x2400) inside landscape 1280x720 desktop window in Native1To1
        let (x, y, w, h) = compute_viewport_rect(1280, 720, 1080, 2400, ScaleMode::Native1To1, 0);
        assert!(
            (h - 720.0).abs() < 1.0,
            "portrait frame must fit window height, got h={h}"
        );
        assert!(
            (w - 324.0).abs() < 1.0,
            "portrait frame must preserve 9:20 aspect in Native1To1, got w={w}"
        );
        assert!(x > 0.0 && y.abs() < 1.0);

        // Rotating the 1080x2400 portrait frame by 90 degrees (quarter_turns=1) makes it 2400x1080 landscape
        let (_, _, rw, rh) = compute_viewport_rect(1280, 720, 1080, 2400, ScaleMode::AspectFit, 1);
        assert!(
            rw > rh && (rw / rh - (2400.0 / 1080.0)).abs() < 0.02,
            "rotated aspect should be 2400:1080, got {rw}x{rh}"
        );
    }

    #[test]
    fn unrotate_norm_point_inverts_all_quarter_turns() {
        let (x0, y0) = unrotate_norm_point(0.2, 0.7, 0);
        assert!((x0 - 0.2).abs() < 1e-5 && (y0 - 0.7).abs() < 1e-5);

        let (x1, y1) = unrotate_norm_point(0.2, 0.7, 1);
        assert!((x1 - 0.7).abs() < 1e-5 && (y1 - 0.8).abs() < 1e-5);

        let (x2, y2) = unrotate_norm_point(0.2, 0.7, 2);
        assert!((x2 - 0.8).abs() < 1e-5 && (y2 - 0.3).abs() < 1e-5);

        let (x3, y3) = unrotate_norm_point(0.2, 0.7, 3);
        assert!((x3 - 0.3).abs() < 1e-5 && (y3 - 0.2).abs() < 1e-5);
    }
}
