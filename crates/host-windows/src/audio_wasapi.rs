use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use prismlink_host_core::{AudioBackend, AudioStreamHandle, HostError, VirtualMicStatus};
use prismlink_media_common::{AudioCaptureConfig, AudioPcmFrame, VirtualMicConfig};
use tracing::{info, warn};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE, IAudioCaptureClient,
    IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PropVariantClear, PropVariantToStringAlloc,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::GUID;

const WAVE_FORMAT_EXTENSIBLE: u32 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

struct ComInitGuard(bool);

impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct WasapiHandle {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl WasapiHandle {
    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl AudioStreamHandle for WasapiHandle {
    fn stop(mut self: Box<Self>) {
        self.stop_inner();
    }
}

impl Drop for WasapiHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn linear_resample_interleaved(
    input: &[f32],
    channels: usize,
    src_hz: u32,
    dst_hz: u32,
) -> Vec<f32> {
    if input.is_empty() || channels == 0 || src_hz == dst_hz || src_hz == 0 {
        return input.to_vec();
    }
    let in_frames = input.len() / channels;
    if in_frames <= 1 {
        return input.to_vec();
    }
    let out_frames = (((in_frames as u64) * u64::from(dst_hz)) / u64::from(src_hz)).max(1) as usize;
    let mut out = Vec::with_capacity(out_frames * channels);
    let step = f64::from(src_hz) / f64::from(dst_hz);
    let max_idx = in_frames - 1;
    for oi in 0..out_frames {
        let pos = (oi as f64) * step;
        let idx0 = (pos.floor() as usize).min(max_idx);
        let idx1 = (idx0 + 1).min(max_idx);
        let frac = (pos - idx0 as f64) as f32;
        for ch in 0..channels {
            let a = input[idx0 * channels + ch];
            let b = input[idx1 * channels + ch];
            out.push(a + (b - a) * frac);
        }
    }
    out
}

fn adapt_pcm_channels(samples: &[f32], in_ch: usize, out_ch: usize) -> Vec<f32> {
    if in_ch == out_ch || in_ch == 0 || out_ch == 0 {
        return samples.to_vec();
    }
    let frames = samples.len() / in_ch;
    let mut out = Vec::with_capacity(frames * out_ch);
    if in_ch == 1 && out_ch >= 2 {
        for &s in &samples[..frames] {
            for _ in 0..out_ch {
                out.push(s);
            }
        }
    } else if in_ch >= 2 && out_ch == 1 {
        for f in 0..frames {
            let mut sum = 0.0f32;
            for c in 0..in_ch {
                sum += samples[f * in_ch + c];
            }
            out.push(sum / in_ch as f32);
        }
    } else {
        for f in 0..frames {
            for c in 0..out_ch {
                out.push(samples[f * in_ch + c.min(in_ch - 1)]);
            }
        }
    }
    out
}

/// Windows WASAPI Loopback system audio capture (`AUDCLNT_STREAMFLAGS_LOOPBACK`) +
/// WASAPI render injection into VB-CABLE / Steam Streaming Microphone virtual mic endpoints.
pub struct WindowsWasapiAudioBackend;

impl AudioBackend for WindowsWasapiAudioBackend {
    fn start_system_capture(
        &self,
        config: AudioCaptureConfig,
        pcm_tx: Sender<AudioPcmFrame>,
    ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let join = thread::Builder::new()
            .name("prismlink-wasapi-loopback".into())
            .spawn(move || unsafe {
                let _com = ComInitGuard(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok());
                let Ok(enumerator): Result<IMMDeviceEnumerator, _> =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                else {
                    warn!("WASAPI MMDeviceEnumerator creation failed");
                    return;
                };
                let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
                    warn!("WASAPI default render endpoint unavailable");
                    return;
                };
                let Ok(client): Result<IAudioClient, _> = device.Activate(CLSCTX_ALL, None) else {
                    warn!("WASAPI IAudioClient activation failed");
                    return;
                };
                let Ok(mix_ptr) = client.GetMixFormat() else {
                    warn!("WASAPI GetMixFormat failed");
                    return;
                };
                let mix = *mix_ptr;
                let channels = mix.nChannels.max(1);
                let src_sample_rate = mix.nSamplesPerSec.max(8_000);
                let bits = mix.wBitsPerSample;
                let is_float = mix.wFormatTag == 3
                    || (mix.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE && {
                        let ext = *mix_ptr.cast::<WAVEFORMATEXTENSIBLE>();
                        let sub_format = std::ptr::addr_of!(ext.SubFormat).read_unaligned();
                        sub_format == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
                    });
                let buf_duration_100ns: i64 = 200_000; // 20 ms
                let init_res = client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    buf_duration_100ns,
                    0,
                    mix_ptr,
                    None,
                );
                CoTaskMemFree(Some(mix_ptr.cast()));
                if let Err(e) = init_res {
                    warn!(error = %e, "WASAPI Loopback Initialize failed");
                    return;
                }
                let Ok(cap_client): Result<IAudioCaptureClient, _> = client.GetService() else {
                    warn!("WASAPI GetService(IAudioCaptureClient) failed");
                    return;
                };
                if let Err(e) = client.Start() {
                    warn!(error = %e, "WASAPI Loopback Start failed");
                    return;
                }
                info!(
                    channels,
                    src_sample_rate,
                    bits,
                    is_float,
                    requested_layout = ?config.layout,
                    "WASAPI Loopback system audio capture active"
                );
                let mut ts_48k: u32 = 0;
                while !stop_bg.load(Ordering::Acquire) {
                    let mut pkt_frames = cap_client.GetNextPacketSize().unwrap_or(0);
                    if pkt_frames == 0 {
                        thread::sleep(Duration::from_millis(3));
                        continue;
                    }
                    while pkt_frames > 0 && !stop_bg.load(Ordering::Acquire) {
                        let mut data_ptr: *mut u8 = std::ptr::null_mut();
                        let mut num_frames: u32 = 0;
                        let mut flags: u32 = 0;
                        if cap_client
                            .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                            .is_err()
                        {
                            break;
                        }
                        let ch_usize = usize::from(channels);
                        let total_samples = (num_frames as usize) * ch_usize;
                        let raw_samples: Vec<f32> = if (flags & 0x2) != 0 || data_ptr.is_null() {
                            vec![0.0f32; total_samples]
                        } else if is_float && bits == 32 {
                            std::slice::from_raw_parts(data_ptr.cast::<f32>(), total_samples)
                                .to_vec()
                        } else if !is_float && bits == 16 {
                            std::slice::from_raw_parts(data_ptr.cast::<i16>(), total_samples)
                                .iter()
                                .map(|&s| f32::from(s) / 32768.0)
                                .collect()
                        } else if !is_float && bits == 24 {
                            let bytes = std::slice::from_raw_parts(
                                data_ptr,
                                total_samples.saturating_mul(3),
                            );
                            bytes
                                .as_chunks::<3>()
                                .0
                                .iter()
                                .map(|c| {
                                    let raw = ((c[0] as i32) << 8)
                                        | ((c[1] as i32) << 16)
                                        | ((c[2] as i32) << 24);
                                    (raw >> 8) as f32 / 8_388_608.0
                                })
                                .collect()
                        } else if !is_float && bits == 32 {
                            std::slice::from_raw_parts(data_ptr.cast::<i32>(), total_samples)
                                .iter()
                                .map(|&s| (s as f64 / 2_147_483_648.0) as f32)
                                .collect()
                        } else {
                            vec![0.0f32; total_samples]
                        };
                        let _ = cap_client.ReleaseBuffer(num_frames);
                        let samples = if src_sample_rate != 48_000 {
                            linear_resample_interleaved(
                                &raw_samples,
                                ch_usize,
                                src_sample_rate,
                                48_000,
                            )
                        } else {
                            raw_samples
                        };
                        if !samples.is_empty() {
                            let frames_48k = (samples.len() / ch_usize) as u32;
                            let _ = pcm_tx.try_send(AudioPcmFrame {
                                timestamp_48k: ts_48k,
                                sample_rate_hz: 48_000,
                                channels,
                                samples,
                            });
                            ts_48k = ts_48k.wrapping_add(frames_48k);
                        }
                        pkt_frames = cap_client.GetNextPacketSize().unwrap_or(0);
                    }
                }
                let _ = client.Stop();
            })
            .map_err(HostError::Io)?;
        Ok(Box::new(WasapiHandle {
            stop,
            join: Some(join),
        }))
    }

    fn start_virtual_mic(
        &self,
        config: VirtualMicConfig,
        pcm_rx: Receiver<AudioPcmFrame>,
    ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let target_device = detect_windows_virtual_cable_endpoint().unwrap_or_else(|| {
            "CABLE Input (VB-Audio Virtual Cable) / Steam Streaming Microphone".to_owned()
        });
        let join = thread::Builder::new()
            .name("prismlink-wasapi-vmic".into())
            .spawn(move || unsafe {
                let _com = ComInitGuard(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok());
                let mut render_ctx: Option<(IAudioClient, IAudioRenderClient, u32)> = None;
                let mut matched_name = None;
                if let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(
                    &MMDeviceEnumerator,
                    None,
                    CLSCTX_ALL,
                ) && let Some((dev, friendly)) = find_virtual_cable_render_device(&enumerator)
                    && let Ok(client) = dev.Activate::<IAudioClient>(CLSCTX_ALL, None)
                {
                    matched_name = Some(friendly);
                    let fmt = WAVEFORMATEX {
                        wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
                        nChannels: config.channels.max(1),
                        nSamplesPerSec: config.sample_rate_hz.max(48_000),
                        nAvgBytesPerSec: config.sample_rate_hz.max(48_000)
                            * u32::from(config.channels.max(1))
                            * 4,
                        nBlockAlign: config.channels.max(1) * 4,
                        wBitsPerSample: 32,
                        cbSize: 0,
                    };
                    if client
                        .Initialize(
                            AUDCLNT_SHAREMODE_SHARED,
                            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                            400_000, // 40ms
                            0,
                            &fmt,
                            None,
                        )
                        .is_ok()
                        && let Ok(buf_frames) = client.GetBufferSize()
                        && let Ok(render) = client.GetService::<IAudioRenderClient>()
                        && client.Start().is_ok()
                    {
                        render_ctx = Some((client, render, buf_frames));
                    }
                }
                info!(
                    endpoint = %matched_name.as_deref().unwrap_or(&target_device),
                    active_wasapi_render = render_ctx.is_some(),
                    sample_rate = config.sample_rate_hz,
                    channels = config.channels,
                    "WASAPI virtual microphone render thread active"
                );
                let out_ch = usize::from(config.channels.max(1));
                while !stop_bg.load(Ordering::Acquire) {
                    let Ok(frame) = pcm_rx.recv_timeout(Duration::from_millis(20)) else {
                        continue;
                    };
                    if let Some((ref client, ref render, buf_frames)) = render_ctx {
                        let in_ch = usize::from(frame.channels.max(1));
                        let adapted = adapt_pcm_channels(&frame.samples, in_ch, out_ch);
                        let in_frames = (adapted.len() / out_ch) as u32;
                        if in_frames == 0 {
                            continue;
                        }
                        let padding = client.GetCurrentPadding().unwrap_or(0);
                        let avail = buf_frames.saturating_sub(padding);
                        let write_frames = in_frames.min(avail);
                        if write_frames > 0
                            && let Ok(ptr) = render.GetBuffer(write_frames)
                        {
                            let dst = std::slice::from_raw_parts_mut(
                                ptr.cast::<f32>(),
                                (write_frames as usize) * out_ch,
                            );
                            dst.copy_from_slice(&adapted[..(write_frames as usize) * out_ch]);
                            let _ = render.ReleaseBuffer(write_frames, 0);
                        }
                    }
                }
                if let Some((client, _, _)) = render_ctx {
                    let _ = client.Stop();
                }
            })
            .map_err(HostError::Io)?;
        Ok(Box::new(WasapiHandle {
            stop,
            join: Some(join),
        }))
    }

    fn check_virtual_mic_readiness(&self) -> VirtualMicStatus {
        if let Some(name) = detect_windows_virtual_cable_endpoint() {
            VirtualMicStatus::Ready { device_name: name }
        } else {
            VirtualMicStatus::MissingDriver {
                guidance: "Install VB-CABLE (vb-audio.com) or Steam Streaming Microphone for Windows virtual mic uplink (avoids WHQL kernel driver signing)".into(),
            }
        }
    }

    fn list_output_devices(&self) -> Vec<String> {
        list_wasapi_endpoints(true)
    }

    fn list_input_devices(&self) -> Vec<String> {
        list_wasapi_endpoints(false)
    }
}

unsafe fn endpoint_friendly_name(dev: &IMMDevice) -> Option<String> {
    let store: IPropertyStore = unsafe { dev.OpenPropertyStore(STGM_READ) }.ok()?;
    let mut pv: PROPVARIANT = unsafe { store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) }.ok()?;
    let name = unsafe { PropVariantToStringAlloc(&pv) }
        .ok()
        .and_then(|pwstr| {
            let s = unsafe { pwstr.to_string() }.ok();
            unsafe { CoTaskMemFree(Some(pwstr.0.cast())) };
            s
        });
    let _ = unsafe { PropVariantClear(&mut pv) };
    name
}

fn is_virtual_cable_friendly_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("cable input")
        || lower.contains("vb-audio")
        || lower.contains("steam streaming microphone")
}

unsafe fn find_virtual_cable_render_device(
    enumerator: &IMMDeviceEnumerator,
) -> Option<(IMMDevice, String)> {
    let collection = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }.ok()?;
    let count = unsafe { collection.GetCount() }.unwrap_or(0);
    for idx in 0..count {
        if let Ok(dev) = unsafe { collection.Item(idx) }
            && let Some(friendly) = unsafe { endpoint_friendly_name(&dev) }
            && is_virtual_cable_friendly_name(&friendly)
        {
            return Some((dev, friendly));
        }
    }
    None
}

fn list_wasapi_endpoints(render: bool) -> Vec<String> {
    let mut out = vec!["auto".to_owned()];
    unsafe {
        let _com = ComInitGuard(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok());
        if let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        {
            let flow = if render { eRender } else { eCapture };
            if let Ok(col) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) {
                let count = col.GetCount().unwrap_or(0);
                for idx in 0..count {
                    if let Ok(dev) = col.Item(idx)
                        && let Ok(id_pwstr) = dev.GetId()
                    {
                        if let Ok(s) = id_pwstr.to_string() {
                            out.push(s);
                        }
                        CoTaskMemFree(Some(id_pwstr.0.cast()));
                    }
                }
            }
        }
    }
    out
}

fn detect_windows_virtual_cable_endpoint() -> Option<String> {
    unsafe {
        let _com = ComInitGuard(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok());
        if let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            && let Some((_, friendly)) = find_virtual_cable_render_device(&enumerator)
        {
            return Some(friendly);
        }
    }
    if std::path::Path::new(r"C:\Windows\System32\drivers\vbaudio_cable64_win7.sys").exists()
        || std::path::Path::new(r"C:\Windows\System32\drivers\vbaudio_cable64_win10.sys").exists()
    {
        return Some("CABLE Input (VB-Audio Virtual Cable)".into());
    }
    if std::path::Path::new(r"C:\Windows\System32\drivers\SteamStreamingMicrophone.sys").exists() {
        return Some("Steam Streaming Microphone".into());
    }
    None
}
