use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Driverless local ASR engine interface: converts locally captured 16 kHz mono PCM speech
/// into UTF-8 text to inject directly into the remote Host's focused window via `AsrTextInject`.
pub trait LocalAsrEngine: Send + Sync {
    fn engine_name(&self) -> &str;
    fn transcribe_16k_mono(&self, pcm_16k: &[f32]) -> Result<String, String>;
}

/// Decimate 48 kHz mono f32 audio to 16 kHz mono f32 (3-tap box anti-alias filter).
pub fn resample_48k_to_16k_mono(pcm_48k: &[f32]) -> Vec<f32> {
    pcm_48k
        .as_chunks::<3>()
        .0
        .iter()
        .map(|c| ((c[0] + c[1] + c[2]) * (1.0 / 3.0)).clamp(-1.0, 1.0))
        .collect()
}

/// Simple energy-based Voice Activity Detector (VAD) utterance segmenter for local ASR dictation.
pub struct VoiceSegmenter {
    threshold_rms: f32,
    silence_hangover_frames: usize,
    max_utterance_samples_16k: usize,
    in_speech: bool,
    silent_frames: usize,
    rem_48k: Vec<f32>,
    buffer_16k: Vec<f32>,
}

impl VoiceSegmenter {
    pub fn new() -> Self {
        Self {
            threshold_rms: 0.015,
            silence_hangover_frames: 40, // 400ms trailing silence @ 10ms frames
            max_utterance_samples_16k: 16_000 * 15, // 15s cap per utterance
            in_speech: false,
            silent_frames: 0,
            rem_48k: Vec::with_capacity(4),
            buffer_16k: Vec::with_capacity(16_000 * 4),
        }
    }

    /// Push a 48 kHz mono chunk (preserving `<3`-sample decimation remainders across calls);
    /// returns `Some(utterance_16k)` when an utterance completes.
    pub fn push_48k(&mut self, pcm_48k: &[f32]) -> Option<Vec<f32>> {
        if pcm_48k.is_empty() {
            return None;
        }
        let chunk_16k = if self.rem_48k.is_empty() {
            let usable = (pcm_48k.len() / 3) * 3;
            let out = resample_48k_to_16k_mono(&pcm_48k[..usable]);
            self.rem_48k.extend_from_slice(&pcm_48k[usable..]);
            out
        } else {
            let mut combined = Vec::with_capacity(self.rem_48k.len() + pcm_48k.len());
            combined.extend_from_slice(&self.rem_48k);
            combined.extend_from_slice(pcm_48k);
            self.rem_48k.clear();
            let usable = (combined.len() / 3) * 3;
            let out = resample_48k_to_16k_mono(&combined[..usable]);
            self.rem_48k.extend_from_slice(&combined[usable..]);
            out
        };
        if chunk_16k.is_empty() {
            return None;
        }
        let rms = (chunk_16k.iter().map(|s| s * s).sum::<f32>() / chunk_16k.len() as f32).sqrt();
        if rms >= self.threshold_rms {
            self.in_speech = true;
            self.silent_frames = 0;
            self.buffer_16k.extend_from_slice(&chunk_16k);
        } else if self.in_speech {
            self.silent_frames += 1;
            self.buffer_16k.extend_from_slice(&chunk_16k);
            if self.silent_frames >= self.silence_hangover_frames {
                return self.flush();
            }
        }
        if self.buffer_16k.len() >= self.max_utterance_samples_16k {
            return self.flush();
        }
        None
    }

    pub fn flush(&mut self) -> Option<Vec<f32>> {
        self.in_speech = false;
        self.silent_frames = 0;
        self.rem_48k.clear();
        if self.buffer_16k.len() < 1600 {
            self.buffer_16k.clear();
            return None;
        }
        Some(std::mem::take(&mut self.buffer_16k))
    }
}

impl Default for VoiceSegmenter {
    fn default() -> Self {
        Self::new()
    }
}

/// RAII temporary WAV file strictly created with `0600` permissions (Unix) and unconditionally
/// deleted on `Drop` (including error/panic paths) to protect microphone recording privacy.
struct PrivateTempWav {
    path: PathBuf,
}

impl PrivateTempWav {
    fn write_16k_mono_pcm(pcm_16k: &[f32]) -> Result<Self, String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("prismlink-asr-{pid}-{nanos}.wav"));

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        let mut file = opts
            .open(&path)
            .map_err(|e| format!("failed to create private 0600 ASR temp WAV: {e}"))?;
        let guard = Self { path };

        let data_bytes = (pcm_16k.len() * 2) as u32;
        let riff_size = 36u32.saturating_add(data_bytes);

        let mut header = [0u8; 44];
        header[0..4].copy_from_slice(b"RIFF");
        header[4..8].copy_from_slice(&riff_size.to_le_bytes());
        header[8..12].copy_from_slice(b"WAVE");
        header[12..16].copy_from_slice(b"fmt ");
        header[16..20].copy_from_slice(&16u32.to_le_bytes()); // PCM chunk size
        header[20..22].copy_from_slice(&1u16.to_le_bytes()); // AudioFormat = PCM
        header[22..24].copy_from_slice(&1u16.to_le_bytes()); // Channels = 1
        header[24..28].copy_from_slice(&16_000u32.to_le_bytes()); // SampleRate = 16000
        header[28..32].copy_from_slice(&(16_000u32 * 2).to_le_bytes()); // ByteRate
        header[32..34].copy_from_slice(&2u16.to_le_bytes()); // BlockAlign
        header[34..36].copy_from_slice(&16u16.to_le_bytes()); // BitsPerSample
        header[36..40].copy_from_slice(b"data");
        header[40..44].copy_from_slice(&data_bytes.to_le_bytes());

        file.write_all(&header)
            .map_err(|e| format!("write WAV header failed: {e}"))?;
        let mut pcm_bytes = Vec::with_capacity(pcm_16k.len() * 2);
        for &s in pcm_16k {
            let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            pcm_bytes.extend_from_slice(&v.to_le_bytes());
        }
        file.write_all(&pcm_bytes)
            .map_err(|e| format!("write WAV samples failed: {e}"))?;
        file.flush().map_err(|e| format!("flush WAV failed: {e}"))?;
        Ok(guard)
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PrivateTempWav {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Parse an argv template string cleanly WITHOUT invoking any shell (`sh -c` is strictly forbidden!).
/// Supports single/double quoted arguments so paths with spaces work safely.
pub fn parse_safe_argv_template(template: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in template.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if ch.is_whitespace() && !in_single && !in_double {
            if !cur.is_empty() {
                args.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if in_single || in_double {
        return Err("unterminated quote in PRISMLINK_ASR_CMD".into());
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    if args.is_empty() {
        return Err("PRISMLINK_ASR_CMD cannot be empty".into());
    }
    Ok(args)
}

/// Subprocess-backed local ASR engine (e.g. `whisper-cli -m /path/ggml-base.bin -f {wav} -nt`).
///
/// Security & Privacy invariants:
/// - NEVER executes `sh -c`! Directly invokes `Command::new(program).args(...)` substituting `{wav}`.
/// - Writes temporary 16 kHz mono WAV strictly with `0600` permissions and removes it immediately
///   via `PrivateTempWav::drop` regardless of success or error.
pub struct SubprocessLocalAsrEngine {
    program: String,
    arg_templates: Vec<String>,
    label: String,
}

impl SubprocessLocalAsrEngine {
    pub fn from_env() -> Option<Result<Self, String>> {
        let raw = std::env::var("PRISMLINK_ASR_CMD").ok()?;
        if raw.trim().is_empty() {
            return None;
        }
        Some(Self::from_template(&raw))
    }

    pub fn from_template(template: &str) -> Result<Self, String> {
        let mut tokens = parse_safe_argv_template(template)?;
        let program = tokens.remove(0);
        let label = format!("local-asr({program})");
        Ok(Self {
            program,
            arg_templates: tokens,
            label,
        })
    }
}

impl LocalAsrEngine for SubprocessLocalAsrEngine {
    fn engine_name(&self) -> &str {
        &self.label
    }

    fn transcribe_16k_mono(&self, pcm_16k: &[f32]) -> Result<String, String> {
        if pcm_16k.is_empty() {
            return Ok(String::new());
        }
        let temp_wav = PrivateTempWav::write_16k_mono_pcm(pcm_16k)?;
        let wav_str = temp_wav.path().to_string_lossy().into_owned();

        let mut has_placeholder = false;
        let mut resolved_args = Vec::with_capacity(self.arg_templates.len() + 1);
        for arg in &self.arg_templates {
            if arg.contains("{wav}") {
                has_placeholder = true;
                resolved_args.push(arg.replace("{wav}", &wav_str));
            } else {
                resolved_args.push(arg.clone());
            }
        }
        if !has_placeholder {
            resolved_args.push(wav_str);
        }

        let mut child = Command::new(&self.program)
            .args(&resolved_args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to launch local ASR '{}': {e}", self.program))?;

        // Drain stdout & stderr concurrently on bounded reader threads (max 256 KiB each)
        // so verbose ASR binaries can never deadlock on the 64 KiB OS pipe buffer (R2-L2).
        const MAX_PIPE_BYTES: u64 = 256 * 1024;
        let stdout_handle = child.stdout.take().map(|out| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = std::io::Read::read_to_end(
                    &mut std::io::Read::take(out, MAX_PIPE_BYTES),
                    &mut buf,
                );
                buf
            })
        });
        let stderr_handle = child.stderr.take().map(|err| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = std::io::Read::read_to_end(
                    &mut std::io::Read::take(err, MAX_PIPE_BYTES),
                    &mut buf,
                );
                buf
            })
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        if let Some(h) = stdout_handle {
                            let _ = h.join();
                        }
                        if let Some(h) = stderr_handle {
                            let _ = h.join();
                        }
                        return Err(format!(
                            "local ASR '{}' timed out after 30s and was terminated",
                            self.program
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    return Err(format!("local ASR '{}' wait failed: {e}", self.program));
                }
            }
        };

        let stdout_buf = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let stderr_buf = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        // `temp_wav` drops automatically at end of scope (including on timeout/error above!)

        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr_buf);
            return Err(format!(
                "local ASR '{}' exited with {}: {}",
                self.program,
                status,
                stderr.trim()
            ));
        }
        Ok(String::from_utf8_lossy(&stdout_buf).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asr_safe_argv_template_no_shell_and_0600_wav_cleanup() {
        let argv = parse_safe_argv_template(
            "whisper-cli -m \"/opt/models/my model.bin\" -f {wav} --no-timestamps",
        )
        .unwrap();
        assert_eq!(
            argv,
            vec![
                "whisper-cli",
                "-m",
                "/opt/models/my model.bin",
                "-f",
                "{wav}",
                "--no-timestamps"
            ]
        );

        // Verify 0600 permission & guaranteed RAII deletion of temp WAV
        let wav_path;
        {
            let tmp = PrivateTempWav::write_16k_mono_pcm(&[0.0, 0.25, -0.25, 0.5]).unwrap();
            wav_path = tmp.path().to_path_buf();
            assert!(wav_path.exists());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&wav_path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "ASR temp WAV must strictly be 0600");
            }
        }
        assert!(
            !wav_path.exists(),
            "ASR temp WAV must be immediately deleted on Drop"
        );
    }

    #[test]
    fn voice_segmenter_detects_speech_and_flushes_on_silence() {
        let mut seg = VoiceSegmenter::new();
        // 150ms of active speech (15 frames * 480 samples @ 48kHz)
        let speech = vec![0.25f32; 480];
        for _ in 0..15 {
            assert!(seg.push_48k(&speech).is_none());
        }
        // Trailing silence triggers utterance completion
        let silence = vec![0.0f32; 480];
        let mut emitted = None;
        for _ in 0..45 {
            if let Some(u) = seg.push_48k(&silence) {
                emitted = Some(u);
                break;
            }
        }
        let utt = emitted.expect("expected VAD utterance emission after hangover silence");
        assert!(utt.len() >= 15 * 160);
    }

    #[test]
    fn voice_segmenter_preserves_non_multiple_of_three_sample_remainders() {
        let mut seg = VoiceSegmenter::new();
        // Feed 150ms of speech in chunks of 100 samples (100 % 3 == 1!) -> total 7200 samples = 2400 @ 16kHz.
        let chunk = vec![0.25f32; 100];
        for _ in 0..72 {
            let _ = seg.push_48k(&chunk);
        }
        let silence = vec![0.0f32; 480];
        let mut emitted = None;
        for _ in 0..45 {
            if let Some(u) = seg.push_48k(&silence) {
                emitted = Some(u);
                break;
            }
        }
        let utt = emitted.expect("expected utterance with misaligned 100-sample chunks");
        assert!(
            utt.len() >= 2400,
            "3:1 decimation must preserve remainder samples without dropping (got {})",
            utt.len()
        );
    }
}
