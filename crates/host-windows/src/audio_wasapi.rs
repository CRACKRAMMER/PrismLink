use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::virtual_mic::{VoiceBuffer, supported_interface};

use crossbeam_channel::{Receiver, Sender};
use prismlink_host_core::{AudioBackend, AudioStreamHandle, HostError, VirtualMicStatus};
use prismlink_media_common::{AudioCaptureConfig, AudioPcmFrame, VirtualMicConfig};
use tracing::{info, warn};
use windows::Win32::Foundation::{CloseHandle, HANDLE, PROPERTYKEY};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE,
    IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PropVariantClear, PropVariantToStringAlloc,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::GUID;

const WAVE_FORMAT_EXTENSIBLE: u32 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

const PKEY_DEVICE_INTERFACE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x026e516e_b814_414b_83cd_856d6fef4822),
    pid: 2,
};

struct ComInitGuard(bool);

impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct EventHandleGuard(HANDLE);

impl Drop for EventHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { CloseHandle(self.0) };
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
                let mut ts_48k: u32 = 0;
                // Re-acquire default render endpoint if Windows switches output devices
                // (AUDCLNT_E_DEVICE_INVALIDATED) instead of silently dying.
                while !stop_bg.load(Ordering::Acquire) {
                    let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
                        warn!("WASAPI default render endpoint unavailable; retrying");
                        thread::sleep(Duration::from_millis(500));
                        continue;
                    };
                    let Ok(client): Result<IAudioClient, _> = device.Activate(CLSCTX_ALL, None)
                    else {
                        warn!("WASAPI IAudioClient activation failed; retrying");
                        thread::sleep(Duration::from_millis(500));
                        continue;
                    };
                    let Ok(mix_ptr) = client.GetMixFormat() else {
                        warn!("WASAPI GetMixFormat failed; retrying");
                        thread::sleep(Duration::from_millis(500));
                        continue;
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
                    // Prefer event-driven WASAPI loopback where supported; automatically fall back
                    // to standard loopback if the endpoint driver rejects EVENTCALLBACK+LOOPBACK.
                    let mut event_guard: Option<EventHandleGuard> = None;
                    let init_res = match CreateEventW(None, false, false, None) {
                        Ok(ev) => {
                            let guard = EventHandleGuard(ev);
                            match client.Initialize(
                                AUDCLNT_SHAREMODE_SHARED,
                                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                                buf_duration_100ns,
                                0,
                                mix_ptr,
                                None,
                            ) {
                                Ok(()) if client.SetEventHandle(guard.0).is_ok() => {
                                    event_guard = Some(guard);
                                    Ok(())
                                }
                                _ => {
                                    drop(guard);
                                    client.Initialize(
                                        AUDCLNT_SHAREMODE_SHARED,
                                        AUDCLNT_STREAMFLAGS_LOOPBACK,
                                        buf_duration_100ns,
                                        0,
                                        mix_ptr,
                                        None,
                                    )
                                }
                            }
                        }
                        Err(_) => client.Initialize(
                            AUDCLNT_SHAREMODE_SHARED,
                            AUDCLNT_STREAMFLAGS_LOOPBACK,
                            buf_duration_100ns,
                            0,
                            mix_ptr,
                            None,
                        ),
                    };
                    CoTaskMemFree(Some(mix_ptr.cast()));
                    if let Err(e) = init_res {
                        warn!(error = %e, "WASAPI Loopback Initialize failed; retrying");
                        thread::sleep(Duration::from_millis(500));
                        continue;
                    }
                    let Ok(cap_client): Result<IAudioCaptureClient, _> = client.GetService() else {
                        warn!("WASAPI GetService(IAudioCaptureClient) failed; retrying");
                        thread::sleep(Duration::from_millis(500));
                        continue;
                    };
                    if let Err(e) = client.Start() {
                        warn!(error = %e, "WASAPI Loopback Start failed; retrying");
                        thread::sleep(Duration::from_millis(500));
                        continue;
                    }
                    info!(
                        channels,
                        src_sample_rate,
                        bits,
                        is_float,
                        event_driven = event_guard.is_some(),
                        requested_layout = ?config.layout,
                        "WASAPI Loopback system audio capture active"
                    );
                    let mut resampler = if src_sample_rate != 48_000 {
                        Some(StatefulLinearResampler::new(
                            usize::from(channels),
                            src_sample_rate,
                            48_000,
                        ))
                    } else {
                        None
                    };
                    let mut device_invalidated = false;
                    while !stop_bg.load(Ordering::Acquire) {
                        let mut pkt_frames = match cap_client.GetNextPacketSize() {
                            Ok(n) => n,
                            Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                                warn!("WASAPI default output device changed; reconnecting loopback capture");
                                device_invalidated = true;
                                break;
                            }
                            Err(_) => 0,
                        };
                        if pkt_frames == 0 {
                            if let Some(ref ev) = event_guard {
                                let _ = WaitForSingleObject(ev.0, 20);
                            } else {
                                thread::sleep(Duration::from_millis(8));
                            }
                            continue;
                        }
                        while pkt_frames > 0 && !stop_bg.load(Ordering::Acquire) {
                            let mut data_ptr: *mut u8 = std::ptr::null_mut();
                            let mut num_frames: u32 = 0;
                            let mut flags: u32 = 0;
                            match cap_client.GetBuffer(
                                &mut data_ptr,
                                &mut num_frames,
                                &mut flags,
                                None,
                                None,
                            ) {
                                Ok(()) => {}
                                Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                                    device_invalidated = true;
                                    break;
                                }
                                Err(_) => break,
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
                            pkt_frames = match cap_client.GetNextPacketSize() {
                                Ok(n) => n,
                                Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                                    device_invalidated = true;
                                    break;
                                }
                                Err(_) => 0,
                            };
                        }
                        if device_invalidated {
                            break;
                        }
                    }
                    let _ = client.Stop();
                    if device_invalidated && !stop_bg.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(150));
                    } else {
                        break;
                    }
                }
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
        if config.sample_rate_hz != 48_000 || !matches!(config.channels, 1 | 2) {
            return Err(HostError::Audio(
                "WASAPI virtual mic expects 48 kHz mono or stereo".into(),
            ));
        }
        let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);
        let join = thread::Builder::new()
            .name("prismlink-wasapi-vmic".into())
            .spawn(move || {
                let _com =
                    ComInitGuard(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok());
                let stream = match start_render_device(&config) {
                    Ok(stream) => stream,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                let (client, render, capacity, name) = stream;
                info!(endpoint = %name, "WASAPI virtual microphone started");
                if ready_tx.send(Ok(())).is_ok()
                    && let Err(error) =
                        render_voice(&client, &render, capacity, &config, pcm_rx, &stop_bg)
                {
                    warn!(%error, "WASAPI virtual microphone stopped");
                }
                let _ = unsafe { client.Stop() };
            })
            .map_err(HostError::Io)?;
        let handle = WasapiHandle {
            stop,
            join: Some(join),
        };
        ready_rx.recv().map_err(|_| {
            HostError::Audio("WASAPI virtual mic thread exited during startup".into())
        })??;
        Ok(Box::new(handle))
    }

    fn check_virtual_mic_readiness(&self) -> VirtualMicStatus {
        if let Some(name) = detect_windows_virtual_cable_endpoint() {
            VirtualMicStatus::Ready { device_name: name }
        } else {
            VirtualMicStatus::MissingDriver {
                guidance: "Install or enable the VB-CABLE or Steam Streaming Microphone playback endpoint in Windows Sound settings.".into(),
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

fn start_render_device(
    config: &VirtualMicConfig,
) -> Result<(IAudioClient, IAudioRenderClient, u32, String), HostError> {
    let audio_error =
        |err: windows::core::Error| HostError::Audio(format!("WASAPI virtual mic: {err}"));
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(audio_error)?;
        let (device, name) = find_virtual_cable_render_device(&enumerator).ok_or_else(|| {
            HostError::Audio("No active virtual microphone render endpoint".into())
        })?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(audio_error)?;
        let fmt = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: config.channels,
            nSamplesPerSec: config.sample_rate_hz,
            nAvgBytesPerSec: config.sample_rate_hz * u32::from(config.channels) * 4,
            nBlockAlign: config.channels * 4,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                400_000,
                0,
                &fmt,
                None,
            )
            .map_err(audio_error)?;
        let capacity = client.GetBufferSize().map_err(audio_error)?;
        let render = client
            .GetService::<IAudioRenderClient>()
            .map_err(audio_error)?;
        client.Start().map_err(audio_error)?;
        Ok((client, render, capacity, name))
    }
}

fn render_voice(
    client: &IAudioClient,
    render: &IAudioRenderClient,
    capacity: u32,
    config: &VirtualMicConfig,
    pcm_rx: Receiver<AudioPcmFrame>,
    stop: &AtomicBool,
) -> windows::core::Result<()> {
    let channels = usize::from(config.channels);
    let mut pending = VoiceBuffer::new(config.sample_rate_hz, config.channels);
    while !stop.load(Ordering::Acquire) {
        match pcm_rx.recv_timeout(Duration::from_millis(5)) {
            Ok(first) => {
                for frame in std::iter::once(first).chain(pcm_rx.try_iter()) {
                    if frame.channels == config.channels {
                        pending.push(&frame.samples, Instant::now());
                    } else {
                        let adapted = adapt_pcm_channels(
                            &frame.samples,
                            usize::from(frame.channels.max(1)),
                            channels,
                        );
                        pending.push(&adapted, Instant::now());
                    }
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
        // Any device error must end this receiver so the shared mixer can recover.
        unsafe {
            let padding = client.GetCurrentPadding()?;
            let available = capacity.saturating_sub(padding);
            if available == 0 {
                continue;
            }
            let queued = pending.ready_frames(Instant::now());
            // Do not insert silence between packets already buffered by the audio engine.
            if queued == 0 && padding > 240 {
                continue;
            }
            let frames = available.min(if queued == 0 { 240 } else { queued });
            let ptr = render.GetBuffer(frames)?;
            let flags = if queued == 0 {
                AUDCLNT_BUFFERFLAGS_SILENT.0 as u32
            } else {
                let out =
                    std::slice::from_raw_parts_mut(ptr.cast::<f32>(), frames as usize * channels);
                pending.read(out);
                0
            };
            render.ReleaseBuffer(frames, flags)?;
        }
    }
    Ok(())
}

unsafe fn endpoint_property(dev: &IMMDevice, key: &PROPERTYKEY) -> Option<String> {
    let store: IPropertyStore = unsafe { dev.OpenPropertyStore(STGM_READ) }.ok()?;
    let mut pv: PROPVARIANT = unsafe { store.GetValue(key) }.ok()?;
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

unsafe fn find_virtual_cable_render_device(
    enumerator: &IMMDeviceEnumerator,
) -> Option<(IMMDevice, String)> {
    let collection = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }.ok()?;
    let count = unsafe { collection.GetCount() }.unwrap_or(0);
    for idx in 0..count {
        if let Ok(dev) = unsafe { collection.Item(idx) }
            && let Some(interface) =
                unsafe { endpoint_property(&dev, &PKEY_DEVICE_INTERFACE_FRIENDLY_NAME) }
            && supported_interface(&interface)
        {
            let label = unsafe { endpoint_property(&dev, &PKEY_DEVICE_FRIENDLY_NAME) }
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(interface);
            return Some((dev, label));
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
    None
}
