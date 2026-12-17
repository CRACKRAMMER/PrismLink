use std::collections::VecDeque;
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

struct StatefulLinearResampler {
    channels: usize,
    step: f64,
    phase: f64,
    prev_frame: Vec<f32>,
    has_prev: bool,
}

impl StatefulLinearResampler {
    fn new(channels: usize, src_hz: u32, dst_hz: u32) -> Self {
        let step = if src_hz > 0 && dst_hz > 0 {
            f64::from(src_hz) / f64::from(dst_hz)
        } else {
            1.0
        };
        Self {
            channels: channels.max(1),
            step,
            phase: 0.0,
            prev_frame: vec![0.0; channels.max(1)],
            has_prev: false,
        }
    }

    fn process(&mut self, input: &[f32]) -> Vec<f32> {
        let ch = self.channels;
        let in_frames = input.len() / ch;
        if in_frames == 0 {
            return Vec::new();
        }
        if !self.has_prev {
            self.prev_frame.copy_from_slice(&input[..ch]);
            self.has_prev = true;
        }
        let est_out = ((in_frames as f64) / self.step).ceil() as usize + 2;
        let mut out = Vec::with_capacity(est_out * ch);
        while self.phase < in_frames as f64 {
            let idx = self.phase.floor() as isize;
            let frac = (self.phase - idx as f64) as f32;
            for c in 0..ch {
                let a = if idx <= 0 {
                    self.prev_frame[c]
                } else {
                    input[((idx as usize) - 1) * ch + c]
                };
                let b = input[(idx.max(0) as usize).min(in_frames - 1) * ch + c];
                out.push(a + (b - a) * frac);
            }
            self.phase += self.step;
        }
        self.phase -= in_frames as f64;
        self.prev_frame
            .copy_from_slice(&input[(in_frames - 1) * ch..in_frames * ch]);
        out
    }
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
                let mut resampler = if src_sample_rate != 48_000 {
                    Some(StatefulLinearResampler::new(
                        usize::from(channels),
                        src_sample_rate,
                        48_000,
                    ))
                } else {
                    None
                };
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
                        let samples = if let Some(rs) = resampler.as_mut() {
                            rs.process(&raw_samples)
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
                let rate = config.sample_rate_hz.max(48_000) as usize;
                let target_samples = (rate * 30 / 1000) * out_ch;
                let high_water_samples = (rate * 80 / 1000) * out_ch;
                let mut pending_pcm: VecDeque<f32> =
                    VecDeque::with_capacity(high_water_samples * 2);
                let mut primed = false;
                while !stop_bg.load(Ordering::Acquire) {
                    // Wait briefly for incoming PCM, then drain all queued packets into our ring
                    // so we never truncate tail samples when WASAPI's buffer is momentarily full.
                    if let Ok(frame) = pcm_rx.recv_timeout(Duration::from_millis(5)) {
                        let in_ch = usize::from(frame.channels.max(1));
                        let adapted = adapt_pcm_channels(&frame.samples, in_ch, out_ch);
                        pending_pcm.extend(adapted);
                        while let Ok(extra) = pcm_rx.try_recv() {
                            let ech = usize::from(extra.channels.max(1));
                            pending_pcm.extend(adapt_pcm_channels(&extra.samples, ech, out_ch));
                        }
                        if pending_pcm.len() > high_water_samples {
                            let drop_samples =
                                (pending_pcm.len() - target_samples) / out_ch * out_ch;
                            pending_pcm.drain(..drop_samples);
                        }
                    }
                    if let Some((ref client, ref render, buf_frames)) = render_ctx {
                        let padding = client.GetCurrentPadding().unwrap_or(0);
                        let avail = buf_frames.saturating_sub(padding);
                        if avail == 0 {
                            continue;
                        }
                        if !primed {
                            if pending_pcm.len() >= target_samples {
                                primed = true;
                            } else {
                                // Feed clean silence while idle so WASAPI shared engine stays glitch-free
                                let sil_frames = avail.min(240);
                                if sil_frames > 0
                                    && let Ok(ptr) = render.GetBuffer(sil_frames)
                                {
                                    let dst = std::slice::from_raw_parts_mut(
                                        ptr.cast::<f32>(),
                                        (sil_frames as usize) * out_ch,
                                    );
                                    dst.fill(0.0);
                                    let _ = render.ReleaseBuffer(sil_frames, 0);
                                }
                                continue;
                            }
                        }
                        let queued_frames = (pending_pcm.len() / out_ch) as u32;
                        if queued_frames == 0 {
                            primed = false;
                            let sil_frames = avail.min(240);
                            if sil_frames > 0
                                && let Ok(ptr) = render.GetBuffer(sil_frames)
                            {
                                let dst = std::slice::from_raw_parts_mut(
                                    ptr.cast::<f32>(),
                                    (sil_frames as usize) * out_ch,
                                );
                                dst.fill(0.0);
                                let _ = render.ReleaseBuffer(sil_frames, 0);
                            }
                            continue;
                        }
                        let write_frames = queued_frames.min(avail);
                        if write_frames > 0
                            && let Ok(ptr) = render.GetBuffer(write_frames)
                        {
                            let count = (write_frames as usize) * out_ch;
                            let dst = std::slice::from_raw_parts_mut(ptr.cast::<f32>(), count);
                            for slot in dst {
                                *slot = pending_pcm.pop_front().unwrap_or(0.0);
                            }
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
