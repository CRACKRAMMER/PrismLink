package com.crackrammer.prismlink.host

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import android.system.StructPollfd
import android.view.Surface
import com.crackrammer.prismlink.daemon.IPrismLinkPrivileged
import com.crackrammer.prismlink.daemon.compat.AudioCaptureCompat
import com.crackrammer.prismlink.daemon.compat.PowerCompat
import uniffi.prismlink_client_ffi.AndroidHostMediaBridge
import uniffi.prismlink_client_ffi.PrismLinkAndroidHostServer
import java.io.ByteArrayOutputStream
import java.io.FileDescriptor
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

interface AndroidHostFrameSink {
    fun pushEncodedAnnexBFrame(
        streamId: UByte,
        frameId: UInt,
        captureTsUs: ULong,
        isIdr: Boolean,
        hasCodecConfig: Boolean,
        codec: String,
        payload: ByteArray,
    ): Boolean

    fun takeIdrRequested(): Boolean
    fun targetBitrateKbps(): UInt
    fun pushPcmF32LeFrame(rawLeBytes: ByteArray, timestamp48k: UInt)
    fun markAudioDegraded(reason: String)
    fun notifyCaptureFailed(reason: String)
    fun stopSink()
}

fun AndroidHostMediaBridge.asFrameSink(): AndroidHostFrameSink = object : AndroidHostFrameSink {
    override fun pushEncodedAnnexBFrame(
        streamId: UByte,
        frameId: UInt,
        captureTsUs: ULong,
        isIdr: Boolean,
        hasCodecConfig: Boolean,
        codec: String,
        payload: ByteArray,
    ): Boolean = this@asFrameSink.pushEncodedAnnexBFrame(
        streamId,
        frameId,
        captureTsUs,
        isIdr,
        hasCodecConfig,
        codec,
        payload,
    )

    override fun takeIdrRequested(): Boolean = this@asFrameSink.takeIdrRequested()
    override fun targetBitrateKbps(): UInt = this@asFrameSink.targetBitrateKbps()
    override fun pushPcmF32LeFrame(rawLeBytes: ByteArray, timestamp48k: UInt) {
        this@asFrameSink.pushPcmF32LeFrame(rawLeBytes, timestamp48k)
    }

    override fun markAudioDegraded(reason: String) {
        this@asFrameSink.markAudioDegraded(reason)
    }

    override fun notifyCaptureFailed(reason: String) {
        this@asFrameSink.stop()
    }

    override fun stopSink() {
        this@asFrameSink.stop()
    }
}

fun PrismLinkAndroidHostServer.asFrameSink(): AndroidHostFrameSink = object : AndroidHostFrameSink {
    override fun pushEncodedAnnexBFrame(
        streamId: UByte,
        frameId: UInt,
        captureTsUs: ULong,
        isIdr: Boolean,
        hasCodecConfig: Boolean,
        codec: String,
        payload: ByteArray,
    ): Boolean = this@asFrameSink.pushEncodedAnnexBFrame(
        streamId,
        frameId,
        captureTsUs,
        isIdr,
        hasCodecConfig,
        codec,
        payload,
    )

    override fun takeIdrRequested(): Boolean = this@asFrameSink.takeIdrRequested()
    override fun targetBitrateKbps(): UInt = this@asFrameSink.targetBitrateKbps()
    override fun pushPcmF32LeFrame(rawLeBytes: ByteArray, timestamp48k: UInt) {
        this@asFrameSink.pushPcmF32LeFrame(rawLeBytes, timestamp48k)
    }

    override fun markAudioDegraded(reason: String) {
        this@asFrameSink.markAudioDegraded(reason)
    }

    override fun notifyCaptureFailed(reason: String) {
        this@asFrameSink.notifyCaptureFailed(reason)
    }

    override fun stopSink() {
        // HostServer lifecycle outlives individual capture sessions
    }
}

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
    val actualWidth: Int = 0,
    val actualHeight: Int = 0,
)

/**
 * On-demand Android Host media pipeline (strictly idle with zero MediaCodec / VirtualDisplay
 * allocation until authorized by `OpenMediaSession`).
 *
 * Zero-copy dataflow:
 * - Main App creates `MediaCodec` (`KEY_LOW_LATENCY=1` + `KEY_REPEAT_PREVIOUS_FRAME_AFTER=100ms`
 *   so static screens never black-screen on initial connect or PLI recovery) + input `Surface`.
 * - Transfers `Surface` over Binder to `IPrismLinkPrivileged.createVirtualDisplay(...)`.
 * - Transfers non-blocking `SOCK_SEQPACKET` write FD to `IPrismLinkPrivileged.startAudioCapture(...)`.
 * - Audio failure gracefully degrades to video + input only without aborting the session.
 */
class AndroidHostPipeline(
    private val privileged: IPrismLinkPrivileged,
    private val bridge: AndroidHostFrameSink,
) {
    constructor(
        privileged: IPrismLinkPrivileged,
        mediaBridge: AndroidHostMediaBridge,
    ) : this(privileged, mediaBridge.asFrameSink())

    private val lifecycleLock = Any()
    private val running = AtomicBoolean(false)
    private val activeDisplayId = AtomicInteger(-1)
    private var encoder: MediaCodec? = null
    private var inputSurface: Surface? = null
    private var videoThread: Thread? = null
    private var audioReadPfd = AtomicReference<ParcelFileDescriptor?>(null)
    private var audioThread: Thread? = null
    private var dimmedPhysicalScreen = false

    fun activeDisplayId(): Int = activeDisplayId.get()

    fun start(config: AndroidHostSessionConfig): AndroidHostStartOutcome = synchronized(lifecycleLock) {
        stopLocked()
        // Align to 16-pixel macroblock boundaries for broad vendor hardware encoder compatibility
        val safeW = (config.width.coerceIn(320, 3840) and 15.inv()).coerceAtLeast(320)
        val safeH = (config.height.coerceIn(240, 3840) and 15.inv()).coerceAtLeast(240)

        val (activeCodec, activeSurface, actualMime, initError) = openEncoderWithFallback(
            requestedMime = config.codecMime,
            width = safeW,
            height = safeH,
            fps = config.fps,
            bitrateKbps = config.bitrateKbps,
        )
        if (activeCodec == null || activeSurface == null) {
            return@synchronized AndroidHostStartOutcome(
                started = false,
                displayId = -1,
                audioActive = false,
                audioDegradedReason = initError ?: "MediaCodec encoder init failed",
            )
        }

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
            return@synchronized AndroidHostStartOutcome(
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

        if (config.turnOffPhysicalScreen) {
            dimmedPhysicalScreen = runCatching {
                privileged.setPhysicalDisplayPowerMode(PowerCompat.POWER_MODE_OFF)
            }.getOrDefault(false)
        }

        // Start zero-copy MediaCodec Annex-B drain worker (single-threaded owner of `activeCodec`)
        videoThread = Thread({
            drainEncodedVideo(activeCodec, actualMime)
        }, "prismlink-android-video-enc").apply {
            isDaemon = true
            start()
        }

        // Start privileged CAPTURE_AUDIO_OUTPUT socketpair with mandatory fault isolation
        val (audioActive, audioReason) = startAudioSocketpairWithDegradation(config)
        AndroidHostStartOutcome(
            started = true,
            displayId = displayId,
            audioActive = audioActive,
            audioDegradedReason = audioReason,
            actualWidth = safeW,
            actualHeight = safeH,
        )
    }

    private data class EncoderOpenResult(
        val codec: MediaCodec?,
        val surface: Surface?,
        val actualMime: String,
        val error: String?,
    )

    private fun openEncoderWithFallback(
        requestedMime: String,
        width: Int,
        height: Int,
        fps: Int,
        bitrateKbps: Int,
    ): EncoderOpenResult {
        val mimesToTry = if (requestedMime == MediaFormat.MIMETYPE_VIDEO_HEVC) {
            listOf(MediaFormat.MIMETYPE_VIDEO_HEVC, MediaFormat.MIMETYPE_VIDEO_AVC)
        } else {
            listOf(requestedMime)
        }
        var lastError: String? = null
        for (mime in mimesToTry) {
            for (useLowLatency in listOf(true, false)) {
                var codec: MediaCodec? = null
                var surface: Surface? = null
                try {
                    val format = MediaFormat.createVideoFormat(mime, width, height).apply {
                        setInteger(
                            MediaFormat.KEY_COLOR_FORMAT,
                            MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface,
                        )
                        setInteger(MediaFormat.KEY_BIT_RATE, bitrateKbps * 1_000)
                        setInteger(MediaFormat.KEY_FRAME_RATE, fps)
                        setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
                        // CRITICAL: Repeat previous surface frame after 100ms of inactivity so
                        // static screens and PLI/IDR requests NEVER stall into permanent black screen!
                        setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000L)
                        setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                        setInteger(MediaFormat.KEY_PRIORITY, 0)
                        if (useLowLatency && android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.R) {
                            setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                        }
                    }
                    codec = MediaCodec.createEncoderByType(mime)
                    codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                    surface = codec.createInputSurface()
                    codec.start()
                    return EncoderOpenResult(codec, surface, mime, null)
                } catch (t: Throwable) {
                    lastError = "MediaCodec($mime, lowLatency=$useLowLatency) failed: ${t.message}"
                    runCatching { codec?.stop() }
                    runCatching { codec?.release() }
                    runCatching { surface?.release() }
                }
            }
        }
        return EncoderOpenResult(null, null, requestedMime, lastError)
    }

    private fun startAudioSocketpairWithDegradation(
        config: AndroidHostSessionConfig,
    ): Pair<Boolean, String?> {
        if (!config.enableAudioCapture) {
            return false to null
        }
        return try {
            // Strictly use SOCK_SEQPACKET | SOCK_NONBLOCK | SOCK_CLOEXEC so every PCM frame preserves
            // atomic 4-byte f32 boundaries AND both ends are non-blocking even on Android 10 (API 29)
            // where Os.fcntlInt is unavailable.
            val fd0 = FileDescriptor()
            val fd1 = FileDescriptor()
            val sockType = OsConstants.SOCK_SEQPACKET or LINUX_SOCK_NONBLOCK or LINUX_SOCK_CLOEXEC
            Os.socketpair(OsConstants.AF_UNIX, sockType, 0, fd0, fd1)
            var pfd0: ParcelFileDescriptor? = null
            var pfd1: ParcelFileDescriptor? = null
            try {
                pfd0 = ParcelFileDescriptor.dup(fd0)
                pfd1 = ParcelFileDescriptor.dup(fd1)
            } catch (t: Throwable) {
                runCatching { pfd0?.close() }
                runCatching { pfd1?.close() }
                throw t
            } finally {
                runCatching { Os.close(fd0) }
                runCatching { Os.close(fd1) }
            }
            val readEnd = pfd0!!
            val writeEnd = pfd1!!

            // Set O_NONBLOCK on readEnd so Os.poll + stop() ALWAYS wake within 50ms.
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                runCatching {
                    val flags = Os.fcntlInt(readEnd.fileDescriptor, OsConstants.F_GETFL, 0)
                    Os.fcntlInt(readEnd.fileDescriptor, OsConstants.F_SETFL, flags or OsConstants.O_NONBLOCK)
                }
            }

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
                audioReadPfd.getAndSet(readEnd)?.let { prev -> runCatching { prev.close() } }
                val frameBytes = AudioCaptureCompat.frameBytesForDurationMs(config.audioFrameDurationMs)
                val step48k = if (config.audioFrameDurationMs >= 20) 960u else 480u
                audioThread = Thread({
                    drainAudioSocketpair(readEnd, frameBytes, step48k)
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
    ) {
        val buf = ByteArray(frameBytes)
        var ts48k = 0u
        val fd = readEnd.fileDescriptor
        val pollFd = StructPollfd().apply {
            this.fd = fd
            this.events = OsConstants.POLLIN.toShort()
        }
        val pollArr = arrayOf(pollFd)
        try {
            while (running.get()) {
                pollFd.revents = 0
                val prc = try {
                    Os.poll(pollArr, 50)
                } catch (e: ErrnoException) {
                    if (e.errno == OsConstants.EINTR) continue
                    throw e
                }
                if (prc == 0) continue
                val revents = pollFd.revents.toInt()
                if ((revents and (OsConstants.POLLERR or OsConstants.POLLNVAL)) != 0) {
                    if (running.get()) {
                        bridge.markAudioDegraded("Privileged audio socketpair error; continuing in video+input-only mode")
                    }
                    return
                }
                val n = try {
                    Os.read(fd, buf, 0, frameBytes)
                } catch (e: ErrnoException) {
                    if (e.errno == OsConstants.EAGAIN || e.errno == OsConstants.EINTR) continue
                    throw e
                }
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
        } catch (t: Throwable) {
            if (running.get()) {
                bridge.markAudioDegraded(
                    "Audio socketpair runtime fault (${t.message}); degraded to video+input-only",
                )
            }
        } finally {
            // Single-owner atomic FD close so drainAudioSocketpair and stopLocked never double-close.
            if (audioReadPfd.compareAndSet(readEnd, null)) {
                runCatching { readEnd.close() }
            }
        }
    }

    private fun drainEncodedVideo(codec: MediaCodec, codecMime: String) {
        val info = MediaCodec.BufferInfo()
        var frameId = 0u
        var lastBitrate = bridge.targetBitrateKbps()
        var cachedCodecConfig: ByteArray? = null
        val isHevc = codecMime == MediaFormat.MIMETYPE_VIDEO_HEVC
        val codecTag = if (isHevc) "hevc" else "h264"

        try {
            while (running.get()) {
                if (bridge.takeIdrRequested()) {
                    val b = Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) }
                    codec.setParameters(b)
                }
                val desiredBitrate = bridge.targetBitrateKbps()
                if (desiredBitrate > 0u && desiredBitrate != lastBitrate) {
                    lastBitrate = desiredBitrate
                    val b = Bundle().apply {
                        putInt(
                            MediaCodec.PARAMETER_KEY_VIDEO_BITRATE,
                            desiredBitrate.toInt().coerceIn(500, 150_000) * 1_000,
                        )
                    }
                    codec.setParameters(b)
                }

                val outIdx = codec.dequeueOutputBuffer(info, 10_000L)
                if (outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    val csd = extractCsdFromFormat(codec.outputFormat)
                    if (csd != null && csd.isNotEmpty()) {
                        cachedCodecConfig = csd
                    }
                    continue
                }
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
                            if (isConfig && isIdr) {
                                // Some hardware encoders coalesce SPS/PPS + IDR into one buffer.
                                // Extract leading parameter-set NALUs so later PLI/IDR frames stay decodable.
                                extractLeadingConfigNalus(bytes, isHevc)?.let { extracted ->
                                    cachedCodecConfig = extracted
                                }
                            }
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
                    codec.releaseOutputBuffer(outIdx, false)
                }
            }
        } catch (t: Throwable) {
            if (running.get()) {
                running.set(false)
                bridge.notifyCaptureFailed("Android MediaCodec error: ${t.message ?: t.javaClass.simpleName}")
            }
        }
    }

    fun setPhysicalScreenOff(off: Boolean): Boolean = synchronized(lifecycleLock) {
        if (!running.get()) return@synchronized false
        val mode = if (off) PowerCompat.POWER_MODE_OFF else PowerCompat.POWER_MODE_NORMAL
        val ok = runCatching { privileged.setPhysicalDisplayPowerMode(mode) }.getOrDefault(false)
        if (ok) {
            dimmedPhysicalScreen = off
        }
        ok
    }

    fun setAudioCaptureEnabled(enabled: Boolean, frameDurationMs: Int = 10): Pair<Boolean, String?> =
        synchronized(lifecycleLock) {
            if (!running.get()) return@synchronized (false to null)
            if (!enabled) {
                runCatching { privileged.stopAudioCapture() }
                val aThread = audioThread
                audioThread = null
                aThread?.interrupt()
                if (aThread != null && aThread !== Thread.currentThread()) {
                    runCatching { aThread.join(400L) }
                }
                audioReadPfd.getAndSet(null)?.let { pfd -> runCatching { pfd.close() } }
                return@synchronized (false to null)
            }
            if (audioThread != null && audioReadPfd.get() != null) {
                return@synchronized (true to null)
            }
            startAudioSocketpairWithDegradation(
                AndroidHostSessionConfig(
                    enableAudioCapture = true,
                    audioFrameDurationMs = frameDurationMs,
                ),
            )
        }

    fun stop() = synchronized(lifecycleLock) {
        stopLocked()
    }

    private fun stopLocked() {
        running.set(false)
        runCatching { privileged.stopAudioCapture() }
        val aThread = audioThread
        audioThread = null
        aThread?.interrupt()
        if (aThread != null && aThread !== Thread.currentThread()) {
            runCatching { aThread.join(500L) }
        }
        audioReadPfd.getAndSet(null)?.let { pfd -> runCatching { pfd.close() } }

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
        videoThread = null
        vThread?.interrupt()
        if (vThread != null && vThread !== Thread.currentThread()) {
            runCatching { vThread.join(500L) }
        }
        val enc = encoder
        encoder = null
        runCatching { enc?.stop() }
        runCatching { enc?.release() }
        val surf = inputSurface
        inputSurface = null
        runCatching { surf?.release() }
        bridge.stopSink()
    }

    companion object {
        // Universal Linux ABI flags on arm64/x86_64/arm/x86 (octal 04000 / 02000000).
        private const val LINUX_SOCK_NONBLOCK = 0x800
        private const val LINUX_SOCK_CLOEXEC = 0x80000

        private fun extractCsdFromFormat(fmt: MediaFormat): ByteArray? {
            val out = ByteArrayOutputStream()
            for (key in listOf("csd-0", "csd-1", "csd-2")) {
                val bb: ByteBuffer = runCatching { fmt.getByteBuffer(key) }.getOrNull() ?: continue
                val dup = bb.duplicate()
                val arr = ByteArray(dup.remaining())
                dup.get(arr)
                if (arr.isNotEmpty()) {
                    out.write(arr)
                }
            }
            val res = out.toByteArray()
            return if (res.isNotEmpty()) res else null
        }

        /**
         * Extract leading Annex-B parameter-set NALUs (H.264 SPS=7/PPS=8; HEVC VPS=32/SPS=33/PPS=34)
         * from a combined config+IDR access unit so subsequent IDR frames remain self-decodable.
         */
        internal fun extractLeadingConfigNalus(data: ByteArray, isHevc: Boolean): ByteArray? {
            val starts = ArrayList<Pair<Int, Int>>() // (startCodePos, headerPos)
            var i = 0
            while (i + 3 < data.size) {
                if (data[i].toInt() == 0 && data[i + 1].toInt() == 0) {
                    if (data[i + 2].toInt() == 1) {
                        starts.add(i to (i + 3))
                        i += 3
                        continue
                    } else if (i + 4 < data.size && data[i + 2].toInt() == 0 && data[i + 3].toInt() == 1) {
                        starts.add(i to (i + 4))
                        i += 4
                        continue
                    }
                }
                i += 1
            }
            if (starts.isEmpty()) return null
            val out = ByteArrayOutputStream()
            for (idx in starts.indices) {
                val (scPos, hdrPos) = starts[idx]
                if (hdrPos >= data.size) break
                val endPos = if (idx + 1 < starts.size) starts[idx + 1].first else data.size
                val b = data[hdrPos].toInt() and 0xFF
                val isParamSet = if (isHevc) {
                    val naluType = (b ushr 1) and 0x3F
                    naluType == 32 || naluType == 33 || naluType == 34
                } else {
                    val naluType = b and 0x1F
                    naluType == 7 || naluType == 8
                }
                if (isParamSet) {
                    out.write(data, scPos, endPos - scPos)
                }
            }
            val res = out.toByteArray()
            return if (res.isNotEmpty()) res else null
        }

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
