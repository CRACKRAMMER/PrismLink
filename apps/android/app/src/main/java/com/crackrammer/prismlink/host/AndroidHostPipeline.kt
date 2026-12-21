package com.crackrammer.prismlink.host

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.system.Os
import android.system.OsConstants
import android.view.Surface
import com.crackrammer.prismlink.daemon.IPrismLinkPrivileged
import com.crackrammer.prismlink.daemon.compat.AudioCaptureCompat
import com.crackrammer.prismlink.daemon.compat.PowerCompat
import uniffi.prismlink_client_ffi.AndroidHostMediaBridge
import java.io.FileDescriptor
import java.io.FileInputStream
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

data class AndroidHostSessionConfig(
    val width: Int = 1080,
    val height: Int = 2400,
    val densityDpi: Int = 420,
    val fps: Int = 60,
    val bitrateKbps: Int = 12_000,
    val codecMime: String = MediaFormat.MIMETYPE_VIDEO_AVC,
    val independentVirtualDisplay: Boolean = false,
    val turnOffPhysicalScreen: Boolean = false,
    val enableAudioCapture: Boolean = true,
    val audioFrameDurationMs: Int = 10,
)

data class AndroidHostStartOutcome(
    val started: Boolean,
    val displayId: Int,
    val audioActive: Boolean,
    val audioDegradedReason: String?,
)

/**
 * On-demand Android Host media pipeline (strictly idle with zero MediaCodec / VirtualDisplay
 * allocation until authorized by `OpenMediaSession`).
 *
 * Zero-copy dataflow:
 * - Main App creates `MediaCodec` (`KEY_LOW_LATENCY=1`) + input `Surface`.
 * - Transfers `Surface` over Binder to `IPrismLinkPrivileged.createVirtualDisplay(...)`.
 * - Transfers non-blocking `socketpair` write FD to `IPrismLinkPrivileged.startAudioCapture(...)`.
 * - Audio failure gracefully degrades to video + input only without aborting the session.
 */
class AndroidHostPipeline(
    private val privileged: IPrismLinkPrivileged,
    private val bridge: AndroidHostMediaBridge,
) {
    private val running = AtomicBoolean(false)
    private val activeDisplayId = AtomicInteger(-1)
    private var encoder: MediaCodec? = null
    private var inputSurface: Surface? = null
    private var videoThread: Thread? = null
    private var audioReadPfd: ParcelFileDescriptor? = null
    private var audioThread: Thread? = null
    private var dimmedPhysicalScreen = false

    fun activeDisplayId(): Int = activeDisplayId.get()

    fun start(config: AndroidHostSessionConfig): AndroidHostStartOutcome {
        stop()
        val safeW = config.width.coerceIn(320, 3840) and 1.inv()
        val safeH = config.height.coerceIn(240, 3840) and 1.inv()

        val format = MediaFormat.createVideoFormat(config.codecMime, safeW, safeH).apply {
            setInteger(
                MediaFormat.KEY_COLOR_FORMAT,
                MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface,
            )
            setInteger(MediaFormat.KEY_BIT_RATE, config.bitrateKbps * 1_000)
            setInteger(MediaFormat.KEY_FRAME_RATE, config.fps)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
            setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            setInteger(MediaFormat.KEY_PRIORITY, 0)
        }

        var codec: MediaCodec? = null
        var surface: Surface? = null
        try {
            codec = MediaCodec.createEncoderByType(config.codecMime)
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            surface = codec.createInputSurface()
            codec.start()
        } catch (t: Throwable) {
            runCatching { codec?.stop() }
            runCatching { codec?.release() }
            runCatching { surface?.release() }
            return AndroidHostStartOutcome(
                started = false,
                displayId = -1,
                audioActive = false,
                audioDegradedReason = "MediaCodec encoder init failed: ${t.message}",
            )
        }
        val activeCodec = codec!!
        val activeSurface = surface!!

        val displayName = if (config.independentVirtualDisplay) {
            "PrismLinkVirtualDisplay"
        } else {
            "PrismLinkMirror"
        }
        val displayId = runCatching {
            privileged.createVirtualDisplay(
                displayName,
                safeW,
                safeH,
                config.densityDpi,
                activeSurface,
                config.independentVirtualDisplay,
            )
        }.getOrDefault(-1)

        if (displayId < 0) {
            runCatching { activeCodec.stop() }
            runCatching { activeCodec.release() }
            runCatching { activeSurface.release() }
            return AndroidHostStartOutcome(
                started = false,
                displayId = -1,
                audioActive = false,
                audioDegradedReason = "privileged createVirtualDisplay failed",
            )
        }

        encoder = activeCodec
        inputSurface = activeSurface
        activeDisplayId.set(displayId)
        running.set(true)

        if (config.independentVirtualDisplay && config.turnOffPhysicalScreen) {
            dimmedPhysicalScreen = runCatching {
                privileged.setPhysicalDisplayPowerMode(PowerCompat.POWER_MODE_OFF)
            }.getOrDefault(false)
        }

        // Start zero-copy MediaCodec Annex-B drain worker
        videoThread = Thread({
            drainEncodedVideo(activeCodec, config.codecMime)
        }, "prismlink-android-video-enc").apply {
            isDaemon = true
            start()
        }

        // Start privileged CAPTURE_AUDIO_OUTPUT socketpair with mandatory fault isolation
        val (audioActive, audioReason) = startAudioSocketpairWithDegradation(config)
        return AndroidHostStartOutcome(
            started = true,
            displayId = displayId,
            audioActive = audioActive,
            audioDegradedReason = audioReason,
        )
    }

    private fun startAudioSocketpairWithDegradation(
        config: AndroidHostSessionConfig,
    ): Pair<Boolean, String?> {
        if (!config.enableAudioCapture) {
            return false to null
        }
        return try {
            // Prefer SOCK_SEQPACKET via public Os.socketpair so every PCM frame is delivered atomically
            var isSeqPacket = true
            val pair = try {
                val fd0 = FileDescriptor()
                val fd1 = FileDescriptor()
                Os.socketpair(OsConstants.AF_UNIX, OsConstants.SOCK_SEQPACKET, 0, fd0, fd1)
                try {
                    arrayOf(ParcelFileDescriptor.dup(fd0), ParcelFileDescriptor.dup(fd1))
                } finally {
                    runCatching { Os.close(fd0) }
                    runCatching { Os.close(fd1) }
                }
            } catch (_: Throwable) {
                isSeqPacket = false
                ParcelFileDescriptor.createSocketPair()
            }
            val readEnd = pair[0]
            val writeEnd = pair[1]
            val ok = try {
                privileged.startAudioCapture(
                    writeEnd,
                    AudioCaptureCompat.TARGET_SAMPLE_RATE_HZ,
                    config.audioFrameDurationMs,
                )
            } finally {
                // Close our duplicate handle of writeEnd after Binder handoff
                runCatching { writeEnd.close() }
            }
            if (!ok) {
                runCatching { readEnd.close() }
                val reason = "CAPTURE_AUDIO_OUTPUT rejected; continuing in video+input-only mode"
                bridge.markAudioDegraded(reason)
                false to reason
            } else {
                audioReadPfd = readEnd
                val frameBytes = AudioCaptureCompat.frameBytesForDurationMs(config.audioFrameDurationMs)
                val step48k = if (config.audioFrameDurationMs >= 20) 960u else 480u
                audioThread = Thread({
                    drainAudioSocketpair(readEnd, frameBytes, step48k, isSeqPacket)
                }, "prismlink-android-audio-rx").apply {
                    isDaemon = true
                    start()
                }
                true to null
            }
        } catch (t: Throwable) {
            val reason = "Android audio socketpair init error (${t.message}); degraded to video+input-only"
            bridge.markAudioDegraded(reason)
            false to reason
        }
    }

    private fun drainAudioSocketpair(
        readEnd: ParcelFileDescriptor,
        frameBytes: Int,
        step48k: UInt,
        isSeqPacket: Boolean,
    ) {
        val buf = ByteArray(frameBytes)
        var ts48k = 0u
        try {
            if (isSeqPacket) {
                val fd = readEnd.fileDescriptor
                while (running.get()) {
                    val n = Os.read(fd, buf, 0, frameBytes)
                    if (n <= 0) {
                        if (running.get()) {
                            bridge.markAudioDegraded(
                                "Privileged audio socketpair EOF; continuing in video+input-only mode",
                            )
                        }
                        return
                    }
                    if (n == frameBytes) {
                        runCatching { bridge.pushPcmF32LeFrame(buf.copyOf(), ts48k) }
                        ts48k += step48k
                    }
                }
            } else {
                FileInputStream(readEnd.fileDescriptor).use { input ->
                    while (running.get()) {
                        var offset = 0
                        while (offset < frameBytes && running.get()) {
                            val n = input.read(buf, offset, frameBytes - offset)
                            if (n <= 0) {
                                if (running.get()) {
                                    bridge.markAudioDegraded(
                                        "Privileged audio socketpair EOF; continuing in video+input-only mode",
                                    )
                                }
                                return
                            }
                            offset += n
                        }
                        if (offset == frameBytes) {
                            runCatching { bridge.pushPcmF32LeFrame(buf.copyOf(), ts48k) }
                            ts48k += step48k
                        }
                    }
                }
            }
        } catch (t: Throwable) {
            if (running.get()) {
                bridge.markAudioDegraded(
                    "Audio socketpair runtime fault (${t.message}); degraded to video+input-only",
                )
            }
        } finally {
            runCatching { readEnd.close() }
        }
    }

    private fun drainEncodedVideo(codec: MediaCodec, codecMime: String) {
        val info = MediaCodec.BufferInfo()
        var frameId = 0u
        var lastBitrate = bridge.targetBitrateKbps()
        var cachedCodecConfig: ByteArray? = null
        val codecTag = if (codecMime == MediaFormat.MIMETYPE_VIDEO_HEVC) "hevc" else "h264"

        while (running.get()) {
            if (bridge.takeIdrRequested()) {
                val b = Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) }
                runCatching { codec.setParameters(b) }
            }
            val desiredBitrate = bridge.targetBitrateKbps()
            if (desiredBitrate > 0u && desiredBitrate != lastBitrate) {
                lastBitrate = desiredBitrate
                val b = Bundle().apply {
                    putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, desiredBitrate.toInt() * 1_000)
                }
                runCatching { codec.setParameters(b) }
            }

            val outIdx = runCatching { codec.dequeueOutputBuffer(info, 10_000L) }.getOrDefault(-1)
            if (outIdx >= 0) {
                val outBuf = codec.getOutputBuffer(outIdx)
                if (outBuf != null && info.size > 0) {
                    val bytes = ByteArray(info.size)
                    outBuf.position(info.offset)
                    outBuf.limit(info.offset + info.size)
                    outBuf.get(bytes)
                    val isConfig = (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
                    val isIdr = (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0
                    if (isConfig && !isIdr) {
                        // Cache SPS/PPS/VPS CSD so every subsequent IDR frame is self-decodable
                        cachedCodecConfig = bytes
                    } else {
                        val csd = if (isIdr) cachedCodecConfig else null
                        val payload = if (csd != null && !isConfig) csd + bytes else bytes
                        frameId += 1u
                        bridge.pushEncodedAnnexBFrame(
                            streamId = 0u,
                            frameId = frameId,
                            captureTsUs = info.presentationTimeUs.coerceAtLeast(0L).toULong(),
                            isIdr = isIdr,
                            hasCodecConfig = isConfig || csd != null,
                            codec = codecTag,
                            payload = payload,
                        )
                    }
                }
                runCatching { codec.releaseOutputBuffer(outIdx, false) }
            }
        }
    }

    fun stop() {
        running.set(false)
        runCatching { privileged.stopAudioCapture() }
        runCatching { audioReadPfd?.close() }
        audioReadPfd = null
        val aThread = audioThread
        aThread?.interrupt()
        if (aThread != null && aThread !== Thread.currentThread()) {
            runCatching { aThread.join(500L) }
        }
        audioThread = null

        val did = activeDisplayId.getAndSet(-1)
        if (did >= 0) {
            runCatching { privileged.releaseVirtualDisplay(did) }
        }
        if (dimmedPhysicalScreen) {
            dimmedPhysicalScreen = false
            runCatching { privileged.setPhysicalDisplayPowerMode(PowerCompat.POWER_MODE_NORMAL) }
        }

        // Wait for video drain thread to exit BEFORE calling MediaCodec.stop()/release()!
        val vThread = videoThread
        vThread?.interrupt()
        if (vThread != null && vThread !== Thread.currentThread()) {
            runCatching { vThread.join(500L) }
        }
        videoThread = null
        runCatching { encoder?.stop() }
        runCatching { encoder?.release() }
        encoder = null
        runCatching { inputSurface?.release() }
        inputSurface = null
        bridge.stop()
    }

    companion object {
        /**
         * Pure helper validating RFC Decision 4/5 graceful degradation policy:
         * audio init failure NEVER aborts a started video+input session.
         */
        fun resolveStartOutcome(
            displayId: Int,
            audioRequested: Boolean,
            audioStarted: Boolean,
        ): AndroidHostStartOutcome {
            if (displayId < 0) {
                return AndroidHostStartOutcome(false, -1, false, "display creation failed")
            }
            val degradedReason = if (audioRequested && !audioStarted) {
                "Audio capture unavailable; session active in video+input-only mode"
            } else {
                null
            }
            return AndroidHostStartOutcome(
                started = true,
                displayId = displayId,
                audioActive = audioRequested && audioStarted,
                audioDegradedReason = degradedReason,
            )
        }
    }
}
