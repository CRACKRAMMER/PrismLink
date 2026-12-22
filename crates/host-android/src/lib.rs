//! PrismLink 2.0 Android Host Backend (`prismlink-host-android`).
//!
//! Strictly supports ONLY Tier 1 (Wireless ADB / Shizuku, UID 2000) and Tier 2 (Root/KernelSU, UID 0).
//! Uses Binder `Surface` zero-copy video capture into NDK `AMediaCodec` and non-blocking `socketpair`
//! 48 kHz PCM audio capture with automatic fault isolation / graceful degradation.

pub mod audio_socketpair;
pub mod input_bridge;
pub mod video_bridge;

#[cfg(unix)]
pub use audio_socketpair::create_nonblocking_audio_socketpair;
pub use audio_socketpair::{
    ANDROID_AUDIO_CHANNELS, ANDROID_AUDIO_FRAME_SAMPLES_10MS, ANDROID_AUDIO_FRAME_SAMPLES_20MS,
    ANDROID_AUDIO_SAMPLE_RATE_HZ, AudioFrameDuration, MAX_QUEUED_AUDIO_FRAMES,
    SocketpairAudioBackend, SocketpairAudioReceiver,
};
pub use input_bridge::{
    AndroidInputRouter, AndroidPrivilegeTier, AndroidPrivilegedInputSink, InputRouteTarget,
    select_android_input_route,
};
pub use video_bridge::{
    ANDROID_VIDEO_QUEUE_CAP, AndroidEncodedVideoIngress, AndroidEncoderControl,
    AndroidHostVideoFactory, AndroidSurfaceVideoPipeline, NoopAndroidEncoderControl,
};

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use prismlink_host_core::{InputInjector, PipelineStep, VideoPipeline};
    use prismlink_media_common::{
        ChromaSubsampling, ColorSpace, DisplayInfo, MouseButton, StreamVideoConfig, VideoCodec,
    };

    use super::*;

    struct RecordingBinderInput {
        keys: Mutex<Vec<(u16, bool, u32)>>,
        moves: Mutex<Vec<(f32, f32, u32)>>,
        pasted: Mutex<Vec<(String, u32)>>,
        ime_commits: Mutex<Vec<String>>,
    }

    impl RecordingBinderInput {
        fn new() -> Self {
            Self {
                keys: Mutex::new(Vec::new()),
                moves: Mutex::new(Vec::new()),
                pasted: Mutex::new(Vec::new()),
                ime_commits: Mutex::new(Vec::new()),
            }
        }
    }

    impl AndroidPrivilegedInputSink for RecordingBinderInput {
        fn inject_key(&self, hid_usage: u16, pressed: bool, display_id: u32) -> Result<(), String> {
            self.keys
                .lock()
                .unwrap()
                .push((hid_usage, pressed, display_id));
            Ok(())
        }
        fn inject_pointer_move(&self, nx: f32, ny: f32, display_id: u32) -> Result<(), String> {
            self.moves.lock().unwrap().push((nx, ny, display_id));
            Ok(())
        }
        fn inject_pointer_button(
            &self,
            _button: MouseButton,
            _pressed: bool,
            _display_id: u32,
        ) -> Result<(), String> {
            Ok(())
        }
        fn inject_scroll(&self, _dx: f32, _dy: f32, _display_id: u32) -> Result<(), String> {
            Ok(())
        }
        fn set_clipboard_and_paste(&self, utf8_text: &str, display_id: u32) -> Result<(), String> {
            self.pasted
                .lock()
                .unwrap()
                .push((utf8_text.to_owned(), display_id));
            Ok(())
        }
        fn ime_commit_text(&self, utf8_text: &str) -> Result<bool, String> {
            self.ime_commits.lock().unwrap().push(utf8_text.to_owned());
            Ok(true)
        }
    }

    struct CountingRootUinput {
        key_hits: AtomicUsize,
    }
    impl InputInjector for CountingRootUinput {
        fn move_mouse_relative(
            &self,
            _dx: f32,
            _dy: f32,
        ) -> Result<(), prismlink_host_core::HostError> {
            Ok(())
        }
        fn move_mouse_absolute(
            &self,
            _nx: f32,
            _ny: f32,
            _d: u32,
        ) -> Result<(), prismlink_host_core::HostError> {
            Ok(())
        }
        fn mouse_button(
            &self,
            _b: MouseButton,
            _p: bool,
        ) -> Result<(), prismlink_host_core::HostError> {
            Ok(())
        }
        fn mouse_scroll(&self, _dx: f32, _dy: f32) -> Result<(), prismlink_host_core::HostError> {
            Ok(())
        }
        fn key_event(&self, _h: u16, _p: bool) -> Result<(), prismlink_host_core::HostError> {
            self.key_hits.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }
        fn inject_utf8_text(&self, _t: &str) -> Result<(), prismlink_host_core::HostError> {
            Ok(())
        }
    }

    #[test]
    fn socketpair_audio_drop_old_backpressure_and_graceful_degradation() {
        let rx = SocketpairAudioReceiver::new(AudioFrameDuration::Ms10);
        let frame_len = AudioFrameDuration::Ms10.frame_bytes_f32_le();
        assert_eq!(frame_len, 480 * 2 * 4);

        // Push 10 frames without consuming -> queue stays bounded at 4, 6 oldest dropped!
        for i in 0..10u32 {
            let mut raw = Vec::with_capacity(frame_len);
            let val = i as f32;
            for _ in 0..(480 * 2) {
                raw.extend_from_slice(&val.to_le_bytes());
            }
            rx.push_pcm_f32_le(&raw, i * 480).unwrap();
        }
        assert_eq!(rx.received_frames(), 10);
        assert_eq!(rx.dropped_old_frames(), 6);
        let first_popped = rx.pop_frame().unwrap();
        assert_eq!(first_popped.samples[0], 6.0);

        // Audio fault marks graceful degradation without panicking or affecting video
        rx.mark_degraded("CAPTURE_AUDIO_OUTPUT unavailable on emulator");
        assert!(rx.is_degraded());
        assert!(
            rx.degraded_reason()
                .unwrap()
                .contains("CAPTURE_AUDIO_OUTPUT")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_socketpair_streams_48khz_pcm_and_degrades_cleanly_on_eof() {
        use std::os::fd::AsRawFd;

        let (read_fd, write_fd) = create_nonblocking_audio_socketpair().unwrap();
        let rx = Arc::new(SocketpairAudioReceiver::new(AudioFrameDuration::Ms10));
        let task = rx.spawn_unix_fd_reader(read_fd);

        let frame_bytes = vec![0u8; AudioFrameDuration::Ms10.frame_bytes_f32_le()];
        let written = unsafe {
            libc::write(
                write_fd.as_raw_fd(),
                frame_bytes.as_ptr().cast(),
                frame_bytes.len(),
            )
        };
        assert_eq!(written as usize, frame_bytes.len());

        // Close write end to trigger EOF -> reader thread MUST exit promptly & mark degraded
        drop(write_fd);
        tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rx.received_frames(), 1);
        assert!(rx.is_degraded());
    }

    #[test]
    fn android_input_router_separates_root_physical_from_virtual_display_and_bridges_chinese() {
        let binder = Arc::new(RecordingBinderInput::new());
        let root_uinput = Arc::new(CountingRootUinput {
            key_hits: AtomicUsize::new(0),
        });

        let router = AndroidInputRouter::new(
            AndroidPrivilegeTier::Tier2Root,
            0,
            binder.clone(),
            Some(root_uinput.clone()),
        );

        // Physical display (0) on Tier 2 Root -> uses `/dev/uinput`!
        assert_eq!(
            router.current_route(0),
            InputRouteTarget::RootUinputPhysical
        );
        router.key_event(0x04, true).unwrap();
        assert_eq!(root_uinput.key_hits.load(Ordering::Acquire), 1);
        assert!(binder.keys.lock().unwrap().is_empty());

        // Independent VirtualDisplay (display_id = 5) on Tier 2 Root -> MUST route via Binder InputManager(5)!
        router.set_active_display_id(5);
        assert_eq!(
            router.current_route(5),
            InputRouteTarget::BinderInputManager { display_id: 5 }
        );
        router.key_event(0x04, true).unwrap();
        assert_eq!(root_uinput.key_hits.load(Ordering::Acquire), 1);
        assert_eq!(*binder.keys.lock().unwrap(), vec![(0x04, true, 5)]);

        // Chinese UTF-8 text injection: default clipboard + paste on active display_id=5
        router.inject_utf8_text("你好 PrismLink 2.0").unwrap();
        assert_eq!(
            *binder.pasted.lock().unwrap(),
            vec![("你好 PrismLink 2.0".to_owned(), 5)]
        );

        // Optional IME commitText extension path
        router.set_prefer_ime_commit(true);
        router.inject_utf8_text("中文直出").unwrap();
        assert_eq!(
            *binder.ime_commits.lock().unwrap(),
            vec!["中文直出".to_owned()]
        );
    }

    #[test]
    fn android_surface_video_pipeline_bridges_annex_b_packets_and_idr() {
        let cfg = StreamVideoConfig {
            display_id: 0,
            width: 1080,
            height: 2400,
            fps: 60,
            codec: VideoCodec::H264,
            chroma: ChromaSubsampling::Yuv420,
            color_space: ColorSpace::Bt709Sdr,
            target_bitrate_kbps: 12_000,
            intra_refresh: false,
            static_frame_downclock: true,
            constant_fps: false,
        };
        let display = DisplayInfo {
            display_id: 0,
            name: "Android Built-in Display".into(),
            width: 1080,
            height: 2400,
            refresh_mhz: 60_000,
            primary: true,
            hdr_capable: false,
            virtual_display: false,
        };
        let (mut pipe, ingress) = AndroidSurfaceVideoPipeline::new_pair(
            cfg,
            vec![display],
            Arc::new(NoopAndroidEncoderControl),
        );
        pipe.update_bitrate(18_000).unwrap();
        assert_eq!(ingress.target_bitrate_kbps(), 18_000);

        assert!(ingress.push_annex_b_packet(
            0,
            1,
            16_666,
            true,
            true,
            VideoCodec::H264,
            vec![0x00, 0x00, 0x00, 0x01, 0x65, 0x88],
        ));
        let step = pipe
            .step(std::time::Duration::from_millis(50), true)
            .unwrap();
        assert!(ingress.take_idr_requested());
        match step {
            PipelineStep::Encoded(pkt) => {
                assert_eq!(pkt.frame_id, 1);
                assert!(pkt.is_idr);
                assert!(!pkt.is_software_encoder);
            }
            other => panic!("expected Encoded packet, got {other:?}"),
        }
    }
}
