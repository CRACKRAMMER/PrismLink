use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bytes::Bytes;
use crossbeam_channel::RecvTimeoutError;
use prismlink_media_common::{
    AudioCaptureConfig, AudioPcmFrame, EncodedAudioPacket, EncodedPacket, OpusAudioEncoder,
    StreamVideoConfig, remix_interleaved_f32,
};
use tokio::sync::{broadcast, mpsc};
use tracing::{info, warn};

use crate::{
    AudioBackend, AudioStreamHandle, HostError, MediaThreadHandle, VideoPipelineFactory,
    WebRtcGatewayHook, spawn_video_media_thread_for_stream,
};

const IDR_JOIN_THROTTLE: Duration = Duration::from_millis(200);
const IDR_PLI_THROTTLE: Duration = Duration::from_millis(25);

#[derive(Debug, Clone)]
pub enum SharedStreamConfigEvent {
    Video {
        stream_id: u8,
        config: StreamVideoConfig,
    },
    Audio {
        config: AudioCaptureConfig,
    },
}

struct LatestFrameInner {
    queue: VecDeque<EncodedPacket>,
    closed: bool,
}

/// Bounded drop-oldest per-subscriber video queue (cap = 2 frames).
///
/// Guarantees a slow/DERP observer NEVER applies backpressure to the shared GPU encoder or a
/// fast LAN controller, while preferring to retain IDR keyframes over stale P-frames on overflow.
#[derive(Clone)]
pub struct LatestFrameQueue {
    inner: Arc<(Mutex<LatestFrameInner>, Condvar)>,
}

impl LatestFrameQueue {
    pub fn new() -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(LatestFrameInner {
                    queue: VecDeque::with_capacity(2),
                    closed: false,
                }),
                Condvar::new(),
            )),
        }
    }

    pub fn push(&self, pkt: EncodedPacket) -> bool {
        let (lock, cv) = &*self.inner;
        let mut st = lock.lock().unwrap();
        if st.closed {
            return false;
        }
        while st.queue.len() >= 2 {
            // Preserve a queued IDR when dropping stale P-frames for a slow observer.
            if st.queue[0].is_idr && !st.queue[1].is_idr && !pkt.is_idr {
                st.queue.pop_back();
            } else {
                st.queue.pop_front();
            }
        }
        st.queue.push_back(pkt);
        cv.notify_one();
        true
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<EncodedPacket, RecvTimeoutError> {
        let (lock, cv) = &*self.inner;
        let mut st = lock.lock().unwrap();
        if let Some(pkt) = st.queue.pop_front() {
            return Ok(pkt);
        }
        if st.closed {
            return Err(RecvTimeoutError::Disconnected);
        }
        let (mut st, _) = cv.wait_timeout(st, timeout).unwrap();
        if let Some(pkt) = st.queue.pop_front() {
            Ok(pkt)
        } else if st.closed {
            Err(RecvTimeoutError::Disconnected)
        } else {
            Err(RecvTimeoutError::Timeout)
        }
    }

    pub fn close(&self) {
        let (lock, cv) = &*self.inner;
        let mut st = lock.lock().unwrap();
        st.closed = true;
        st.queue.clear();
        cv.notify_all();
    }
}

impl Default for LatestFrameQueue {
    fn default() -> Self {
        Self::new()
    }
}

type VideoSubscriberMap = Arc<Mutex<HashMap<u64, LatestFrameQueue>>>;
type AudioSubscriberMap = Arc<Mutex<HashMap<u64, mpsc::Sender<EncodedAudioPacket>>>>;

struct SharedVideoRunner {
    media_handle: MediaThreadHandle,
    fanout_stop: Arc<AtomicBool>,
    fanout_join: Option<JoinHandle<()>>,
}

impl SharedVideoRunner {
    fn stop(mut self) {
        self.fanout_stop.store(true, Ordering::Release);
        let _ = self.media_handle.stop();
        if let Some(j) = self.fanout_join.take() {
            let _ = j.join();
        }
    }
}

struct SharedVideoStream {
    runner: Option<SharedVideoRunner>,
    current_config: StreamVideoConfig,
    subscribers: VideoSubscriberMap,
    last_join_idr_at: Option<Instant>,
    last_pli_at: Option<Instant>,
}

struct SharedAudioStream {
    capture_handle: Option<Box<dyn AudioStreamHandle>>,
    stop_flag: Arc<AtomicBool>,
    encoder_join: Option<JoinHandle<()>>,
    current_config: AudioCaptureConfig,
    subscribers: AudioSubscriberMap,
}

impl SharedAudioStream {
    fn stop(mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(h) = self.capture_handle.take() {
            h.stop();
        }
        if let Some(j) = self.encoder_join.take() {
            let _ = j.join();
        }
    }
}

/// Host-wide single-capture / single-encode media fan-out hub.
///
/// Shares one zero-copy `VideoPipeline` per `stream_id` (`0..=3`) and one `AudioBackend` +
/// Opus encoder across all simultaneous native sessions and the built-in `str0m` WebRTC gateway.
/// Each native subscriber receives O(1) `Bytes`-refcounted packets into its own bounded drop-oldest
/// queue feeding an independent `VideoPacerHandle` (per-client AES-128-GCM, LinkProfile MTU, RS-FEC).
pub struct SharedMediaHub {
    video_streams: Mutex<HashMap<u8, SharedVideoStream>>,
    audio_stream: Mutex<Option<SharedAudioStream>>,
    config_tx: broadcast::Sender<SharedStreamConfigEvent>,
}

impl SharedMediaHub {
    pub fn new() -> Self {
        let (config_tx, _) = broadcast::channel(32);
        Self {
            video_streams: Mutex::new(HashMap::new()),
            audio_stream: Mutex::new(None),
            config_tx,
        }
    }

    pub fn subscribe_config_events(&self) -> broadcast::Receiver<SharedStreamConfigEvent> {
        self.config_tx.subscribe()
    }

    pub fn current_video_config(&self, stream_id: u8) -> Option<StreamVideoConfig> {
        self.video_streams
            .lock()
            .unwrap()
            .get(&stream_id)
            .map(|s| s.current_config.clone())
    }

    pub fn current_audio_config(&self) -> Option<AudioCaptureConfig> {
        self.audio_stream
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.current_config.clone())
    }

    fn spawn_video_runner(
        stream_id: u8,
        factory: Arc<dyn VideoPipelineFactory>,
        config: StreamVideoConfig,
        subscribers: VideoSubscriberMap,
        webrtc: Arc<dyn WebRtcGatewayHook>,
    ) -> Result<SharedVideoRunner, HostError> {
        let (media_handle, pkt_rx) =
            spawn_video_media_thread_for_stream(factory, config, stream_id)?;
        let fanout_stop = Arc::new(AtomicBool::new(false));
        let stop_bg = fanout_stop.clone();
        let join = thread::Builder::new()
            .name(format!("prismlink-video-fanout-{stream_id}"))
            .spawn(move || {
                while !stop_bg.load(Ordering::Acquire) {
                    let pkt = match pkt_rx.recv_timeout(Duration::from_millis(25)) {
                        Ok(p) => p,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    };
                    if stream_id == 0 && webrtc.is_enabled() {
                        webrtc.publish_encoded_video(&pkt);
                    }
                    let queues: Vec<LatestFrameQueue> = {
                        let guard = subscribers.lock().unwrap();
                        guard.values().cloned().collect()
                    };
                    for q in queues {
                        // `EncodedPacket.payload` is `Bytes`, so `.clone()` is an O(1) refcount bump.
                        let _ = q.push(pkt.clone());
                    }
                }
            })
            .ok();
        Ok(SharedVideoRunner {
            media_handle,
            fanout_stop,
            fanout_join: join,
        })
    }

    /// Subscribe `session_id` to shared video `stream_id`.
    ///
    /// Starts the platform `VideoPipeline` when the first subscriber joins; subsequent subscribers
    /// attach with zero extra GPU capture/encode sessions and trigger one throttled IDR keyframe.
    pub fn subscribe_video(
        &self,
        session_id: u64,
        stream_id: u8,
        requested_config: StreamVideoConfig,
        factory: Arc<dyn VideoPipelineFactory>,
        webrtc: Arc<dyn WebRtcGatewayHook>,
    ) -> Result<(LatestFrameQueue, StreamVideoConfig, bool), HostError> {
        let queue = LatestFrameQueue::new();
        let mut streams = self.video_streams.lock().unwrap();
        if let Some(existing) = streams.get_mut(&stream_id) {
            if let Some(prev) = existing
                .subscribers
                .lock()
                .unwrap()
                .insert(session_id, queue.clone())
            {
                prev.close();
            }
            let should_idr = existing
                .last_join_idr_at
                .is_none_or(|t| t.elapsed() >= IDR_JOIN_THROTTLE);
            if should_idr && let Some(ref runner) = existing.runner {
                runner.media_handle.request_idr();
                existing.last_join_idr_at = Some(Instant::now());
            }
            let active_cfg = existing.current_config.clone();
            return Ok((queue, active_cfg, false));
        }

        let subscribers: VideoSubscriberMap = Arc::new(Mutex::new(HashMap::new()));
        subscribers
            .lock()
            .unwrap()
            .insert(session_id, queue.clone());
        let runner = Self::spawn_video_runner(
            stream_id,
            factory,
            requested_config.clone(),
            subscribers.clone(),
            webrtc.clone(),
        )?;
        if stream_id == 0 {
            webrtc.set_native_stream_active(true);
        }
        streams.insert(
            stream_id,
            SharedVideoStream {
                runner: Some(runner),
                current_config: requested_config.clone(),
                subscribers,
                last_join_idr_at: Some(Instant::now()),
                last_pli_at: None,
            },
        );
        let _ = self.config_tx.send(SharedStreamConfigEvent::Video {
            stream_id,
            config: requested_config.clone(),
        });
        Ok((queue, requested_config, true))
    }

    /// Reconfigure an active shared video stream (controller-only). If `override_factory` is
    /// provided (e.g. a newly created virtual display with its own PipeWire node), swaps the
    /// underlying runner cleanly while keeping all connected subscribers attached.
    pub fn reconfigure_video(
        &self,
        stream_id: u8,
        new_config: StreamVideoConfig,
        override_factory: Option<Arc<dyn VideoPipelineFactory>>,
        webrtc: Arc<dyn WebRtcGatewayHook>,
    ) -> Result<(), HostError> {
        let old_runner_to_stop = {
            let mut streams = self.video_streams.lock().unwrap();
            let Some(stream) = streams.get_mut(&stream_id) else {
                return Ok(());
            };
            stream.current_config = new_config.clone();
            if let Some(factory) = override_factory {
                let new_runner = Self::spawn_video_runner(
                    stream_id,
                    factory,
                    new_config.clone(),
                    stream.subscribers.clone(),
                    webrtc,
                )?;
                stream.runner.replace(new_runner)
            } else {
                if let Some(ref runner) = stream.runner {
                    runner.media_handle.reconfigure(new_config.clone());
                }
                None
            }
        };
        if let Some(old_runner) = old_runner_to_stop {
            old_runner.stop();
        }
        let _ = self.config_tx.send(SharedStreamConfigEvent::Video {
            stream_id,
            config: new_config,
        });
        Ok(())
    }

    /// Update live encoder target bitrate for `stream_id` (driven by controller ABR).
    pub fn update_video_bitrate(&self, stream_id: u8, bitrate_kbps: u32) {
        let streams = self.video_streams.lock().unwrap();
        if let Some(stream) = streams.get(&stream_id)
            && let Some(ref runner) = stream.runner
        {
            runner.media_handle.set_target_bitrate_kbps(bitrate_kbps);
        }
    }

    /// Request an IDR keyframe on `stream_id` in response to an explicit client PLI.
    pub fn request_video_idr(&self, stream_id: u8) {
        let mut streams = self.video_streams.lock().unwrap();
        if let Some(stream) = streams.get_mut(&stream_id) {
            let ok = stream
                .last_pli_at
                .is_none_or(|t| t.elapsed() >= IDR_PLI_THROTTLE);
            if ok && let Some(ref runner) = stream.runner {
                runner.media_handle.request_idr();
                stream.last_pli_at = Some(Instant::now());
            }
        }
    }

    /// Unsubscribe `session_id` from `stream_id`. Stops the shared `VideoPipeline` only when the
    /// last subscriber disconnects.
    pub fn unsubscribe_video(
        &self,
        session_id: u64,
        stream_id: u8,
        webrtc: &Arc<dyn WebRtcGatewayHook>,
    ) {
        let runner_to_stop = {
            let mut streams = self.video_streams.lock().unwrap();
            let mut remove_stream = false;
            if let Some(stream) = streams.get(&stream_id) {
                let mut subs = stream.subscribers.lock().unwrap();
                if let Some(q) = subs.remove(&session_id) {
                    q.close();
                }
                remove_stream = subs.is_empty();
            }
            if remove_stream {
                streams.remove(&stream_id).and_then(|mut s| s.runner.take())
            } else {
                None
            }
        };
        if let Some(runner) = runner_to_stop {
            runner.stop();
            if stream_id == 0 {
                webrtc.set_native_stream_active(false);
            }
        }
    }

    /// Unsubscribe `session_id` from every active video stream (`0..=3`).
    pub fn unsubscribe_all_video(&self, session_id: u64, webrtc: &Arc<dyn WebRtcGatewayHook>) {
        let active_ids: Vec<u8> = { self.video_streams.lock().unwrap().keys().copied().collect() };
        for sid in active_ids {
            self.unsubscribe_video(session_id, sid, webrtc);
        }
    }

    /// Subscribe `session_id` to the Host's single shared system loopback Opus audio stream.
    pub fn subscribe_audio(
        &self,
        session_id: u64,
        requested_cfg: AudioCaptureConfig,
        audio_backend: Arc<dyn AudioBackend>,
        webrtc: Arc<dyn WebRtcGatewayHook>,
    ) -> Option<(mpsc::Receiver<EncodedAudioPacket>, AudioCaptureConfig)> {
        let (tx, rx) = mpsc::channel::<EncodedAudioPacket>(12);
        let mut slot = self.audio_stream.lock().unwrap();
        if let Some(existing) = slot.as_ref() {
            existing.subscribers.lock().unwrap().insert(session_id, tx);
            return Some((rx, existing.current_config.clone()));
        }

        let (pcm_tx, pcm_rx) = crossbeam_channel::bounded::<AudioPcmFrame>(16);
        let capture_handle = match audio_backend.start_system_capture(requested_cfg.clone(), pcm_tx)
        {
            Ok(h) => h,
            Err(e) => {
                warn!(error = %e, ?requested_cfg.layout, "System audio capture unavailable; continuing video-only");
                return None;
            }
        };

        let subscribers: AudioSubscriberMap = Arc::new(Mutex::new(HashMap::new()));
        subscribers.lock().unwrap().insert(session_id, tx);
        let subs_bg = subscribers.clone();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = stop_flag.clone();
        let layout = requested_cfg.layout;
        let frame_ms = requested_cfg.frame_duration_ms.clamp(5, 20);
        let bitrate_kbps = requested_cfg.bitrate_kbps.clamp(64, 512);

        let encoder_join = thread::Builder::new()
            .name("prismlink-shared-opus-enc".into())
            .spawn(move || {
                let Ok(mut enc) = OpusAudioEncoder::for_layout(layout, bitrate_kbps, 5) else {
                    warn!(
                        ?layout,
                        "Failed to initialize shared Opus multistream encoder"
                    );
                    return;
                };
                let ch = usize::from(layout.channels());
                let spc = 48 * usize::from(frame_ms);
                let frame_floats = spc * ch;
                let mut accum: Vec<f32> = Vec::with_capacity(frame_floats * 2);
                let mut seq: u16 = 0;
                let mut ts_48k: u32 = 0;

                while !stop_bg.load(Ordering::Acquire) {
                    let pcm = match pcm_rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(p) => p,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    };
                    let src_ch = usize::from(pcm.channels);
                    if src_ch == 0 {
                        continue;
                    }
                    if src_ch == ch {
                        accum.extend_from_slice(&pcm.samples);
                    } else {
                        let remixed = remix_interleaved_f32(&pcm.samples, src_ch, ch);
                        accum.extend_from_slice(&remixed);
                    }
                    while accum.len() >= frame_floats {
                        let frame_slice = &accum[..frame_floats];
                        let peak = frame_slice.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
                        seq = seq.wrapping_add(1);
                        let pkt = if peak < 1e-6 {
                            EncodedAudioPacket {
                                seq,
                                timestamp_48k: ts_48k,
                                dtx_silence: true,
                                opus_payload: Bytes::new(),
                            }
                        } else if let Ok(opus_payload) = enc.encode_f32(frame_slice) {
                            EncodedAudioPacket {
                                seq,
                                timestamp_48k: ts_48k,
                                dtx_silence: false,
                                opus_payload,
                            }
                        } else {
                            accum.drain(..frame_floats);
                            ts_48k = ts_48k.wrapping_add(spc as u32);
                            continue;
                        };
                        accum.drain(..frame_floats);
                        ts_48k = ts_48k.wrapping_add(spc as u32);

                        if webrtc.is_enabled() && !pkt.dtx_silence {
                            webrtc.publish_encoded_audio(&pkt.opus_payload, pkt.timestamp_48k);
                        }
                        let mut guard = subs_bg.lock().unwrap();
                        guard.retain(|_, sub_tx| !sub_tx.is_closed());
                        for sub_tx in guard.values() {
                            let _ = sub_tx.try_send(pkt.clone());
                        }
                    }
                }
            })
            .ok();

        info!(
            ?layout,
            frame_ms, bitrate_kbps, "Started shared multi-channel Opus audio downlink hub"
        );
        *slot = Some(SharedAudioStream {
            capture_handle: Some(capture_handle),
            stop_flag,
            encoder_join,
            current_config: requested_cfg.clone(),
            subscribers,
        });
        let _ = self.config_tx.send(SharedStreamConfigEvent::Audio {
            config: requested_cfg.clone(),
        });
        Some((rx, requested_cfg))
    }

    /// Unsubscribe `session_id` from shared audio downlink. Stops system capture only when the
    /// last audio subscriber disconnects.
    pub fn unsubscribe_audio(&self, session_id: u64) {
        let to_stop = {
            let mut slot = self.audio_stream.lock().unwrap();
            let remove = if let Some(ref stream) = *slot {
                let mut subs = stream.subscribers.lock().unwrap();
                subs.remove(&session_id);
                subs.is_empty()
            } else {
                false
            };
            if remove { slot.take() } else { None }
        };
        if let Some(stream) = to_stop {
            stream.stop();
        }
    }
}

impl Default for SharedMediaHub {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use prismlink_media_common::{
        ChromaSubsampling, ColorSpace, DisplayInfo, EncoderCapability, VideoCodec,
    };

    use super::*;
    use crate::{DisabledWebRtcGateway, PipelineStep, VideoPipeline};

    struct CountingPipelineFactory {
        created: Arc<AtomicUsize>,
    }

    struct DummyPipeline {
        n: u32,
    }

    impl VideoPipeline for DummyPipeline {
        fn backend_name(&self) -> &'static str {
            "dummy-hub-test"
        }
        fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
            Ok(vec![])
        }
        fn reconfigure(&mut self, _cfg: StreamVideoConfig) -> Result<(), HostError> {
            Ok(())
        }
        fn step(&mut self, _timeout: Duration, force_idr: bool) -> Result<PipelineStep, HostError> {
            self.n += 1;
            thread::sleep(Duration::from_millis(2));
            Ok(PipelineStep::Encoded(EncodedPacket {
                stream_id: 0,
                frame_id: self.n,
                capture_ts_us: u64::from(self.n) * 2_000,
                capture_duration_us: 100,
                convert_duration_us: 0,
                encode_duration_us: 200,
                is_software_encoder: false,
                codec: VideoCodec::H264,
                is_idr: force_idr || self.n == 1,
                has_codec_config: force_idr || self.n == 1,
                payload: Bytes::from_static(b"h264-nal"),
            }))
        }
        fn update_bitrate(&mut self, _kbps: u32) -> Result<(), HostError> {
            Ok(())
        }
    }

    impl VideoPipelineFactory for CountingPipelineFactory {
        fn create_pipeline(
            &self,
            _initial: StreamVideoConfig,
        ) -> Result<Box<dyn VideoPipeline>, HostError> {
            self.created.fetch_add(1, Ordering::AcqRel);
            Ok(Box::new(DummyPipeline { n: 0 }))
        }
        fn probe_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
            Ok(vec![])
        }
        fn probe_encoder_capabilities(&self) -> Vec<EncoderCapability> {
            vec![]
        }
    }

    #[test]
    fn shared_media_hub_fans_out_single_pipeline_to_multiple_subscribers_without_blocking() {
        let created = Arc::new(AtomicUsize::new(0));
        let factory: Arc<dyn VideoPipelineFactory> = Arc::new(CountingPipelineFactory {
            created: created.clone(),
        });
        let webrtc: Arc<dyn WebRtcGatewayHook> = Arc::new(DisabledWebRtcGateway);
        let hub = SharedMediaHub::new();

        let cfg = StreamVideoConfig {
            display_id: 0,
            width: 1920,
            height: 1080,
            fps: 60,
            constant_fps: false,
            codec: VideoCodec::H264,
            chroma: ChromaSubsampling::Yuv420,
            color_space: ColorSpace::Bt709Sdr,
            target_bitrate_kbps: 15_000,
            intra_refresh: false,
            static_frame_downclock: false,
        };

        let (q1, cfg1, started1) = hub
            .subscribe_video(1, 0, cfg.clone(), factory.clone(), webrtc.clone())
            .expect("first subscriber starts pipeline");
        assert!(started1);
        assert_eq!(cfg1.codec, VideoCodec::H264);

        let (q2, cfg2, started2) = hub
            .subscribe_video(2, 0, cfg, factory, webrtc.clone())
            .expect("second subscriber attaches to shared pipeline");
        assert!(!started2);
        assert_eq!(cfg2.codec, VideoCodec::H264);

        // Even if q2 never reads (simulating stalled DERP peer), q1 keeps receiving frames cleanly.
        let mut received_q1 = 0;
        for _ in 0..5 {
            if q1.recv_timeout(Duration::from_millis(200)).is_ok() {
                received_q1 += 1;
            }
        }
        assert!(received_q1 >= 3);
        // Only ONE VideoPipeline was ever created for both concurrent subscribers!
        assert_eq!(created.load(Ordering::Acquire), 1);
        // q2 still gets a recent frame (never blocked, cap=2 drop-oldest)
        assert!(q2.recv_timeout(Duration::from_millis(200)).is_ok());

        hub.unsubscribe_video(1, 0, &webrtc);
        // Pipeline stays alive while subscriber 2 is still connected
        assert!(hub.current_video_config(0).is_some());
        hub.unsubscribe_video(2, 0, &webrtc);
        assert!(hub.current_video_config(0).is_none());
    }
}
