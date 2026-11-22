package org.prismlink.android

/**
 * JNI bridge to `libprismlink_aaudio.so` (lock-free SPSC ring buffer over Exclusive Low-Latency AAudio).
 *
 * The native AAudio callback thread never locks, allocates, or invokes JNI.
 */
class LowLatencyAudioBridge {
    private var nativeHandle: Long = 0L

    fun start(outputChannels: Int = 2, enableMicCapture: Boolean = true) {
        stop()
        nativeHandle = nativeStart(outputChannels, enableMicCapture)
    }

    fun setMicEnabled(enabled: Boolean) {
        if (nativeHandle != 0L) {
            nativeSetMicEnabled(nativeHandle, enabled)
        }
    }

    fun writePlaybackPcm(samples: FloatArray, count: Int = samples.size): Int {
        if (nativeHandle == 0L || count <= 0) return 0
        return nativeWritePlaybackPcm(nativeHandle, samples, count)
    }

    fun readMicPcm(outBuffer: FloatArray): Int {
        if (nativeHandle == 0L || outBuffer.isEmpty()) return 0
        return nativeReadMicPcm(nativeHandle, outBuffer, outBuffer.size)
    }

    fun playbackBufferedMs(): Float {
        if (nativeHandle == 0L) return 0f
        return nativePlaybackBufferedMs(nativeHandle)
    }

    fun stop() {
        if (nativeHandle != 0L) {
            nativeStop(nativeHandle)
            nativeHandle = 0L
        }
    }

    private external fun nativeStart(outChannels: Int, openMic: Boolean): Long
    private external fun nativeSetMicEnabled(handle: Long, enabled: Boolean)
    private external fun nativeWritePlaybackPcm(handle: Long, pcm: FloatArray, count: Int): Int
    private external fun nativeReadMicPcm(handle: Long, outPcm: FloatArray, maxSamples: Int): Int
    private external fun nativePlaybackBufferedMs(handle: Long): Float
    private external fun nativeStop(handle: Long)

    companion object {
        init {
            System.loadLibrary("prismlink_aaudio")
        }
    }
}
