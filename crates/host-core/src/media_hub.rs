use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bytes::Bytes;
use crossbeam_channel::RecvTimeoutError;
use prismlink_media_common::{
    AudioCaptureConfig, AudioPcmFrame, ChromaSubsampling, ColorSpace, EncodedAudioPacket,
    EncodedPacket, OpusAudioEncoder, StreamVideoConfig, VideoCodec, VirtualMicConfig,
    remix_interleaved_f32, soft_limit_sample,
};
use tokio::sync::{broadcast, mpsc};
use tracing::{info, warn};

use crate::{
    AudioBackend, AudioStreamHandle, HostError, MediaThreadHandle, VideoPipelineFactory,
    WebRtcGatewayHook, spawn_video_media_thread_for_stream,
};

const IDR_JOIN_THROTTLE: Duration = Duration::from_millis(200);
const IDR_PLI_THROTTLE: Duration = Duration::from_millis(200);
const IDR_OBSERVER_PLI_THROTTLE: Duration = Duration::from_millis(1500);

/// Deduplication key identifying a unique GPU video encoder profile.
/// Clients matching on all fields share 1 GPU encoder with zero extra VRAM/encode cost;
/// clients requesting distinct resolution, refresh rate, codec, chroma, HDR, or display get
/// independent encoder slots (up to Host's `max_video_streams` ceiling).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VideoStreamProfileKey {
    pub display_id: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: VideoCodec,
    pub chroma: ChromaSubsampling,
    pub color_space: ColorSpace,
    pub constant_fps: bool,
}

impl VideoStreamProfileKey {
    pub fn from_config(cfg: &StreamVideoConfig) -> Self {
        Self {
            display_id: cfg.display_id,
            width: cfg.width,
            height: cfg.height,
            fps: cfg.fps,
            codec: cfg.codec,
            chroma: cfg.chroma,
            color_space: cfg.color_space,
            constant_fps: cfg.constant_fps,
        }
    }

    /// Distance metric used when `max_video_streams` is full to select the closest existing slot.
    fn distance_to(&self, other: &Self) -> (u8, u8, u64) {
        let disp_penalty = u8::from(self.display_id != other.display_id);
        let codec_penalty = u8::from(self.codec != other.codec);
        let px_self = u64::from(self.width) * u64::from(self.height);
        let px_other = u64::from(other.width) * u64::from(other.height);
        let px_diff = px_self.abs_diff(px_other);
        let fps_diff = u64::from(self.fps.abs_diff(other.fps)) * 50_000;
        (disp_penalty, codec_penalty, px_diff + fps_diff)
    }
}

#[derive(Debug, Clone)]
pub enum SharedStreamConfigEvent {
    Video {
        stream_id: u8,
        /// Sessions subscribed to the affected encoder slot (empty = broadcast to all on `stream_id`).
        target_sessions: Vec<u64>,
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
    webrtc_publish: Arc<AtomicBool>,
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

struct SharedVideoSlot {
    runner: Option<SharedVideoRunner>,
    current_config: StreamVideoConfig,
    subscribers: VideoSubscriberMap,
    session_bitrates_kbps: HashMap<u64, u32>,
    last_join_idr_at: Option<Instant>,
    last_pli_at: Option<Instant>,
    last_observer_pli_at: Option<Instant>,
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

/// Host-wide profile-deduplicated multi-stream media fan-out hub.
///
/// - Clients requesting identical `(display_id, width, height, fps, codec, chroma, color_space)`
///   deduplicate onto 1 zero-copy `VideoPipeline` with O(1) `Bytes`-refcounted fan-out.
/// - Clients requesting distinct resolution / refresh rate / codec allocate independent GPU
///   encoder slots up to `max_video_streams` (`1..=4`, default `3`), with independent ABR bitrate
///   control per slot (and conservative minimum ABR among clients sharing a slot).
/// - Shares one `AudioBackend` + Opus encoder across all simultaneous native & WebRTC sessions.
pub struct SharedMediaHub {
    video_slots: Mutex<HashMap<(u8, VideoStreamProfileKey), SharedVideoSlot>>,
    session_video_profiles: Mutex<HashMap<(u64, u8), VideoStreamProfileKey>>,
    audio_stream: Mutex<Option<SharedAudioStream>>,
    config_tx: broadcast::Sender<SharedStreamConfigEvent>,
}

impl SharedMediaHub {
    pub fn new() -> Self {
        let (config_tx, _) = broadcast::channel(32);
        Self {
            video_slots: Mutex::new(HashMap::new()),
            session_video_profiles: Mutex::new(HashMap::new()),
            audio_stream: Mutex::new(None),
            config_tx,
        }
    }

    pub fn subscribe_config_events(&self) -> broadcast::Receiver<SharedStreamConfigEvent> {
        self.config_tx.subscribe()
    }

    pub fn current_video_config(&self, stream_id: u8) -> Option<StreamVideoConfig> {
        self.video_slots
            .lock()
            .unwrap()
            .iter()
            .find(|((sid, _), _)| *sid == stream_id)
            .map(|(_, s)| s.current_config.clone())
    }

    pub fn current_video_config_for_session(
        &self,
        session_id: u64,
        stream_id: u8,
    ) -> Option<StreamVideoConfig> {
        let key = *self
            .session_video_profiles
            .lock()
            .unwrap()
            .get(&(session_id, stream_id))?;
        self.video_slots
            .lock()
            .unwrap()
            .get(&(stream_id, key))
            .map(|s| s.current_config.clone())
    }

    /// Number of active GPU video encoder slots currently running for `stream_id`.
    pub fn active_video_slot_count(&self, stream_id: u8) -> usize {
        self.video_slots
            .lock()
            .unwrap()
            .keys()
            .filter(|(sid, _)| *sid == stream_id)
            .count()
    }

    /// Returns `true` when `session_id` is the sole subscriber on its current `stream_id` slot
    /// (so its independent ABR cannot degrade any other client).
    pub fn is_sole_video_subscriber(&self, session_id: u64, stream_id: u8) -> bool {
        let Some(key) = self
            .session_video_profiles
            .lock()
            .unwrap()
            .get(&(session_id, stream_id))
            .copied()
        else {
            return false;
        };
        self.video_slots
            .lock()
            .unwrap()
            .get(&(stream_id, key))
            .is_some_and(|slot| {
                let subs = slot.subscribers.lock().unwrap();
                subs.len() == 1 && subs.contains_key(&session_id)
            })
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
        publish_to_webrtc: bool,
    ) -> Result<SharedVideoRunner, HostError> {
        let (media_handle, pkt_rx) =
            spawn_video_media_thread_for_stream(factory, config, stream_id)?;
        let webrtc_idr_flag = media_handle.idr_flag();
        let fanout_stop = Arc::new(AtomicBool::new(false));
        let webrtc_publish = Arc::new(AtomicBool::new(publish_to_webrtc));
        let stop_bg = fanout_stop.clone();
        let webrtc_pub_bg = webrtc_publish.clone();
        let join = thread::Builder::new()
            .name(format!("prismlink-video-fanout-{stream_id}"))
            .spawn(move || {
                let mut last_webrtc_idr = Option::<Instant>::None;
                while !stop_bg.load(Ordering::Acquire) {
                    let is_web_feed = stream_id == 0 && webrtc_pub_bg.load(Ordering::Acquire);
                    // Poll WebRTC peer IDR requests on the designated stream-0 feed slot (Issue 1 + M-5).
                    if is_web_feed
                        && webrtc.is_enabled()
                        && webrtc.take_idr_request()
                        && last_webrtc_idr.is_none_or(|t| t.elapsed() >= IDR_OBSERVER_PLI_THROTTLE)
                    {
                        webrtc_idr_flag.store(true, Ordering::Release);
                        last_webrtc_idr = Some(Instant::now());
                    }
                    let pkt = match pkt_rx.recv_timeout(Duration::from_millis(25)) {
                        Ok(p) => p,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    };
                    // Serialize native delivery with display swaps under `subscribers`, then release
                    // the lock BEFORE notifying WebRTC so standalone pipeline transitions never stall
                    // native frame delivery or `SharedMediaHub` control operations.
                    let publish_webrtc = {
                        let queues = subscribers.lock().unwrap();
                        if stop_bg.load(Ordering::Acquire) {
                            break;
                        }
                        for q in queues.values() {
                            // `EncodedPacket.payload` is `Bytes`, so `.clone()` is an O(1) refcount bump.
                            let _ = q.push(pkt.clone());
                        }
                        stream_id == 0
                            && webrtc_pub_bg.load(Ordering::Acquire)
                            && webrtc.is_enabled()
                    };
                    if publish_webrtc {
                        webrtc.publish_encoded_video(&pkt);
                    }
                }
            })
            .ok();
        Ok(SharedVideoRunner {
            media_handle,
            fanout_stop,
            webrtc_publish,
            fanout_join: join,
        })
    }

    /// Ensure exactly one stream-0 slot (preferring H.264/AV1 over HEVC) owns the WebRTC fan-out.
    fn assign_webrtc_feed_locked(slots: &HashMap<(u8, VideoStreamProfileKey), SharedVideoSlot>) {
        let mut best_key: Option<(u8, VideoStreamProfileKey)> = None;
        for (k, slot) in slots {
            if k.0 != 0 || slot.runner.is_none() {
                continue;
            }
            let pref = k.1.codec != VideoCodec::Hevc;
            let best_pref = best_key.is_some_and(|bk| bk.1.codec != VideoCodec::Hevc);
            if best_key.is_none() || (pref && !best_pref) {
                best_key = Some(*k);
            }
        }
        for (k, slot) in slots {
            if k.0 == 0
                && let Some(ref runner) = slot.runner
            {
                runner
                    .webrtc_publish
                    .store(best_key == Some(*k), Ordering::Release);
            }
        }
    }

    fn apply_slot_conservative_bitrate(slot: &mut SharedVideoSlot) {
        if let Some(&min_kbps) = slot.session_bitrates_kbps.values().min() {
            slot.current_config.target_bitrate_kbps = min_kbps;
            if let Some(ref runner) = slot.runner {
                runner.media_handle.set_target_bitrate_kbps(min_kbps);
            }
        }
    }

    /// Subscribe `session_id` to video `stream_id` with default multi-stream cap (`3`).
    pub fn subscribe_video(
        &self,
        session_id: u64,
        stream_id: u8,
        requested_config: StreamVideoConfig,
        factory: Arc<dyn VideoPipelineFactory>,
        webrtc: Arc<dyn WebRtcGatewayHook>,
    ) -> Result<(LatestFrameQueue, StreamVideoConfig, bool), HostError> {
        self.subscribe_video_with_cap(session_id, stream_id, requested_config, factory, webrtc, 3)
    }

    /// Profile-deduplicated multi-stream video subscription:
    /// - Reuses an existing encoder slot when `(stream_id, profile)` matches identically.
    /// - Spawns an independent GPU encoder slot for distinct resolution/FPS/codec while under `max_video_streams`.
    /// - Falls back cleanly to the closest existing slot if `max_video_streams` is reached.
    pub fn subscribe_video_with_cap(
        &self,
        session_id: u64,
        stream_id: u8,
        requested_config: StreamVideoConfig,
        factory: Arc<dyn VideoPipelineFactory>,
        webrtc: Arc<dyn WebRtcGatewayHook>,
        max_video_streams: usize,
    ) -> Result<(LatestFrameQueue, StreamVideoConfig, bool), HostError> {
        // Ensure any stale prior subscription for `(session_id, stream_id)` is cleaned up first.
        self.unsubscribe_video(session_id, stream_id, &webrtc);

        let max_slots = max_video_streams.clamp(1, 4);
        let req_key = VideoStreamProfileKey::from_config(&requested_config);
        let queue = LatestFrameQueue::new();

        let mut slots = self.video_slots.lock().unwrap();
        let mut sess_profiles = self.session_video_profiles.lock().unwrap();

        // 1. Exact profile deduplication hit -> attach with zero extra GPU cost!
        if let Some(existing) = slots.get_mut(&(stream_id, req_key)) {
            if let Some(prev) = existing
                .subscribers
                .lock()
                .unwrap()
                .insert(session_id, queue.clone())
            {
                prev.close();
            }
            existing
                .session_bitrates_kbps
                .insert(session_id, requested_config.target_bitrate_kbps);
            Self::apply_slot_conservative_bitrate(existing);
            let should_idr = existing
                .last_join_idr_at
                .is_none_or(|t| t.elapsed() >= IDR_JOIN_THROTTLE);
            if should_idr && let Some(ref runner) = existing.runner {
                runner.media_handle.request_idr();
                existing.last_join_idr_at = Some(Instant::now());
            }
            sess_profiles.insert((session_id, stream_id), req_key);
            return Ok((queue, existing.current_config.clone(), false));
        }

        let current_stream_slots = slots.keys().filter(|(sid, _)| *sid == stream_id).count();
        let had_any_stream0 = slots.keys().any(|(sid, _)| *sid == 0);

        // 2. Cap reached -> attach cleanly to the closest existing profile slot!
        if current_stream_slots >= max_slots
            && let Some(closest_key) = slots
                .keys()
                .filter(|(sid, _)| *sid == stream_id)
                .min_by_key(|(_, pk)| pk.distance_to(&req_key))
                .copied()
        {
            let existing = slots.get_mut(&closest_key).unwrap();
            if let Some(prev) = existing
                .subscribers
                .lock()
                .unwrap()
                .insert(session_id, queue.clone())
            {
                prev.close();
            }
            existing
                .session_bitrates_kbps
                .insert(session_id, requested_config.target_bitrate_kbps);
            Self::apply_slot_conservative_bitrate(existing);
            let should_idr = existing
                .last_join_idr_at
                .is_none_or(|t| t.elapsed() >= IDR_JOIN_THROTTLE);
            if should_idr && let Some(ref runner) = existing.runner {
                runner.media_handle.request_idr();
                existing.last_join_idr_at = Some(Instant::now());
            }
            sess_profiles.insert((session_id, stream_id), closest_key.1);
            info!(
                session_id = format_args!("0x{session_id:016x}"),
                stream_id,
                max_slots,
                matched_w = existing.current_config.width,
                matched_h = existing.current_config.height,
                matched_fps = existing.current_config.fps,
                "max_video_streams reached; sharing closest active GPU video profile slot"
            );
            return Ok((queue, existing.current_config.clone(), false));
        }

        // 3. Allocate a new independent GPU encoder slot for this profile!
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
            false,
        )?;
        let mut session_bitrates_kbps = HashMap::new();
        session_bitrates_kbps.insert(session_id, requested_config.target_bitrate_kbps);
        slots.insert(
            (stream_id, req_key),
            SharedVideoSlot {
                runner: Some(runner),
                current_config: requested_config.clone(),
                subscribers,
                session_bitrates_kbps,
                last_join_idr_at: Some(Instant::now()),
                last_pli_at: None,
                last_observer_pli_at: None,
            },
        );
        sess_profiles.insert((session_id, stream_id), req_key);
        if stream_id == 0 {
            Self::assign_webrtc_feed_locked(&slots);
            if !had_any_stream0 {
                webrtc.set_native_stream_active(true);
            }
        }
        let _ = self.config_tx.send(SharedStreamConfigEvent::Video {
            stream_id,
            target_sessions: vec![session_id],
            config: requested_config.clone(),
        });
        Ok((queue, requested_config, true))
    }

    /// Reconfigure video for a specific `session_id`:
    /// - If `session_id` is the sole subscriber on its current slot (and `override_factory` is
    ///   `None` and no other slot already matches `new_config`), reconfigures that encoder slot
    ///   in-place and returns `(None, new_config)` with zero pacer disruption!
    /// - Otherwise migrates ONLY `session_id` to a matching/new profile slot (up to
    ///   `max_video_streams`) without disturbing other clients on their own slots, returning
    ///   `(Some(new_queue), actual_config)`.
    #[allow(clippy::too_many_arguments)]
    pub fn reconfigure_video_for_session(
        &self,
        session_id: u64,
        stream_id: u8,
        new_config: StreamVideoConfig,
        factory: Arc<dyn VideoPipelineFactory>,
        override_factory: Option<Arc<dyn VideoPipelineFactory>>,
        webrtc: Arc<dyn WebRtcGatewayHook>,
        max_video_streams: usize,
    ) -> Result<(Option<LatestFrameQueue>, StreamVideoConfig), HostError> {
        let new_key = VideoStreamProfileKey::from_config(&new_config);
        let in_place_result = {
            let mut slots = self.video_slots.lock().unwrap();
            let mut sess_profiles = self.session_video_profiles.lock().unwrap();
            let cur_key = sess_profiles.get(&(session_id, stream_id)).copied();
            if let Some(old_key) = cur_key
                && override_factory.is_none()
            {
                let sole_sub = slots.get(&(stream_id, old_key)).is_some_and(|s| {
                    let subs = s.subscribers.lock().unwrap();
                    subs.len() == 1 && subs.contains_key(&session_id)
                });
                let collision = old_key != new_key && slots.contains_key(&(stream_id, new_key));
                if sole_sub && !collision {
                    let mut slot = slots.remove(&(stream_id, old_key)).unwrap();
                    slot.current_config = new_config.clone();
                    slot.session_bitrates_kbps
                        .insert(session_id, new_config.target_bitrate_kbps);
                    if let Some(ref runner) = slot.runner {
                        runner.media_handle.reconfigure(new_config.clone());
                    }
                    slots.insert((stream_id, new_key), slot);
                    sess_profiles.insert((session_id, stream_id), new_key);
                    if stream_id == 0 {
                        Self::assign_webrtc_feed_locked(&slots);
                    }
                    Some(new_config.clone())
                } else {
                    None
                }
            } else {
                None
            }
        };

        if let Some(applied_cfg) = in_place_result {
            let _ = self.config_tx.send(SharedStreamConfigEvent::Video {
                stream_id,
                target_sessions: vec![session_id],
                config: applied_cfg.clone(),
            });
            return Ok((None, applied_cfg));
        }

        // Shared slot, factory override, or collision with an existing profile slot:
        // cleanly subscribe `session_id` to its target slot (detaching from old slot without
        // disturbing remaining peers on the old slot!).
        let target_factory = override_factory.unwrap_or(factory);
        let (new_queue, actual_cfg, _) = self.subscribe_video_with_cap(
            session_id,
            stream_id,
            new_config,
            target_factory,
            webrtc,
            max_video_streams,
        )?;
        Ok((Some(new_queue), actual_cfg))
    }

    /// Reconfigure all active slots on `stream_id` (legacy global helper, e.g. virtual display swap).
    pub fn reconfigure_video(
        &self,
        stream_id: u8,
        new_config: StreamVideoConfig,
        override_factory: Option<Arc<dyn VideoPipelineFactory>>,
        webrtc: Arc<dyn WebRtcGatewayHook>,
    ) -> Result<(), HostError> {
        let mut old_runners = Vec::new();
        let mut affected_sessions = Vec::new();
        {
            let mut slots = self.video_slots.lock().unwrap();
            let mut sess_profiles = self.session_video_profiles.lock().unwrap();
            let keys: Vec<(u8, VideoStreamProfileKey)> = slots
                .keys()
                .filter(|(sid, _)| *sid == stream_id)
                .copied()
                .collect();
            if let Some(&first) = keys.first() {
                // A global display swap maps every old profile to one destination.
                // Keep its fan-out blocked until ALL subscribers have moved, or a
                // later subscriber can miss the replacement encoder's only IDR.
                let next_key = VideoStreamProfileKey::from_config(&new_config);
                let target = (stream_id, next_key);
                let base = if slots.contains_key(&target) {
                    target
                } else {
                    first
                };
                let subscribers = slots[&base].subscribers.clone();
                let mut queues = subscribers.lock().unwrap();
                let mut config = new_config.clone();
                if let Some(&min_br) = keys
                    .iter()
                    .flat_map(|key| slots[key].session_bitrates_kbps.values())
                    .min()
                {
                    config.target_bitrate_kbps = min_br;
                }

                // Start before removing anything so a synchronous setup error
                // leaves the original subscriptions and their runners intact.
                let replacement = override_factory
                    .map(|factory| {
                        Self::spawn_video_runner(
                            stream_id,
                            factory,
                            config.clone(),
                            subscribers.clone(),
                            webrtc.clone(),
                            stream_id == 0,
                        )
                    })
                    .transpose()?;
                let mut slot = slots.remove(&base).unwrap();
                if let Some(runner) = replacement {
                    if let Some(old) = slot.runner.replace(runner) {
                        old.fanout_stop.store(true, Ordering::Release);
                        old_runners.push(old);
                    }
                } else if let Some(runner) = &slot.runner {
                    runner.media_handle.reconfigure(config.clone());
                    runner.media_handle.request_idr();
                }
                for key in keys.into_iter().filter(|key| *key != base) {
                    let mut other = slots.remove(&key).unwrap();
                    if let Some(old) = other.runner.take() {
                        old.fanout_stop.store(true, Ordering::Release);
                        old_runners.push(old);
                    }
                    queues.extend(other.subscribers.lock().unwrap().drain());
                    slot.session_bitrates_kbps
                        .extend(other.session_bitrates_kbps);
                }
                for (&sid, queue) in queues.iter() {
                    queue.inner.0.lock().unwrap().queue.clear();
                    affected_sessions.push(sid);
                    sess_profiles.insert((sid, stream_id), next_key);
                }
                slot.current_config = config;
                slots.insert(target, slot);
            }
            if stream_id == 0 {
                Self::assign_webrtc_feed_locked(&slots);
            }
        }
        for old_runner in old_runners {
            old_runner.stop();
        }
        let _ = self.config_tx.send(SharedStreamConfigEvent::Video {
            stream_id,
            target_sessions: affected_sessions,
            config: new_config,
        });
        Ok(())
    }

    /// Update live ABR target bitrate for `session_id`'s subscribed encoder slot.
    /// When a slot has 1 subscriber, ABR is 100% independent; when multiple clients share the same
    /// profile slot, applies the conservative minimum target bitrate across its subscribers.
    pub fn update_video_bitrate_for_session(
        &self,
        session_id: u64,
        stream_id: u8,
        bitrate_kbps: u32,
    ) {
        let key_opt = self
            .session_video_profiles
            .lock()
            .unwrap()
            .get(&(session_id, stream_id))
            .copied();
        if let Some(key) = key_opt {
            let mut slots = self.video_slots.lock().unwrap();
            if let Some(slot) = slots.get_mut(&(stream_id, key)) {
                slot.session_bitrates_kbps.insert(session_id, bitrate_kbps);
                Self::apply_slot_conservative_bitrate(slot);
            }
        }
    }

    /// Update live encoder target bitrate across active slots for `stream_id`.
    pub fn update_video_bitrate(&self, stream_id: u8, bitrate_kbps: u32) {
        let mut slots = self.video_slots.lock().unwrap();
        for ((sid, _), slot) in slots.iter_mut() {
            if *sid == stream_id
                && let Some(ref runner) = slot.runner
            {
                slot.current_config.target_bitrate_kbps = bitrate_kbps;
                runner.media_handle.set_target_bitrate_kbps(bitrate_kbps);
            }
        }
    }

    /// Request an IDR keyframe on `stream_id` in response to an explicit client PLI.
    pub fn request_video_idr(&self, stream_id: u8) {
        self.request_video_idr_for_role(stream_id, true);
    }

    /// Role-aware IDR keyframe request targeting `session_id`'s subscribed profile slot.
    pub fn request_video_idr_for_session(
        &self,
        session_id: u64,
        stream_id: u8,
        is_controller: bool,
    ) {
        let key_opt = self
            .session_video_profiles
            .lock()
            .unwrap()
            .get(&(session_id, stream_id))
            .copied();
        let mut slots = self.video_slots.lock().unwrap();
        let now = Instant::now();
        let apply_to_slot = |slot: &mut SharedVideoSlot| {
            let allowed = if is_controller {
                slot.last_pli_at
                    .is_none_or(|t| now.duration_since(t) >= IDR_PLI_THROTTLE)
            } else {
                slot.last_observer_pli_at
                    .is_none_or(|t| now.duration_since(t) >= IDR_OBSERVER_PLI_THROTTLE)
                    && slot
                        .last_pli_at
                        .is_none_or(|t| now.duration_since(t) >= IDR_PLI_THROTTLE)
            };
            if allowed && let Some(ref runner) = slot.runner {
                runner.media_handle.request_idr();
                slot.last_pli_at = Some(now);
                if !is_controller {
                    slot.last_observer_pli_at = Some(now);
                }
            }
        };
        if let Some(key) = key_opt {
            if let Some(slot) = slots.get_mut(&(stream_id, key)) {
                apply_to_slot(slot);
            }
        } else {
            for ((sid, _), slot) in slots.iter_mut() {
                if *sid == stream_id {
                    apply_to_slot(slot);
                }
            }
        }
    }

    /// Role-aware IDR keyframe request across `stream_id` slots (M-5).
    pub fn request_video_idr_for_role(&self, stream_id: u8, is_controller: bool) {
        self.request_video_idr_for_session(0, stream_id, is_controller);
    }

    /// Force an immediate IDR keyframe on `session_id`'s subscribed slot (e.g. when UDP peer first binds).
    pub fn request_video_idr_immediate_for_session(&self, session_id: u64, stream_id: u8) {
        let key_opt = self
            .session_video_profiles
            .lock()
            .unwrap()
            .get(&(session_id, stream_id))
            .copied();
        let mut slots = self.video_slots.lock().unwrap();
        if let Some(key) = key_opt {
            if let Some(slot) = slots.get_mut(&(stream_id, key))
                && let Some(ref runner) = slot.runner
            {
                runner.media_handle.request_idr();
                slot.last_pli_at = Some(Instant::now());
            }
        } else {
            for ((sid, _), slot) in slots.iter_mut() {
                if *sid == stream_id
                    && let Some(ref runner) = slot.runner
                {
                    runner.media_handle.request_idr();
                    slot.last_pli_at = Some(Instant::now());
                }
            }
        }
    }

    /// Force an immediate IDR keyframe on all active slots of `stream_id`.
    pub fn request_video_idr_immediate(&self, stream_id: u8) {
        self.request_video_idr_immediate_for_session(0, stream_id);
    }

    /// Unsubscribe `session_id` from `stream_id`. Stops that profile's `VideoPipeline` only when
    /// its last subscriber disconnects.
    pub fn unsubscribe_video(
        &self,
        session_id: u64,
        stream_id: u8,
        webrtc: &Arc<dyn WebRtcGatewayHook>,
    ) {
        let (runner_to_stop, last_stream0_ended) = {
            let mut slots = self.video_slots.lock().unwrap();
            let mut sess_profiles = self.session_video_profiles.lock().unwrap();
            let key_opt = sess_profiles.remove(&(session_id, stream_id));
            let Some(profile_key) = key_opt else {
                return;
            };
            let mut remove_slot = false;
            if let Some(slot) = slots.get_mut(&(stream_id, profile_key)) {
                {
                    let mut subs = slot.subscribers.lock().unwrap();
                    if let Some(q) = subs.remove(&session_id) {
                        q.close();
                    }
                    remove_slot = subs.is_empty();
                }
                slot.session_bitrates_kbps.remove(&session_id);
                if !remove_slot {
                    Self::apply_slot_conservative_bitrate(slot);
                }
            }
            let runner = if remove_slot {
                slots
                    .remove(&(stream_id, profile_key))
                    .and_then(|mut s| s.runner.take())
            } else {
                None
            };
            let any_stream0_left = slots.keys().any(|(sid, _)| *sid == 0);
            if stream_id == 0 {
                Self::assign_webrtc_feed_locked(&slots);
            }
            (runner, stream_id == 0 && !any_stream0_left)
        };
        if let Some(runner) = runner_to_stop {
            runner.stop();
            if last_stream0_ended {
                webrtc.set_native_stream_active(false);
            }
        }
    }

    /// Unsubscribe `session_id` from every active video stream (`0..=3`).
    pub fn unsubscribe_all_video(&self, session_id: u64, webrtc: &Arc<dyn WebRtcGatewayHook>) {
        let active_ids: Vec<u8> = {
            self.session_video_profiles
                .lock()
                .unwrap()
                .keys()
                .filter(|(sid, _)| *sid == session_id)
                .map(|(_, stream_id)| *stream_id)
                .collect()
        };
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
                let mut accum: Vec<f32> = Vec::with_capacity(frame_floats * 6);
                let mut accum_read_pos: usize = 0;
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
                    while accum.len().saturating_sub(accum_read_pos) >= frame_floats {
                        let frame_slice = &accum[accum_read_pos..accum_read_pos + frame_floats];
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
                            accum_read_pos += frame_floats;
                            ts_48k = ts_48k.wrapping_add(spc as u32);
                            continue;
                        };
                        accum_read_pos += frame_floats;
                        ts_48k = ts_48k.wrapping_add(spc as u32);

                        if webrtc.is_enabled() && !pkt.dtx_silence && ch == 2 {
                            webrtc.publish_encoded_audio(&pkt.opus_payload, pkt.timestamp_48k);
                        }
                        let mut guard = subs_bg.lock().unwrap();
                        guard.retain(|_, sub_tx| !sub_tx.is_closed());
                        for sub_tx in guard.values() {
                            let _ = sub_tx.try_send(pkt.clone());
                        }
                    }
                    if accum_read_pos == accum.len() {
                        accum.clear();
                        accum_read_pos = 0;
                    } else if accum_read_pos >= frame_floats * 4 {
                        let rem = accum.len() - accum_read_pos;
                        accum.copy_within(accum_read_pos.., 0);
                        accum.truncate(rem);
                        accum_read_pos = 0;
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

/// 10ms mono frame length at 48 kHz for the host-wide virtual microphone mixer.
const VMIC_MIX_FRAME_SAMPLES: usize = 480;
/// Cap per-session queued voice PCM to 100ms so a bursty peer never adds multi-second lag.
const VMIC_PER_SESSION_MAX_SAMPLES: usize = 4_800;

struct VmicSourceBuffer {
    samples: VecDeque<f32>,
    // Input can be discontinuous while the OS is still opening the device.
    arrivals: VecDeque<(Instant, usize)>,
    last_sample: f32,
    was_active: bool,
    last_push_at: Instant,
}

impl VmicSourceBuffer {
    fn new(now: Instant) -> Self {
        Self {
            samples: VecDeque::with_capacity(VMIC_MIX_FRAME_SAMPLES * 4),
            arrivals: VecDeque::with_capacity(10),
            last_sample: 0.0,
            was_active: false,
            last_push_at: now,
        }
    }

    fn push(&mut self, pcm: &[f32], now: Instant) {
        self.samples.extend(pcm);
        self.arrivals.push_back((now, pcm.len()));
        self.last_push_at = now;
        if self.samples.len() > VMIC_PER_SESSION_MAX_SAMPLES {
            self.consume(self.samples.len() - VMIC_MIX_FRAME_SAMPLES * 4);
        }
    }

    fn consume(&mut self, count: usize) {
        self.samples.drain(..count);
        let mut left = count;
        while let Some((_, len)) = self.arrivals.front_mut() {
            if *len > left {
                *len -= left;
                break;
            }
            left -= *len;
            self.arrivals.pop_front();
        }
    }

    fn discard_expired(&mut self, now: Instant) {
        while let Some(&(at, count)) = self.arrivals.front() {
            if now.saturating_duration_since(at) < Duration::from_millis(100) {
                break;
            }
            self.consume(count);
            self.last_sample = 0.0;
            self.was_active = false;
        }
    }
}

struct ActiveVmicRunner {
    stop_flag: Arc<AtomicBool>,
    exited_on_error: Arc<AtomicBool>,
    mixer_join: JoinHandle<Instant>,
}

impl ActiveVmicRunner {
    fn signal_stop(&self, wake: &std::sync::Condvar) {
        self.stop_flag.store(true, Ordering::Release);
        wake.notify_all();
    }

    fn finish(self) -> Option<Instant> {
        self.mixer_join.join().ok()
    }
}

#[derive(Default)]
struct VmicRunnerState {
    active: Option<ActiveVmicRunner>,
    failed_at: Option<Instant>,
}

/// Host-wide on-demand multi-controller voice mixer feeding the single `PrismLink Virtual Microphone`.
///
/// - **On-demand lifecycle**: never opens PipeWire/WASAPI/CoreAudio virtual mic on connect while
///   clients are muted; starts lazily on the first authorized voice frame, parks at 0 Hz via
///   `Condvar` after 2s of silence (preserving PipeWire link during brief pauses for 10s grace),
///   and destroys the virtual mic cleanly when all voice sessions disconnect or `virtual_mic_enabled`
///   is toggled off — joining the worker thread strictly outside the `runner` mutex.
/// - **Multi-controller mixing**: sums all active authorized speakers (both Native UDP and WebRTC
///   peers) on a synchronized 10ms (480-sample) 48 kHz mono clock with C1-continuous soft-knee
///   peak limiting (`soft_limit_sample`) so 2–4 simultaneous speakers never clip or fight over
///   duplicate virtual mic devices.
pub struct SharedVirtualMicMixer {
    sources: Arc<Mutex<HashMap<u64, VmicSourceBuffer>>>,
    wake: Arc<std::sync::Condvar>,
    runner: Mutex<VmicRunnerState>,
}

impl SharedVirtualMicMixer {
    pub fn new() -> Self {
        Self {
            sources: Arc::new(Mutex::new(HashMap::new())),
            wake: Arc::new(std::sync::Condvar::new()),
            runner: Mutex::new(VmicRunnerState::default()),
        }
    }

    /// Push decoded 48 kHz mono voice PCM from `session_id` into the host-wide mixer.
    /// Lazily activates the platform `PrismLink Virtual Microphone` on the first speaking frame.
    pub fn push_session_pcm(
        &self,
        session_id: u64,
        samples_48k_mono: &[f32],
        audio_backend: &Arc<dyn AudioBackend>,
    ) {
        if samples_48k_mono.is_empty() {
            return;
        }
        let peak = samples_48k_mono.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        let is_silent = peak < 1e-6;

        // Reap any already-finished worker outside the runner mutex before checking backoff/starting.
        let finished = {
            let mut runner = self.runner.lock().unwrap();
            if runner
                .active
                .as_ref()
                .is_some_and(|r| r.mixer_join.is_finished())
            {
                let done = runner.active.take();
                self.sources.lock().unwrap().clear();
                done
            } else {
                None
            }
        };
        let finished_failure_at = finished.and_then(|done| {
            let was_error = done.exited_on_error.load(Ordering::Acquire);
            let exit_at = done.finish();
            if was_error {
                Some(exit_at.unwrap_or_else(Instant::now))
            } else {
                None
            }
        });
        {
            let mut runner = self.runner.lock().unwrap();
            if let Some(failed_at) = finished_failure_at {
                runner.failed_at = Some(failed_at);
            }
            if runner.active.is_none() {
                if is_silent
                    || runner
                        .failed_at
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
                {
                    return;
                }
                match self.start_runner(audio_backend.clone()) {
                    Ok(active) => {
                        runner.active = Some(active);
                        runner.failed_at = None;
                    }
                    Err(error) => {
                        warn!(%error, "Cannot start virtual microphone mixer");
                        runner.failed_at = Some(Instant::now());
                        return;
                    }
                }
            }
        }
        let mut map = self.sources.lock().unwrap();
        if is_silent && !map.contains_key(&session_id) {
            return;
        }
        let now = Instant::now();
        let entry = map
            .entry(session_id)
            .or_insert_with(|| VmicSourceBuffer::new(now));
        if !is_silent || entry.was_active {
            entry.push(samples_48k_mono, now);
            self.wake.notify_one();
        }
    }

    fn start_runner(
        &self,
        audio_backend: Arc<dyn AudioBackend>,
    ) -> std::io::Result<ActiveVmicRunner> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = stop_flag.clone();
        let exited_on_error = Arc::new(AtomicBool::new(false));
        let err_bg = exited_on_error.clone();
        let sources_bg = self.sources.clone();
        let wake_bg = self.wake.clone();
        let mixer_join = thread::Builder::new()
            .name("prismlink-vmic-mixer".into())
            .spawn(move || {
                // Some drivers block while creating a device. Do not stall the input loop.
                let (pcm_tx, pcm_rx) = crossbeam_channel::bounded::<AudioPcmFrame>(24);
                let vmic_handle =
                    match audio_backend.start_virtual_mic(VirtualMicConfig::default(), pcm_rx) {
                        Ok(h) => h,
                        Err(error) => {
                            warn!(%error, "Virtual microphone unavailable");
                            err_bg.store(true, Ordering::Release);
                            return Instant::now();
                        }
                    };
                info!("Shared virtual microphone mixer started");
                let tick = Duration::from_millis(10);
                let mut next_tick = Instant::now() + tick;
                let mut ts_48k: u32 = 0;
                let mut idle_since: Option<Instant> = None;

                while !stop_bg.load(Ordering::Acquire) {
                    let now = Instant::now();
                    if now < next_tick {
                        thread::sleep(next_tick.saturating_duration_since(now).min(tick));
                        continue;
                    }
                    // Prevent runaway catch-up if OS scheduler stalled
                    if now.saturating_duration_since(next_tick) > Duration::from_millis(40) {
                        next_tick = now + tick;
                    } else {
                        next_tick += tick;
                    }

                    let maybe_samples = {
                        let mut guard = sources_bg.lock().unwrap();
                        let res = mix_voice_frame(&mut guard);
                        if res.is_none() {
                            let since = *idle_since.get_or_insert(now);
                            if since.elapsed() >= Duration::from_secs(2) {
                                // Park at 0 Hz until voice resumes, stop is signaled, or the 10s
                                // PipeWire anti-flicker grace window expires.
                                let rem = Duration::from_secs(10).saturating_sub(since.elapsed());
                                if rem.is_zero() {
                                    break;
                                }
                                let (guard_after, _) = wake_bg.wait_timeout(guard, rem).unwrap();
                                next_tick = Instant::now() + tick;
                                let has_pcm =
                                    guard_after.values().any(|src| !src.samples.is_empty());
                                if has_pcm {
                                    idle_since = None;
                                } else if stop_bg.load(Ordering::Acquire)
                                    || since.elapsed() >= Duration::from_secs(10)
                                {
                                    break;
                                }
                            }
                        } else {
                            idle_since = None;
                        }
                        res
                    };

                    if let Some(samples) = maybe_samples {
                        let frame = AudioPcmFrame {
                            timestamp_48k: ts_48k,
                            sample_rate_hz: 48_000,
                            channels: 1,
                            samples,
                        };
                        // A full queue drops one real-time frame. A dead endpoint needs a new runner.
                        if let Err(crossbeam_channel::TrySendError::Disconnected(_)) =
                            pcm_tx.try_send(frame)
                        {
                            warn!("Virtual microphone audio thread exited");
                            err_bg.store(true, Ordering::Release);
                            break;
                        }
                        ts_48k = ts_48k.wrapping_add(VMIC_MIX_FRAME_SAMPLES as u32);
                    }
                }
                vmic_handle.stop();
                Instant::now()
            })?;
        Ok(ActiveVmicRunner {
            stop_flag,
            exited_on_error,
            mixer_join,
        })
    }

    /// Remove a session from the virtual mic mixer (on disconnect, StopStream, or demotion to Observer).
    /// Tears down the OS virtual mic cleanly outside the runner mutex when no active voice sessions remain.
    pub fn remove_session(&self, session_id: u64) {
        let to_stop = {
            let mut runner = self.runner.lock().unwrap();
            let empty = {
                let mut map = self.sources.lock().unwrap();
                map.remove(&session_id);
                map.is_empty()
            };
            if empty {
                runner.active.take().inspect(|r| r.signal_stop(&self.wake))
            } else {
                None
            }
        };
        if let Some(r) = to_stop {
            r.finish();
        }
    }

    pub fn stop_all(&self) {
        let to_stop = {
            let mut runner = self.runner.lock().unwrap();
            self.sources.lock().unwrap().clear();
            runner.failed_at = None;
            runner.active.take().inspect(|r| r.signal_stop(&self.wake))
        };
        if let Some(r) = to_stop {
            r.finish();
        }
    }
}

impl Drop for SharedVirtualMicMixer {
    fn drop(&mut self) {
        self.stop_all();
    }
}

fn mix_voice_frame(map: &mut HashMap<u64, VmicSourceBuffer>) -> Option<Vec<f32>> {
    let mut mixed = [0.0f32; VMIC_MIX_FRAME_SAMPLES];
    let mut active_speakers: usize = 0;
    let now = Instant::now();
    for src in map.values_mut() {
        src.discard_expired(now);
        if !src.samples.is_empty() {
            active_speakers += 1;
            src.was_active = true;
            let take = src.samples.len().min(VMIC_MIX_FRAME_SAMPLES);
            for (dst, &s) in mixed.iter_mut().zip(&src.samples) {
                *dst += s;
                src.last_sample = s;
            }
            src.consume(take);
            // If this session ran dry mid-frame, smoothly fade its tail over 2ms
            // so talkspurt endings never inject step pops into the mix.
            if take < VMIC_MIX_FRAME_SAMPLES && src.last_sample.abs() > 1e-5 {
                let fade_len = (VMIC_MIX_FRAME_SAMPLES - take).min(96);
                for i in 0..fade_len {
                    let g = 1.0 - ((i + 1) as f32 / fade_len as f32);
                    mixed[take + i] += src.last_sample * g;
                }
                src.last_sample = 0.0;
                src.was_active = false;
            }
        } else if src.was_active {
            // Talkspurt ended on an exact frame boundary: emit a 2ms fade-out tail
            if src.last_sample.abs() > 1e-5 {
                active_speakers += 1;
                let fade_len = 96usize;
                for (i, dst) in mixed.iter_mut().take(fade_len).enumerate() {
                    let g = 1.0 - ((i + 1) as f32 / fade_len as f32);
                    *dst += src.last_sample * g;
                }
            }
            src.last_sample = 0.0;
            src.was_active = false;
        }
    }
    // Prune completely silent buffers idle for > 2s so dead entries never linger
    map.retain(|_, src| {
        !src.samples.is_empty()
            || src.was_active
            || src.last_push_at.elapsed() < Duration::from_secs(2)
    });

    if active_speakers > 0 {
        // C1-continuous soft-knee peak limiter guarantees 1 speaker is unity-clean
        // while 2–4 simultaneous speakers mix naturally without harsh digital clipping.
        for s in &mut mixed {
            *s = soft_limit_sample(*s);
        }
        Some(mixed.to_vec())
    } else {
        None
    }
}

impl Default for SharedVirtualMicMixer {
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
        generation: u8,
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
                payload: Bytes::copy_from_slice(&[self.generation]),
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
            let generation = self.created.fetch_add(1, Ordering::AcqRel) as u8;
            Ok(Box::new(DummyPipeline { generation, n: 0 }))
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

    #[test]
    fn shared_media_hub_profile_deduplicates_spawns_multi_stream_and_respects_cap() {
        let created = Arc::new(AtomicUsize::new(0));
        let factory: Arc<dyn VideoPipelineFactory> = Arc::new(CountingPipelineFactory {
            created: created.clone(),
        });
        #[derive(Default)]
        struct WebFrames {
            frames: Mutex<Vec<(u8, u32)>>,
            published: std::sync::Condvar,
        }
        impl WebRtcGatewayHook for WebFrames {
            fn is_enabled(&self) -> bool {
                true
            }
            fn publish_encoded_video(&self, packet: &EncodedPacket) {
                self.frames
                    .lock()
                    .unwrap()
                    .push((packet.payload[0], packet.frame_id));
                self.published.notify_one();
            }
        }
        let web = Arc::new(WebFrames::default());
        let webrtc: Arc<dyn WebRtcGatewayHook> = web.clone();
        let hub = SharedMediaHub::new();

        let cfg_1080 = StreamVideoConfig {
            display_id: 0,
            width: 1920,
            height: 1080,
            fps: 60,
            constant_fps: false,
            codec: VideoCodec::H264,
            chroma: ChromaSubsampling::Yuv420,
            color_space: ColorSpace::Bt709Sdr,
            target_bitrate_kbps: 20_000,
            intra_refresh: false,
            static_frame_downclock: false,
        };
        let mut cfg_1440 = cfg_1080.clone();
        cfg_1440.width = 2560;
        cfg_1440.height = 1440;
        cfg_1440.fps = 120;
        cfg_1440.target_bitrate_kbps = 60_000;

        let mut cfg_4k = cfg_1080.clone();
        cfg_4k.width = 3840;
        cfg_4k.height = 2160;
        cfg_4k.fps = 60;

        // Sessions 1 & 2 share identical 1080p60 profile -> deduplicated onto 1 GPU encoder!
        let (q1, a1, s1) = hub
            .subscribe_video_with_cap(1, 0, cfg_1080.clone(), factory.clone(), webrtc.clone(), 2)
            .unwrap();
        let (_q2, a2, s2) = hub
            .subscribe_video_with_cap(2, 0, cfg_1080.clone(), factory.clone(), webrtc.clone(), 2)
            .unwrap();
        assert!(s1);
        assert!(!s2);
        assert_eq!(a1.width, 1920);
        assert_eq!(a2.width, 1920);
        assert!(q1.recv_timeout(Duration::from_millis(500)).is_ok());
        assert_eq!(hub.active_video_slot_count(0), 1);
        assert_eq!(created.load(Ordering::Acquire), 1);

        // Session 3 requests 1440p120 -> spawns independent 2nd GPU encoder!
        let (q3, a3, s3) = hub
            .subscribe_video_with_cap(3, 0, cfg_1440.clone(), factory.clone(), webrtc.clone(), 2)
            .unwrap();
        assert!(s3);
        assert_eq!(a3.width, 2560);
        assert_eq!(a3.fps, 120);
        assert!(q3.recv_timeout(Duration::from_millis(500)).is_ok());
        assert_eq!(hub.active_video_slot_count(0), 2);
        assert_eq!(created.load(Ordering::Acquire), 2);
        assert!(hub.is_sole_video_subscriber(3, 0));
        assert!(!hub.is_sole_video_subscriber(1, 0));

        // Session 4 requests 4K60 while cap = 2 -> cleanly shares closest slot (1440p120 or 1080p60) without spawning a 3rd!
        let (_q4, _a4, s4) = hub
            .subscribe_video_with_cap(4, 0, cfg_4k, factory.clone(), webrtc.clone(), 2)
            .unwrap();
        assert!(!s4);
        assert_eq!(hub.active_video_slot_count(0), 2);
        assert_eq!(created.load(Ordering::Acquire), 2);

        // Reconfigure Session 2 independently onto 1440p120 -> migrates without disturbing Session 1!
        let (new_q2, actual2) = hub
            .reconfigure_video_for_session(2, 0, cfg_1440, factory.clone(), None, webrtc.clone(), 2)
            .unwrap();
        assert!(new_q2.is_some());
        assert_eq!(actual2.width, 2560);
        assert_eq!(
            hub.current_video_config_for_session(1, 0).unwrap().width,
            1920
        );
        // Once Session 4 leaves, Session 1 becomes sole subscriber on 1080p60.
        hub.unsubscribe_video(4, 0, &webrtc);
        assert!(hub.is_sole_video_subscriber(1, 0));

        // A global switch onto an existing profile must replace both old
        // encoders exactly once and deliver the new initial IDR on every queue.
        let q2 = new_q2.unwrap();
        hub.reconfigure_video(0, cfg_1080, Some(factory), webrtc.clone())
            .unwrap();
        assert_eq!(hub.active_video_slot_count(0), 1);
        for (sid, queue) in [(1, q1), (2, q2), (3, q3)] {
            let frame = queue.recv_timeout(Duration::from_secs(1)).unwrap();
            assert!(frame.is_idr && frame.frame_id == 1 && frame.payload[0] == 2);
            let config = hub.current_video_config_for_session(sid, 0).unwrap();
            assert_eq!((config.width, config.target_bitrate_kbps), (1920, 20_000));
        }
        assert_eq!(created.load(Ordering::Acquire), 3);
        {
            // The encoder publishes to WebRTC after waking native subscribers.
            let (frames, _) = web
                .published
                .wait_timeout_while(
                    web.frames.lock().unwrap(),
                    Duration::from_secs(1),
                    |frames| !frames.contains(&(2, 1)),
                )
                .unwrap();
            let switch = frames
                .iter()
                .position(|entry| *entry == (2, 1))
                .expect("WebRTC did not receive the initial IDR after the switch");
            assert!(
                frames[switch..]
                    .iter()
                    .all(|(generation, _)| *generation == 2)
            );
        }

        for sid in [1, 2, 3] {
            hub.unsubscribe_video(sid, 0, &webrtc);
        }
        assert_eq!(hub.active_video_slot_count(0), 0);
    }

    #[test]
    fn shared_virtual_mic_mixer_sums_multiple_controllers_with_soft_limiting() {
        let mixer = SharedVirtualMicMixer::new();
        let frame_a = vec![0.60f32; VMIC_MIX_FRAME_SAMPLES];
        let frame_b = vec![0.60f32; VMIC_MIX_FRAME_SAMPLES];

        // Buffer two simultaneous speakers directly into source queues (sum = 1.20 > 1.0).
        {
            let mut map = mixer.sources.lock().unwrap();
            let now = Instant::now();
            for (id, frame) in [(101, frame_a), (202, frame_b)] {
                let mut source = VmicSourceBuffer::new(now);
                source.push(&frame, now);
                map.insert(id, source);
            }
        }
        let mixed = mix_voice_frame(&mut mixer.sources.lock().unwrap())
            .expect("expected mixed 10ms mono frame");
        assert_eq!(mixed.len(), VMIC_MIX_FRAME_SAMPLES);
        for &s in &mixed {
            assert!(
                s > 0.85 && s < 1.0,
                "summed 1.20 speech must be soft-limited into (0.85, 1.0), got {s}"
            );
        }

        // Removing both sessions leaves mixer idle.
        mixer.remove_session(101);
        mixer.remove_session(202);
        assert!(mix_voice_frame(&mut mixer.sources.lock().unwrap()).is_none());
    }

    #[test]
    fn virtual_mic_expires_individual_packets_in_sparse_and_partial_queues() {
        let start = Instant::now();
        let mut src = VmicSourceBuffer::new(start);
        for i in 0..5 {
            src.push(&[i as f32; 480], start + Duration::from_millis(80 * i));
        }
        src.consume(200);
        src.discard_expired(start + Duration::from_millis(330));
        assert_eq!(src.arrivals.len(), 2);
        assert_eq!(src.samples.len(), 960);
        assert_eq!(src.samples[0], 3.0);
        src.consume(120);
        src.discard_expired(start + Duration::from_millis(340));
        assert_eq!(src.samples, vec![4.0; 480]);
        src.consume(480);
        assert!(src.arrivals.is_empty());
        assert!(src.samples.is_empty());
    }

    #[test]
    fn virtual_mic_recent_speech_cannot_refresh_older_packets() {
        let now = Instant::now();
        let mut first = VmicSourceBuffer::new(now);
        first.push(&[0.72; 480], now - Duration::from_millis(320));
        first.push(&[-0.35; 480], now);
        let mut second = VmicSourceBuffer::new(now);
        second.push(&[0.1; 480], now);
        let mut sources = HashMap::from([(1, first), (2, second)]);
        let mixed = mix_voice_frame(&mut sources).unwrap();
        assert_eq!(mixed, vec![-0.25; 480]);
    }

    struct TestMic {
        starts: crossbeam_channel::Sender<crossbeam_channel::Receiver<AudioPcmFrame>>,
        startup: crossbeam_channel::Receiver<bool>,
        stops: crossbeam_channel::Sender<()>,
    }

    struct TestMicHandle(crossbeam_channel::Sender<()>);

    impl AudioStreamHandle for TestMicHandle {
        fn stop(self: Box<Self>) {
            let _ = self.0.send(());
        }
    }

    const TEST_DEADLINE: Duration = Duration::from_secs(3);

    impl AudioBackend for TestMic {
        fn start_virtual_mic(
            &self,
            config: VirtualMicConfig,
            pcm: crossbeam_channel::Receiver<AudioPcmFrame>,
        ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
            assert_eq!(config, VirtualMicConfig::default());
            self.starts.send(pcm).unwrap();
            if self.startup.recv_timeout(TEST_DEADLINE).unwrap_or(false) {
                Ok(Box::new(TestMicHandle(self.stops.clone())))
            } else {
                Err(HostError::Audio("simulated unavailable driver".into()))
            }
        }

        fn start_system_capture(
            &self,
            _: AudioCaptureConfig,
            _: crossbeam_channel::Sender<AudioPcmFrame>,
        ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
            unreachable!()
        }

        fn check_virtual_mic_readiness(&self) -> crate::VirtualMicStatus {
            unreachable!()
        }
    }

    struct MicHarness {
        backend: Arc<dyn AudioBackend>,
        started: crossbeam_channel::Receiver<crossbeam_channel::Receiver<AudioPcmFrame>>,
        succeed: crossbeam_channel::Sender<bool>,
        stopped: crossbeam_channel::Receiver<()>,
    }

    impl MicHarness {
        fn new() -> Self {
            let (starts, started) = crossbeam_channel::unbounded();
            let (succeed, startup) = crossbeam_channel::unbounded();
            let (stops, stopped) = crossbeam_channel::unbounded();
            Self {
                backend: Arc::new(TestMic {
                    starts,
                    startup,
                    stops,
                }),
                started,
                succeed,
                stopped,
            }
        }

        fn wait_for_exit(&self, mixer: &SharedVirtualMicMixer) {
            let start = Instant::now();
            while !mixer
                .runner
                .lock()
                .unwrap()
                .active
                .as_ref()
                .unwrap()
                .mixer_join
                .is_finished()
            {
                assert!(start.elapsed() < TEST_DEADLINE);
                thread::sleep(Duration::from_millis(2));
            }
        }
    }

    #[test]
    fn virtual_mic_recovers_from_start_failure_and_does_not_replay_buffered_speech() {
        let mixer = SharedVirtualMicMixer::new();
        let h = MicHarness::new();
        mixer.push_session_pcm(1, &[0.0; 480], &h.backend);
        assert!(mixer.runner.lock().unwrap().active.is_none());
        h.succeed.send(false).unwrap();
        mixer.push_session_pcm(1, &[0.7; 480], &h.backend);
        drop(h.started.recv_timeout(TEST_DEADLINE).unwrap());
        h.wait_for_exit(&mixer);
        mixer.push_session_pcm(1, &[0.6; 480], &h.backend);
        assert!(mixer.runner.lock().unwrap().active.is_none());
        assert!(mixer.sources.lock().unwrap().is_empty());
        mixer.runner.lock().unwrap().failed_at = Some(Instant::now() - Duration::from_secs(6));
        h.succeed.send(true).unwrap();
        mixer.push_session_pcm(2, &[0.1; 480], &h.backend);
        let pcm = h.started.recv_timeout(TEST_DEADLINE).unwrap();
        assert_eq!(
            pcm.recv_timeout(TEST_DEADLINE).unwrap().samples,
            vec![0.1; 480]
        );
        drop(mixer);
        h.stopped.recv_timeout(TEST_DEADLINE).unwrap();
    }

    #[test]
    fn virtual_mic_endpoint_exit_allows_a_fresh_runner() {
        let mixer = SharedVirtualMicMixer::new();
        let h = MicHarness::new();
        h.succeed.send(true).unwrap();
        mixer.push_session_pcm(1, &[0.5; 480], &h.backend);
        let pcm = h.started.recv_timeout(TEST_DEADLINE).unwrap();
        let first = pcm.recv_timeout(TEST_DEADLINE).unwrap();
        assert_eq!(first.samples, vec![0.5; 480]);
        drop(pcm);
        mixer.push_session_pcm(1, &[0.4; 480], &h.backend);
        h.stopped.recv_timeout(TEST_DEADLINE).unwrap();
        h.wait_for_exit(&mixer);
        mixer.push_session_pcm(1, &[0.6; 480], &h.backend);
        assert!(mixer.runner.lock().unwrap().active.is_none());
        mixer.runner.lock().unwrap().failed_at = Some(Instant::now() - Duration::from_secs(6));
        h.succeed.send(true).unwrap();
        mixer.push_session_pcm(1, &[0.3; 480], &h.backend);
        let next = h.started.recv_timeout(TEST_DEADLINE).unwrap();
        assert_eq!(
            next.recv_timeout(TEST_DEADLINE).unwrap().samples,
            vec![0.3; 480]
        );
        mixer.stop_all();
        h.stopped.recv_timeout(TEST_DEADLINE).unwrap();
    }

    #[test]
    fn virtual_mic_teardown_during_driver_init_excludes_departed_speakers() {
        let mixer = SharedVirtualMicMixer::new();
        let h = MicHarness::new();
        mixer.push_session_pcm(1, &[0.5; 480], &h.backend);
        let pcm = h.started.recv_timeout(TEST_DEADLINE).unwrap();
        // A second speaker and disconnect can proceed before driver init finishes.
        mixer.push_session_pcm(2, &[0.2; 480], &h.backend);
        mixer.remove_session(1);
        h.succeed.send(true).unwrap();
        let mixed = pcm.recv_timeout(TEST_DEADLINE).unwrap();
        assert_eq!(mixed.samples, vec![0.2; 480]);
        assert!(h.started.is_empty());
        mixer.remove_session(2);
        h.stopped.recv_timeout(TEST_DEADLINE).unwrap();
        assert!(mixer.sources.lock().unwrap().is_empty());
    }
}
