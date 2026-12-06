package com.crackrammer.prismlink

import android.media.MediaCodec
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.util.Log
import android.view.Surface

/**
 * Hardware zero-copy Android MediaCodec video decoder outputting directly to a SurfaceView Surface.
 *
 * Thread-safe against concurrent `surfaceDestroyed()` teardown (fixes R2-H2), gates delta frames
 * until an initial IDR/SPS/PPS sync point arrives, automatically reconfigures `MediaCodec` when
 * the Host dynamically changes stream resolution, and falls back to software Codec2 if a hardware
 * or emulator Codec2 implementation stalls with zero rendered output frames.
 */
class LowLatencyVideoDecoder(
    private val surface: Surface,
    private var codecName: String,
    initialWidth: Int,
    initialHeight: Int,
    private val onRequestIdr: ((String) -> Unit)? = null,
) {
    private val lock = Any()
    private var codec: MediaCodec? = null
    private val bufferInfo = MediaCodec.BufferInfo()
    private var started = false
    private var curWidth: Int = initialWidth.coerceIn(640, 3840)
    private var curHeight: Int = initialHeight.coerceIn(360, 2160)
    private var awaitingIdr: Boolean = true
    private var skippedPreIdrFrames: Long = 0
    private var forceSoftwareFallback: Boolean = false
    private var queuedCount: Long = 0
    private var renderedCount: Long = 0
    private var noInputCount: Long = 0

    fun start() {
        synchronized(lock) {
            startLocked(curWidth, curHeight)
        }
    }

    fun reset(newCodecName: String = codecName) {
        synchronized(lock) {
            codecName = newCodecName
            forceSoftwareFallback = false
            runCatching { startLocked(curWidth, curHeight) }
                .onFailure { err ->
                    Log.w(TAG, "Reset MediaCodec($newCodecName) failed (${err.message}); trying SW")
                    forceSoftwareFallback = true
                    runCatching { startLocked(curWidth, curHeight) }
                }
        }
    }

    private fun resolveMime(): String = when (codecName.lowercase()) {
        "h264", "avc" -> MediaFormat.MIMETYPE_VIDEO_AVC
        "av1" -> "video/av01"
        else -> MediaFormat.MIMETYPE_VIDEO_HEVC
    }

    private fun findSoftwareDecoderName(mime: String): String? {
        val list = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
        return list.firstOrNull { info ->
            !info.isEncoder &&
                info.isSoftwareOnly &&
                info.name.startsWith("c2.android.", ignoreCase = true) &&
                info.supportedTypes.any { it.equals(mime, ignoreCase = true) }
        }?.name ?: list.firstOrNull { info ->
            !info.isEncoder &&
                info.isSoftwareOnly &&
                info.supportedTypes.any { it.equals(mime, ignoreCase = true) }
        }?.name
    }

    private fun startLocked(width: Int, height: Int) {
        stopLocked()
        val mime = resolveMime()
        val safeW = width.coerceIn(640, 3840)
        val safeH = height.coerceIn(360, 2160)

        fun createAndStart(softwareOnly: Boolean): MediaCodec {
            val format = MediaFormat.createVideoFormat(mime, safeW, safeH).apply {
                setInteger(MediaFormat.KEY_PRIORITY, 0) // Real-time priority
                if (!softwareOnly) {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                    }
                    setInteger(MediaFormat.KEY_OPERATING_RATE, Short.MAX_VALUE.toInt())
                }
            }
            val mc = if (softwareOnly) {
                val swName = findSoftwareDecoderName(mime)
                    ?: throw IllegalStateException("No software decoder available for $mime")
                MediaCodec.createByCodecName(swName)
            } else {
                MediaCodec.createDecoderByType(mime)
            }
            mc.configure(format, surface, null, 0)
            mc.start()
            return mc
        }

        val mc = if (forceSoftwareFallback) {
            createAndStart(softwareOnly = true)
        } else {
            try {
                createAndStart(softwareOnly = false)
            } catch (primaryErr: Throwable) {
                Log.w(TAG, "Primary MediaCodec failed (${primaryErr.message}); retrying software decoder")
                forceSoftwareFallback = true
                createAndStart(softwareOnly = true)
            }
        }
        codec = mc
        curWidth = safeW
        curHeight = safeH
        started = true
        awaitingIdr = true
        skippedPreIdrFrames = 0
        queuedCount = 0
        renderedCount = 0
        noInputCount = 0
        Log.i(TAG, "Started low-latency MediaCodec name=${mc.codecInfo.name} sw=$forceSoftwareFallback ($mime ${safeW}x${safeH})")
    }

    /**
     * Queue one Annex-B / OBU access unit and immediately render any available decoded frame to Surface.
     * Automatically reconfigures the hardware decoder if the Host switches resolution.
     */
    fun decodeAndRender(
        payload: ByteArray,
        timestampUs: Long,
        isIdr: Boolean,
        frameWidth: Int = curWidth,
        frameHeight: Int = curHeight,
    ) {
        var idrReasonToRequest: String? = null
        synchronized(lock) {
            if (!started || payload.isEmpty()) return

            if (awaitingIdr && !isIdr) {
                skippedPreIdrFrames += 1
                if (skippedPreIdrFrames == 1L || skippedPreIdrFrames % 15L == 0L) {
                    Log.i(TAG, "Skipping orphan P-frame #$skippedPreIdrFrames while awaiting initial IDR")
                    idrReasonToRequest = "android-awaiting-idr"
                }
            } else {
                if (isIdr && frameWidth >= 640 && frameHeight >= 360 &&
                    (frameWidth != curWidth || frameHeight != curHeight)
                ) {
                    Log.i(TAG, "Reconfiguring MediaCodec for dynamic resolution ${frameWidth}x${frameHeight}")
                    val reconfOk = runCatching { startLocked(frameWidth, frameHeight) }.isSuccess
                    if (!reconfOk) {
                        Log.w(TAG, "Dynamic reconfigure failed; falling back to software Codec2")
                        forceSoftwareFallback = true
                        runCatching { startLocked(frameWidth, frameHeight) }
                            .onFailure { err -> Log.e(TAG, "Software fallback reconfigure failed: ${err.message}") }
                    }
                }
                val mc = codec ?: return
                try {
                    val inIdx = mc.dequeueInputBuffer(5_000)
                    if (inIdx >= 0) {
                        noInputCount = 0
                        val buf = mc.getInputBuffer(inIdx)
                        if (buf != null && buf.capacity() >= payload.size) {
                            buf.clear()
                            buf.put(payload)
                            val flags = if (isIdr) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
                            mc.queueInputBuffer(inIdx, 0, payload.size, timestampUs, flags)
                            queuedCount += 1
                            if (awaitingIdr && isIdr) {
                                awaitingIdr = false
                                Log.i(TAG, "Queued initial IDR (${payload.size}B ${frameWidth}x${frameHeight}); unlocking decoder")
                            }
                        } else {
                            mc.queueInputBuffer(inIdx, 0, 0, timestampUs, 0)
                            Log.w(TAG, "Input buffer too small or null: cap=${buf?.capacity()} payload=${payload.size}")
                            if (isIdr) {
                                idrReasonToRequest = "android-oversized-idr"
                            }
                        }
                    } else {
                        noInputCount += 1
                    }

                    // Drain all ready output frames immediately (zero frame queue buildup)
                    while (true) {
                        val outIdx = mc.dequeueOutputBuffer(bufferInfo, 0)
                        if (outIdx >= 0) {
                            renderedCount += 1
                            if (renderedCount == 1L) {
                                Log.i(TAG, "First decoded video frame rendered via ${mc.codecInfo.name} (${curWidth}x${curHeight})")
                            }
                            mc.releaseOutputBuffer(outIdx, true)
                        } else if (outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                            Log.i(TAG, "MediaCodec output format changed: ${mc.outputFormat}")
                        } else {
                            break
                        }
                    }

                    if (!forceSoftwareFallback && renderedCount == 0L &&
                        (queuedCount >= 15L || noInputCount >= 15L)
                    ) {
                        Log.w(TAG, "Primary MediaCodec produced 0 output frames (queued=$queuedCount noIn=$noInputCount); falling back to software Codec2")
                        forceSoftwareFallback = true
                        runCatching { startLocked(curWidth, curHeight) }
                            .onFailure { Log.e(TAG, "Software fallback init failed: ${it.message}") }
                        idrReasonToRequest = "android-sw-codec-fallback"
                    }
                } catch (e: IllegalStateException) {
                    Log.w(TAG, "MediaCodec decode interrupted during state transition: ${e.message}")
                }
            }
        }
        if (idrReasonToRequest != null) {
            onRequestIdr?.invoke(idrReasonToRequest!!)
        }
    }

    fun stop() {
        synchronized(lock) {
            stopLocked()
        }
    }

    private fun stopLocked() {
        started = false
        try {
            codec?.stop()
        } catch (_: Throwable) {
        }
        try {
            codec?.release()
        } catch (_: Throwable) {
        }
        codec = null
    }

    companion object {
        private const val TAG = "PrismLinkDecoder"
    }
}
