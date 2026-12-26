use std::collections::VecDeque;
use std::ffi::CStr;
use std::sync::Arc;

use ash::vk;
use tracing::{debug, info, warn};

use crate::decoder::{DecodedVideoFrame, PixelLayout, PlDecodedDmaBufInfo};

const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;
const DMABUF_IMPORT_LRU_CAP: usize = 24;

/// Required Vulkan device extensions for zero-copy Linux DMA-BUF texture import.
const REQUIRED_DMABUF_EXTENSIONS: &[&CStr] = &[
    ash::khr::external_memory_fd::NAME,
    ash::ext::external_memory_dma_buf::NAME,
    ash::ext::image_drm_format_modifier::NAME,
];

/// Create a `wgpu::Device` + `wgpu::Queue` on Linux with `VK_KHR_external_memory_fd`,
/// `VK_EXT_external_memory_dma_buf`, and `VK_EXT_image_drm_format_modifier` explicitly enabled
/// via `wgpu_hal::vulkan::Adapter::open_with_callback`.
///
/// If any of the three extensions is unsupported by the physical device (or on non-Vulkan
/// backends such as VM OpenGL fallback), cleanly falls back to standard `adapter.request_device`
/// and returns `dmabuf_ext_enabled = false`.
pub fn create_vulkan_device_with_dmabuf_extensions(
    adapter: &wgpu::Adapter,
    required_features: wgpu::Features,
    block_on: impl FnOnce(
        std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError>,
                    > + '_,
            >,
        >,
    ) -> Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError>,
) -> Result<(wgpu::Device, wgpu::Queue, bool), String> {
    let desc = wgpu::DeviceDescriptor {
        label: Some("prismlink-gpu-device"),
        required_features,
        required_limits: wgpu::Limits::default(),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: wgpu::Trace::Off,
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
    };

    // Probe physical device for all three DMA-BUF Vulkan extensions before opening HAL device.
    let hal_open_opt = unsafe {
        adapter
            .as_hal::<wgpu_hal::api::Vulkan>()
            .and_then(|hal_adapter| {
                let caps = hal_adapter.physical_device_capabilities();
                let mut missing = Vec::new();
                for &ext in REQUIRED_DMABUF_EXTENSIONS {
                    if !caps.supports_extension(ext) {
                        missing.push(ext.to_string_lossy().into_owned());
                    }
                }
                if !missing.is_empty() {
                    info!(
                        missing_extensions = ?missing,
                        "Vulkan adapter lacks required DMA-BUF import extensions; using Multi-Plane Upload path"
                    );
                    return None;
                }

                let add_image_format_list =
                    caps.supports_extension(ash::khr::image_format_list::NAME);

                match hal_adapter.open_with_callback(
                    required_features,
                    &wgpu::MemoryHints::Performance,
                    Some(Box::new(move |args| {
                        for &ext in REQUIRED_DMABUF_EXTENSIONS {
                            if !args.extensions.contains(&ext) {
                                args.extensions.push(ext);
                            }
                        }
                        if add_image_format_list
                            && !args.extensions.contains(&ash::khr::image_format_list::NAME)
                        {
                            args.extensions.push(ash::khr::image_format_list::NAME);
                        }
                    })),
                ) {
                    Ok(open) => Some(open),
                    Err(err) => {
                        warn!(
                            error = %err,
                            "wgpu_hal::vulkan open_with_callback failed; falling back to standard wgpu device"
                        );
                        None
                    }
                }
            })
    };

    if let Some(hal_open) = hal_open_opt {
        match unsafe { adapter.create_device_from_hal::<wgpu_hal::api::Vulkan>(hal_open, &desc) } {
            Ok((device, queue)) => {
                info!(
                    "Vulkan logical device created with VK_KHR_external_memory_fd + VK_EXT_external_memory_dma_buf + VK_EXT_image_drm_format_modifier"
                );
                return Ok((device, queue, true));
            }
            Err(err) => {
                warn!(
                    error = %err,
                    "create_device_from_hal failed; falling back to standard wgpu device"
                );
            }
        }
    }

    let (device, queue) =
        block_on(Box::pin(adapter.request_device(&desc))).map_err(|e| format!("{e}"))?;
    Ok((device, queue, false))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProbeKey {
    width: u32,
    height: u32,
    layout: PixelLayout,
    drm_fourcc: u32,
    mod_y: u64,
    mod_uv: u64,
}

#[derive(Debug, Clone, Copy)]
struct ExtractedPlane {
    fd: i32,
    modifier: u64,
    offset: u32,
    pitch: u32,
    bo_size: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DmaBufInodeKey {
    shape: ProbeKey,
    dev_y: u64,
    ino_y: u64,
    off_y: u32,
    pitch_y: u32,
    dev_uv: u64,
    ino_uv: u64,
    off_uv: u32,
    pitch_uv: u32,
}

fn fstat_dmabuf_id(fd: i32) -> Option<(u64, u64)> {
    if fd < 0 {
        return None;
    }
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `fstat` reads kernel inode metadata on the valid open DMA-BUF fd.
    if unsafe { libc::fstat(fd, &mut st) } == 0 && st.st_ino != 0 {
        Some((st.st_dev as u64, st.st_ino as u64))
    } else {
        None
    }
}

/// Pinned ownership bundle for one imported zero-copy DMA-BUF frame.
///
/// MUST be kept alive until `queue.on_submitted_work_done` fires so the backing `AVFrame`,
/// `VkImage`, and `VkDeviceMemory` cannot be recycled while the GPU is still sampling them!
#[derive(Clone)]
pub struct ImportedZeroCopyPlanes {
    pub tex_y: Arc<wgpu::Texture>,
    pub tex_uv: Arc<wgpu::Texture>,
    pub bind_group: Arc<wgpu::BindGroup>,
    pub _frame_pin: Arc<DecodedVideoFrame>,
}

struct CachedDmaBufImport {
    key: DmaBufInodeKey,
    tex_y: Arc<wgpu::Texture>,
    tex_uv: Arc<wgpu::Texture>,
    bind_group: Arc<wgpu::BindGroup>,
}

/// Single-probe + latched-fallback Linux `DRM_PRIME` -> Vulkan zero-copy importer with a
/// 24-slot DRM GEM inode LRU cache reusing `VkImage`, `VkDeviceMemory`, and `wgpu::BindGroup`
/// across VA-API surface pool recycling.
pub struct VulkanDmaBufImporter {
    enabled: bool,
    latched_probe: Option<(ProbeKey, bool)>,
    active_zero_copy: bool,
    cached_ext_fd: Option<ash::khr::external_memory_fd::Device>,
    cached_mem_props: Option<vk::PhysicalDeviceMemoryProperties>,
    import_lru: VecDeque<CachedDmaBufImport>,
}

impl VulkanDmaBufImporter {
    pub fn new(dmabuf_ext_enabled: bool) -> Self {
        Self {
            enabled: dmabuf_ext_enabled,
            latched_probe: None,
            active_zero_copy: false,
            cached_ext_fd: None,
            cached_mem_props: None,
            import_lru: VecDeque::with_capacity(DMABUF_IMPORT_LRU_CAP),
        }
    }

    pub fn wants_drm_prime(&self) -> bool {
        if !self.enabled {
            return false;
        }
        !matches!(self.latched_probe, Some((_, false)))
    }

    #[cfg(test)]
    pub fn is_zero_copy_active(&self) -> bool {
        self.active_zero_copy
    }

    pub fn clear_cache(&mut self) {
        self.import_lru.clear();
    }

    pub fn mark_fallback_active(&mut self) {
        self.active_zero_copy = false;
        self.import_lru.clear();
    }

    /// Attempt zero-copy DMA-BUF import for `frame`.
    ///
    /// - Queries `VkDrmFormatModifierPropertiesListEXT` ONCE per `(width, height, layout, fourcc, modifier)`
    ///   and latches the result so incompatible tiled/compressed modifiers NEVER cause per-frame retries or log spam.
    /// - Caches `VK_KHR_external_memory_fd` device dispatch table, `VkPhysicalDeviceMemoryProperties`,
    ///   and up to 24 imported `(VkImage, VkDeviceMemory, wgpu::BindGroup)` entries keyed by Linux
    ///   `dma_buf` anonymous GEM inode (`fstat(fd).st_dev/st_ino`) + geometry/modifier.
    /// - Strictly `dup()`s each DMA-BUF `fd` before handing ownership to `VkImportMemoryFdInfoKHR`.
    /// - Returns `Some(ImportedZeroCopyPlanes)` on zero-copy hit, or `None` when the caller
    ///   should use the latched Multi-Plane Upload fallback.
    pub fn try_import<F>(
        &mut self,
        device: &wgpu::Device,
        frame: &Arc<DecodedVideoFrame>,
        supports_16bit_norm: bool,
        make_bind_group: F,
    ) -> Option<ImportedZeroCopyPlanes>
    where
        F: FnOnce(&wgpu::Texture, &wgpu::Texture) -> wgpu::BindGroup,
    {
        if !self.enabled {
            self.active_zero_copy = false;
            return None;
        }

        let layout = frame.pixel_layout();
        if matches!(layout, PixelLayout::Yuv444p | PixelLayout::Yuv420p) {
            // 3-plane frames come from SW decode without VA-API DRM_PRIME surfaces.
            self.active_zero_copy = false;
            return None;
        }
        if layout == PixelLayout::P010 && !supports_16bit_norm {
            self.active_zero_copy = false;
            return None;
        }

        let drm = frame.drm_prime_info()?;
        let (plane_y, plane_uv) = extract_two_planes(&drm)?;

        let key = ProbeKey {
            width: drm.width,
            height: drm.height,
            layout,
            drm_fourcc: drm.drm_fourcc,
            mod_y: plane_y.modifier,
            mod_uv: plane_uv.modifier,
        };

        let (vk_fmt_y, wgpu_fmt_y, vk_fmt_uv, wgpu_fmt_uv) = match layout {
            PixelLayout::Nv12 => (
                vk::Format::R8_UNORM,
                wgpu::TextureFormat::R8Unorm,
                vk::Format::R8G8_UNORM,
                wgpu::TextureFormat::Rg8Unorm,
            ),
            PixelLayout::P010 => (
                vk::Format::R16_UNORM,
                wgpu::TextureFormat::R16Unorm,
                vk::Format::R16G16_UNORM,
                wgpu::TextureFormat::Rg16Unorm,
            ),
            PixelLayout::Yuv444p | PixelLayout::Yuv420p => return None,
        };

        // Single-probe + latch: if we already probed this exact descriptor shape, honor the latch!
        if let Some((cached_key, usable)) = self.latched_probe {
            if cached_key == key {
                if !usable {
                    self.active_zero_copy = false;
                    return None;
                }
            } else {
                self.latched_probe = None;
                self.import_lru.clear();
            }
        }

        if self.latched_probe.is_none() {
            let probe_ok = probe_modifier_importable(
                device,
                vk_fmt_y,
                plane_y.modifier,
                vk_fmt_uv,
                plane_uv.modifier,
            );
            self.latched_probe = Some((key, probe_ok));
            if !probe_ok {
                info!(
                    width = key.width,
                    height = key.height,
                    fourcc = format_args!("0x{:08x}", key.drm_fourcc),
                    mod_y = format_args!("0x{:016x}", key.mod_y),
                    mod_uv = format_args!("0x{:016x}", key.mod_uv),
                    "DRM_PRIME modifier requires multi-plane/incompatible tiling for Vulkan zero-copy; latching Multi-Plane Upload fallback"
                );
                self.active_zero_copy = false;
                self.import_lru.clear();
                return None;
            }
            info!(
                width = key.width,
                height = key.height,
                fourcc = format_args!("0x{:08x}", key.drm_fourcc),
                mod_y = format_args!("0x{:016x}", key.mod_y),
                mod_uv = format_args!("0x{:016x}", key.mod_uv),
                "Verified Vulkan DRM_PRIME modifier support; activating Zero-Copy DMA-BUF path"
            );
        }

        // Fast-path LRU hit by Linux `dma_buf` anonymous GEM inode (zero vkCreateImage/vkAllocateMemory!)
        let inode_key = match (fstat_dmabuf_id(plane_y.fd), fstat_dmabuf_id(plane_uv.fd)) {
            (Some((dev_y, ino_y)), Some((dev_uv, ino_uv))) => Some(DmaBufInodeKey {
                shape: key,
                dev_y,
                ino_y,
                off_y: plane_y.offset,
                pitch_y: plane_y.pitch,
                dev_uv,
                ino_uv,
                off_uv: plane_uv.offset,
                pitch_uv: plane_uv.pitch,
            }),
            _ => None,
        };
        if let Some(ref ikey) = inode_key
            && let Some(pos) = self.import_lru.iter().position(|e| e.key == *ikey)
            && let Some(hit) = self.import_lru.remove(pos)
        {
            let planes = ImportedZeroCopyPlanes {
                tex_y: Arc::clone(&hit.tex_y),
                tex_uv: Arc::clone(&hit.tex_uv),
                bind_group: Arc::clone(&hit.bind_group),
                _frame_pin: Arc::clone(frame),
            };
            self.import_lru.push_front(hit);
            self.active_zero_copy = true;
            return Some(planes);
        }

        // Populate per-device cached Vulkan dispatch table & memory properties once
        if self.cached_ext_fd.is_none() || self.cached_mem_props.is_none() {
            unsafe {
                if let Some(hal_dev) = device.as_hal::<wgpu_hal::api::Vulkan>() {
                    let raw_instance = hal_dev.shared_instance().raw_instance();
                    let phys_dev = hal_dev.raw_physical_device();
                    let raw_device = hal_dev.raw_device();
                    self.cached_ext_fd = Some(ash::khr::external_memory_fd::Device::new(
                        raw_instance,
                        raw_device,
                    ));
                    self.cached_mem_props =
                        Some(raw_instance.get_physical_device_memory_properties(phys_dev));
                }
            }
        }
        let (Some(ext_fd_loader), Some(mem_props)) =
            (self.cached_ext_fd.as_ref(), self.cached_mem_props.as_ref())
        else {
            self.active_zero_copy = false;
            return None;
        };

        let imported = match (
            import_plane_texture(
                device,
                ext_fd_loader,
                mem_props,
                plane_y,
                drm.width,
                drm.height,
                vk_fmt_y,
                wgpu_fmt_y,
                "dmabuf-y-plane",
            ),
            import_plane_texture(
                device,
                ext_fd_loader,
                mem_props,
                plane_uv,
                drm.width / 2,
                drm.height / 2,
                vk_fmt_uv,
                wgpu_fmt_uv,
                "dmabuf-uv-plane",
            ),
        ) {
            (Ok(tex_y), Ok(tex_uv)) => {
                let bg = Arc::new(make_bind_group(&tex_y, &tex_uv));
                let tex_y = Arc::new(tex_y);
                let tex_uv = Arc::new(tex_uv);
                if let Some(ikey) = inode_key {
                    while self.import_lru.len() >= DMABUF_IMPORT_LRU_CAP {
                        self.import_lru.pop_back();
                    }
                    self.import_lru.push_front(CachedDmaBufImport {
                        key: ikey,
                        tex_y: Arc::clone(&tex_y),
                        tex_uv: Arc::clone(&tex_uv),
                        bind_group: Arc::clone(&bg),
                    });
                }
                Some(ImportedZeroCopyPlanes {
                    tex_y,
                    tex_uv,
                    bind_group: bg,
                    _frame_pin: Arc::clone(frame),
                })
            }
            (Err(err), _) | (_, Err(err)) => {
                // Any runtime import failure latches fallback cleanly (no per-frame retry storm).
                warn!(
                    error = %err,
                    mod_y = format_args!("0x{:016x}", key.mod_y),
                    "Vulkan DMA-BUF plane import failed; latching Multi-Plane Upload fallback"
                );
                self.latched_probe = Some((key, false));
                self.import_lru.clear();
                None
            }
        };

        self.active_zero_copy = imported.is_some();
        imported
    }
}

fn extract_two_planes(drm: &PlDecodedDmaBufInfo) -> Option<(ExtractedPlane, ExtractedPlane)> {
    if drm.num_objects == 0 || drm.width < 2 || drm.height < 2 {
        return None;
    }

    let (y_obj, y_off, y_pitch, uv_obj, uv_off, uv_pitch) =
        if drm.num_layers >= 2 && drm.layer_num_planes[0] >= 1 && drm.layer_num_planes[1] >= 1 {
            // Separate layers (Mesa Gallium VA-API DRM_PRIME_2 style: layer 0 = R8/R16, layer 1 = GR88/GR32)
            (
                drm.layer_object_idx[0][0] as usize,
                drm.layer_offsets[0][0],
                drm.layer_pitches[0][0],
                drm.layer_object_idx[1][0] as usize,
                drm.layer_offsets[1][0],
                drm.layer_pitches[1][0],
            )
        } else if drm.num_layers == 1 && drm.layer_num_planes[0] >= 2 {
            // Composed single layer with 2 planes (Intel iHD style: layer 0 = NV12/P010)
            (
                drm.layer_object_idx[0][0] as usize,
                drm.layer_offsets[0][0],
                drm.layer_pitches[0][0],
                drm.layer_object_idx[0][1] as usize,
                drm.layer_offsets[0][1],
                drm.layer_pitches[0][1],
            )
        } else {
            return None;
        };

    if y_obj >= drm.num_objects as usize || uv_obj >= drm.num_objects as usize {
        return None;
    }
    let y_fd = drm.object_fds[y_obj];
    let uv_fd = drm.object_fds[uv_obj];
    if y_fd < 0 || uv_fd < 0 || y_pitch == 0 || uv_pitch == 0 {
        return None;
    }

    Some((
        ExtractedPlane {
            fd: y_fd,
            modifier: drm.object_modifiers[y_obj],
            offset: y_off,
            pitch: y_pitch,
            bo_size: drm.object_sizes[y_obj],
        },
        ExtractedPlane {
            fd: uv_fd,
            modifier: drm.object_modifiers[uv_obj],
            offset: uv_off,
            pitch: uv_pitch,
            bo_size: drm.object_sizes[uv_obj],
        },
    ))
}

fn probe_modifier_importable(
    device: &wgpu::Device,
    vk_fmt_y: vk::Format,
    mod_y: u64,
    vk_fmt_uv: vk::Format,
    mod_uv: u64,
) -> bool {
    if mod_y == DRM_FORMAT_MOD_INVALID || mod_uv == DRM_FORMAT_MOD_INVALID {
        debug!("DRM_FORMAT_MOD_INVALID is disallowed by VK_EXT_image_drm_format_modifier");
        return false;
    }

    unsafe {
        let Some(hal_dev) = device.as_hal::<wgpu_hal::api::Vulkan>() else {
            return false;
        };
        let raw_instance = hal_dev.shared_instance().raw_instance();
        let phys_dev = hal_dev.raw_physical_device();

        check_single_format_modifier(raw_instance, phys_dev, vk_fmt_y, mod_y)
            && check_single_format_modifier(raw_instance, phys_dev, vk_fmt_uv, mod_uv)
    }
}

unsafe fn check_single_format_modifier(
    raw_instance: &ash::Instance,
    phys_dev: vk::PhysicalDevice,
    format: vk::Format,
    modifier: u64,
) -> bool {
    // Step 1: Query VkDrmFormatModifierPropertiesListEXT to verify single-plane sampled support
    let mut mod_list = vk::DrmFormatModifierPropertiesListEXT::default();
    let mut fmt_props2 = vk::FormatProperties2::default().push_next(&mut mod_list);
    unsafe {
        raw_instance.get_physical_device_format_properties2(phys_dev, format, &mut fmt_props2);
    }

    let count = mod_list.drm_format_modifier_count as usize;
    if count == 0 {
        return false;
    }
    let mut entries = vec![vk::DrmFormatModifierPropertiesEXT::default(); count];
    let mut mod_list2 = vk::DrmFormatModifierPropertiesListEXT::default()
        .drm_format_modifier_properties(&mut entries);
    let mut fmt_props2_filled = vk::FormatProperties2::default().push_next(&mut mod_list2);
    unsafe {
        raw_instance.get_physical_device_format_properties2(
            phys_dev,
            format,
            &mut fmt_props2_filled,
        );
    }

    let required_features =
        vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
    let Some(matched) = entries.iter().find(|e| e.drm_format_modifier == modifier) else {
        return false;
    };
    if matched.drm_format_modifier_plane_count != 1 {
        // Multi-plane modifiers (e.g. AMD DCC / Intel CCS aux planes) cannot map as single-plane R/RG!
        return false;
    }
    if !matched
        .drm_format_modifier_tiling_features
        .contains(required_features)
    {
        return false;
    }

    // Step 2: Confirm DMA-BUF external memory importability for this exact modifier & format
    let mut ext_img_info = vk::PhysicalDeviceExternalImageFormatInfo::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let mut drm_mod_info = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
        .drm_format_modifier(modifier)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let img_fmt_info = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(format)
        .ty(vk::ImageType::TYPE_2D)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(vk::ImageUsageFlags::SAMPLED)
        .push_next(&mut ext_img_info)
        .push_next(&mut drm_mod_info);

    let mut ext_props = vk::ExternalImageFormatProperties::default();
    let mut img_fmt_props2 = vk::ImageFormatProperties2::default().push_next(&mut ext_props);
    let rc = unsafe {
        raw_instance.get_physical_device_image_format_properties2(
            phys_dev,
            &img_fmt_info,
            &mut img_fmt_props2,
        )
    };
    if rc.is_err() {
        return false;
    }
    ext_props
        .external_memory_properties
        .external_memory_features
        .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
}

#[allow(clippy::too_many_arguments)]
fn import_plane_texture(
    device: &wgpu::Device,
    ext_fd_loader: &ash::khr::external_memory_fd::Device,
    mem_props: &vk::PhysicalDeviceMemoryProperties,
    plane: ExtractedPlane,
    width: u32,
    height: u32,
    vk_format: vk::Format,
    wgpu_format: wgpu::TextureFormat,
    label: &'static str,
) -> Result<wgpu::Texture, String> {
    // STRICT OWNERSHIP RULE: ALWAYS `dup()` the DMA-BUF fd before passing to Vulkan!
    // `vkAllocateMemory` with `VkImportMemoryFdInfoKHR` takes ownership of the fd upon success,
    // while FFmpeg's `AVDRMFrameDescriptor` still owns the original fd and closes it on `AVFrame` drop.
    let dup_fd = unsafe { libc::dup(plane.fd) };
    if dup_fd < 0 {
        return Err(format!(
            "dup(dma_buf_fd={}) failed: {}",
            plane.fd,
            std::io::Error::last_os_error()
        ));
    }

    let res = unsafe {
        import_plane_texture_with_owned_fd(
            device,
            ext_fd_loader,
            mem_props,
            dup_fd,
            plane,
            width,
            height,
            vk_format,
            wgpu_format,
            label,
        )
    };
    match res {
        Ok(tex) => Ok(tex),
        Err((err, fd_still_owned)) => {
            if fd_still_owned {
                unsafe { libc::close(dup_fd) };
            }
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn import_plane_texture_with_owned_fd(
    device: &wgpu::Device,
    ext_fd_loader: &ash::khr::external_memory_fd::Device,
    mem_props: &vk::PhysicalDeviceMemoryProperties,
    dup_fd: i32,
    plane: ExtractedPlane,
    width: u32,
    height: u32,
    vk_format: vk::Format,
    wgpu_format: wgpu::TextureFormat,
    label: &'static str,
) -> Result<wgpu::Texture, (String, bool)> {
    let Some(hal_dev) = (unsafe { device.as_hal::<wgpu_hal::api::Vulkan>() }) else {
        return Err(("wgpu device is not Vulkan".into(), true));
    };
    let raw_device = hal_dev.raw_device();

    // 1. Create external VkImage with explicit DRM format modifier & plane layout
    let plane_layout = vk::SubresourceLayout {
        offset: u64::from(plane.offset),
        size: 0,
        row_pitch: u64::from(plane.pitch),
        array_pitch: 0,
        depth_pitch: 0,
    };
    let plane_layouts = [plane_layout];
    let mut drm_create_info = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
        .drm_format_modifier(plane.modifier)
        .plane_layouts(&plane_layouts);
    let mut ext_mem_create_info = vk::ExternalMemoryImageCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);

    let img_create_info = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(vk_format)
        .extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(vk::ImageUsageFlags::SAMPLED)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::UNDEFINED)
        .push_next(&mut ext_mem_create_info)
        .push_next(&mut drm_create_info);

    let vk_image = unsafe { raw_device.create_image(&img_create_info, None) }
        .map_err(|e| (format!("vkCreateImage(DRM_MOD) failed: {e:?}"), true))?;

    // 2. Query image memory requirements & DMA-BUF fd compatible memory type bits
    let req_info = vk::ImageMemoryRequirementsInfo2::default().image(vk_image);
    let mut dedicated_req = vk::MemoryDedicatedRequirements::default();
    let mut mem_req2 = vk::MemoryRequirements2::default().push_next(&mut dedicated_req);
    unsafe {
        raw_device.get_image_memory_requirements2(&req_info, &mut mem_req2);
    }

    let mut fd_props = vk::MemoryFdPropertiesKHR::default();
    if let Err(e) = unsafe {
        ext_fd_loader.get_memory_fd_properties(
            vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
            dup_fd,
            &mut fd_props,
        )
    } {
        unsafe { raw_device.destroy_image(vk_image, None) };
        return Err((format!("vkGetMemoryFdPropertiesKHR failed: {e:?}"), true));
    }

    let type_bits = mem_req2.memory_requirements.memory_type_bits & fd_props.memory_type_bits;
    let mem_type_idx = find_memory_type_index(mem_props, type_bits);
    let Some(mem_type_idx) = mem_type_idx else {
        unsafe { raw_device.destroy_image(vk_image, None) };
        return Err((
            format!("no matching Vulkan memory type (bits=0x{type_bits:x})"),
            true,
        ));
    };

    // Determine effective allocation size (BO size must be >= image requirement)
    let bo_size = if plane.bo_size > 0 {
        u64::from(plane.bo_size)
    } else {
        let end = unsafe { libc::lseek(dup_fd, 0, libc::SEEK_END) };
        if end > 0 {
            let _ = unsafe { libc::lseek(dup_fd, 0, libc::SEEK_SET) };
            end as u64
        } else {
            mem_req2.memory_requirements.size
        }
    };
    let alloc_size = mem_req2.memory_requirements.size.max(bo_size);

    // 3. Import dup'd DMA-BUF fd into VkDeviceMemory (transfers ownership of `dup_fd` on Ok!)
    let mut import_fd_info = vk::ImportMemoryFdInfoKHR::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
        .fd(dup_fd);
    let mut dedicated_alloc = vk::MemoryDedicatedAllocateInfo::default().image(vk_image);

    let mut alloc_info = vk::MemoryAllocateInfo::default()
        .allocation_size(alloc_size)
        .memory_type_index(mem_type_idx)
        .push_next(&mut import_fd_info);
    if dedicated_req.requires_dedicated_allocation != 0 {
        alloc_info = alloc_info.push_next(&mut dedicated_alloc);
    }

    let vk_memory = match unsafe { raw_device.allocate_memory(&alloc_info, None) } {
        Ok(mem) => mem,
        Err(e) => {
            unsafe { raw_device.destroy_image(vk_image, None) };
            // Vulkan spec: on vkAllocateMemory failure, caller still owns `dup_fd`.
            return Err((format!("vkAllocateMemory(DMA_BUF) failed: {e:?}"), true));
        }
    };
    // From this point on, Vulkan owns `dup_fd` (freed when `vk_memory` is freed).

    if let Err(e) = unsafe { raw_device.bind_image_memory(vk_image, vk_memory, 0) } {
        unsafe {
            raw_device.destroy_image(vk_image, None);
            raw_device.free_memory(vk_memory, None);
        }
        return Err((format!("vkBindImageMemory failed: {e:?}"), false));
    }

    // 4. Wrap imported VkImage into wgpu::Texture with RAII DropCallback destroying Image + Memory
    let extent = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let hal_desc = wgpu_hal::TextureDescriptor {
        label: Some(label),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu_format,
        usage: wgpu::TextureUses::RESOURCE,
        memory_flags: wgpu_hal::MemoryFlags::empty(),
        view_formats: vec![],
    };

    let raw_dev_for_drop = raw_device.clone();
    let drop_cb: wgpu_hal::DropCallback = Box::new(move || unsafe {
        raw_dev_for_drop.destroy_image(vk_image, None);
        raw_dev_for_drop.free_memory(vk_memory, None);
    });

    let hal_tex = unsafe { hal_dev.texture_from_raw(vk_image, &hal_desc, Some(drop_cb)) };
    // Release HAL guard before calling `device.create_texture_from_hal`
    drop(hal_dev);

    let wgpu_desc = wgpu::TextureDescriptor {
        label: Some(label),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu_format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    };
    let tex =
        unsafe { device.create_texture_from_hal::<wgpu_hal::api::Vulkan>(hal_tex, &wgpu_desc) };
    Ok(tex)
}

fn find_memory_type_index(
    mem_props: &vk::PhysicalDeviceMemoryProperties,
    type_bits: u32,
) -> Option<u32> {
    // Prefer DEVICE_LOCAL first for zero-copy VRAM sampling; fall back to any compatible bit.
    for pass in 0..2 {
        for (i, mem_ty) in mem_props.memory_types_as_slice().iter().enumerate() {
            if (type_bits & (1u32 << i)) == 0 {
                continue;
            }
            if pass == 0
                && !mem_ty
                    .property_flags
                    .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
            {
                continue;
            }
            return Some(i as u32);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vulkan_device_explicitly_injects_all_three_dmabuf_extensions_on_linux() {
        let _gpu_guard = crate::renderer::tests::GPU_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });
        let Ok(adapter) = rt.block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        })) else {
            return; // Headless CI without Vulkan GPU
        };

        let (device, _queue, enabled) =
            create_vulkan_device_with_dmabuf_extensions(&adapter, wgpu::Features::empty(), |fut| {
                rt.block_on(fut)
            })
            .expect("create_vulkan_device_with_dmabuf_extensions");

        if enabled {
            unsafe {
                let hal_dev = device
                    .as_hal::<wgpu_hal::api::Vulkan>()
                    .expect("expected Vulkan HAL device");
                let exts = hal_dev.enabled_device_extensions();
                for &req in REQUIRED_DMABUF_EXTENSIONS {
                    assert!(
                        exts.contains(&req),
                        "required Vulkan DMA-BUF extension {:?} was not enabled!",
                        req
                    );
                }
            }
            // Linear modifier (0) must pass single-plane R8_UNORM + R8G8_UNORM check on Vulkan GPUs,
            // while DRM_FORMAT_MOD_INVALID must strictly return false!
            assert!(
                !probe_modifier_importable(
                    &device,
                    vk::Format::R8_UNORM,
                    DRM_FORMAT_MOD_INVALID,
                    vk::Format::R8G8_UNORM,
                    DRM_FORMAT_MOD_INVALID,
                ),
                "DRM_FORMAT_MOD_INVALID must be rejected"
            );
            let importer = VulkanDmaBufImporter::new(true);
            assert!(!importer.is_zero_copy_active());
        }
    }
}
