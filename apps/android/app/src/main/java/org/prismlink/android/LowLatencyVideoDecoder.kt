package org.prismlink.android

import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Build
import android.util.Log
import android.view.Surface

/**
 * Hardware zero-copy Android MediaCodec video decoder outputting directly to a SurfaceView Surface.
 * Configures Android 11+ `KEY_LOW_LATENCY` and maximum operating rate to bypass decoder reordering queues.
 */
class LowLatencyVideoDecoder(
    private val surface: Surface,
    private val codecName: String,
    private val width: Int,
    private val height: Int,
) {
    private var codec: MediaCodec? = null
    private val bufferInfo = MediaCodec.BufferInfo()
    private var started = false

    fun start() {
        stop()
        val mime = when (codecName.lowercase()) {
            "h264", "avc" -> MediaFormat.MIMETYPE_VIDEO_AVC
            "av1" -> "video/av01"
            else -> MediaFormat.MIMETYPE_VIDEO_HEVC
        }
        val format = MediaFormat.createVideoFormat(mime, width, height).apply {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            }
            setInteger(MediaFormat.KEY_PRIORITY, 0) // Real-time priority
            setInteger(MediaFormat.KEY_OPERATING_RATE, Short.MAX_VALUE.toInt())
        }
        val mc = MediaCodec.createDecoderByType(mime)
        mc.configure(format, surface, null, 0)
        mc.start()
        codec = mc
        started = true
        Log.i(TAG, "Started low-latency MediaCodec ($mime ${width}x${height})")
    }

    /**
     * Queue one Annex-B / OBU access unit and immediately render any available decoded frame to Surface.
     */
    fun decodeAndRender(payload: ByteArray, timestampUs: Long, isIdr: Boolean) {
        val mc = codec ?: return
        if (!started || payload.isEmpty()) return

        val inIdx = mc.dequeueInputBuffer(5_000)
        if (inIdx >= 0) {
            val buf = mc.getInputBuffer(inIdx)
            if (buf != null && buf.capacity() >= payload.size) {
                buf.clear()
                buf.put(payload)
                val flags = if (isIdr) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
                mc.queueInputBuffer(inIdx, 0, payload.size, timestampUs, flags)
            } else {
                mc.queueInputBuffer(inIdx, 0, 0, timestampUs, 0)
            }
        }

        // Drain all ready output frames immediately (zero frame queue buildup)
        while (true) {
            val outIdx = mc.dequeueOutputBuffer(bufferInfo, 0)
            if (outIdx >= 0) {
                mc.releaseOutputBuffer(outIdx, true)
            } else {
                break
            }
        }
    }

    fun stop() {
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
