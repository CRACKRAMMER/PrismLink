package com.crackrammer.prismlink

import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.locks.ReentrantReadWriteLock
import kotlin.concurrent.read
import kotlin.concurrent.write

/**
 * JNI bridge to `libprismlink_aaudio.so` (lock-free SPSC ring buffer over Exclusive Low-Latency AAudio).
 *
 * Uses a `ReentrantReadWriteLock` around `nativeHandle` so background audio I/O threads can never
 * race against `stop()` / `delete state` (eliminates native JNI UAF, fixes R2-H2).
 * The native AAudio callback thread itself never locks, allocates, or invokes JNI.
 */
class LowLatencyAudioBridge {
    init {
        ensureNativeLoaded()
    }

    private val handleLock = ReentrantReadWriteLock()
    private var nativeHandle: Long = 0L

    @Volatile
    var activeOutputChannels: Int = 2
        private set

    fun start(outputChannels: Int = 2): Int {
        val requested = outputChannels.coerceIn(1, 8)
        return handleLock.write {
            if (nativeHandle != 0L) {
                nativeStop(nativeHandle)
                nativeHandle = 0L
            }
            var handle = nativeStart(requested)
            var actual = requested
            if (handle == 0L && requested > 2) {
                handle = nativeStart(2)
                actual = 2
            }
            nativeHandle = handle
            activeOutputChannels = if (handle != 0L) actual else 2
            activeOutputChannels
        }
    }

    fun setMicEnabled(enabled: Boolean): Boolean = handleLock.write {
        nativeHandle != 0L && nativeSetMicEnabled(nativeHandle, enabled)
    }

    fun writePlaybackPcmBytes(pcmF32Le: ByteArray, byteCount: Int = pcmF32Le.size): Int {
        if (byteCount < 4) return 0
        return handleLock.read {
            if (nativeHandle == 0L) 0 else nativeWritePlaybackPcmBytes(nativeHandle, pcmF32Le, byteCount)
        }
    }

    fun writePlaybackPcm(samples: FloatArray, count: Int = samples.size): Int {
        if (count <= 0) return 0
        return handleLock.read {
            if (nativeHandle == 0L) 0 else nativeWritePlaybackPcm(nativeHandle, samples, count)
        }
    }

    fun readMicPcmBytes(outBytes: ByteArray): Int {
        if (outBytes.size < 4) return 0
        return handleLock.read {
            if (nativeHandle == 0L) 0 else nativeReadMicPcmBytes(nativeHandle, outBytes, outBytes.size)
        }
    }

    fun readMicPcm(outBuffer: FloatArray): Int {
        if (outBuffer.isEmpty()) return 0
        return handleLock.read {
            if (nativeHandle == 0L) 0 else nativeReadMicPcm(nativeHandle, outBuffer, outBuffer.size)
        }
    }

    fun playbackBufferedMs(): Float {
        return handleLock.read {
            if (nativeHandle == 0L) 0f else nativePlaybackBufferedMs(nativeHandle)
        }
    }

    fun stop() {
        handleLock.write {
            if (nativeHandle != 0L) {
                nativeStop(nativeHandle)
                nativeHandle = 0L
            }
        }
    }

    private external fun nativeStart(outChannels: Int): Long
    private external fun nativeSetMicEnabled(handle: Long, enabled: Boolean): Boolean
    private external fun nativeWritePlaybackPcm(handle: Long, pcm: FloatArray, count: Int): Int
    private external fun nativeWritePlaybackPcmBytes(handle: Long, pcmBytes: ByteArray, byteCount: Int): Int
    private external fun nativeReadMicPcm(handle: Long, outPcm: FloatArray, maxSamples: Int): Int
    private external fun nativeReadMicPcmBytes(handle: Long, outBytes: ByteArray, maxBytes: Int): Int
    private external fun nativePlaybackBufferedMs(handle: Long): Float
    private external fun nativeStop(handle: Long)

    companion object {
        @Volatile
        private var nativeLoaded: Boolean = false

        private fun ensureNativeLoaded() {
            if (!nativeLoaded) {
                synchronized(this) {
                    if (!nativeLoaded) {
                        System.loadLibrary("prismlink_aaudio")
                        nativeLoaded = true
                    }
                }
            }
        }

        /**
         * ITU-R BS.775 stereo downmix for interleaved f32-le 5.1/7.1 PCM when the local
         * Android audio device rejects >2-channel AAudio streams (prevents 3x/4x slow-mo audio).
         */
        fun downmixInterleavedF32LeToStereo(pcmF32Le: ByteArray, srcChannels: Int): ByteArray {
            if (srcChannels <= 2 || pcmF32Le.size < srcChannels * 4) return pcmF32Le
            val bytesPerFrame = srcChannels * 4
            val frameCount = pcmF32Le.size / bytesPerFrame
            if (frameCount <= 0) return ByteArray(0)
            val src = ByteBuffer.wrap(pcmF32Le, 0, frameCount * bytesPerFrame)
                .order(ByteOrder.LITTLE_ENDIAN)
                .asFloatBuffer()
            val out = ByteArray(frameCount * 8)
            val dst = ByteBuffer.wrap(out).order(ByteOrder.LITTLE_ENDIAN).asFloatBuffer()
            val cGain = 0.70710678f
            val sGain = 0.70710678f
            for (i in 0 until frameCount) {
                val base = i * srcChannels
                val (l, r) = when (srcChannels) {
                    6 -> {
                        // 5.1: FL, FR, FC, LFE, RL, RR
                        val fl = src.get(base)
                        val fr = src.get(base + 1)
                        val fc = src.get(base + 2)
                        val rl = src.get(base + 4)
                        val rr = src.get(base + 5)
                        (fl + fc * cGain + rl * sGain) to (fr + fc * cGain + rr * sGain)
                    }
                    8 -> {
                        // 7.1: FL, FR, FC, LFE, RL, RR, SL, SR
                        val fl = src.get(base)
                        val fr = src.get(base + 1)
                        val fc = src.get(base + 2)
                        val rl = src.get(base + 4)
                        val rr = src.get(base + 5)
                        val sl = src.get(base + 6)
                        val sr = src.get(base + 7)
                        (fl + fc * cGain + (rl + sl) * 0.5f) to (fr + fc * cGain + (rr + sr) * 0.5f)
                    }
                    else -> {
                        var sumL = 0f
                        var sumR = 0f
                        var cntL = 0
                        var cntR = 0
                        for (c in 0 until srcChannels) {
                            if (c % 2 == 0) {
                                sumL += src.get(base + c)
                                cntL += 1
                            } else {
                                sumR += src.get(base + c)
                                cntR += 1
                            }
                        }
                        (if (cntL > 0) sumL / cntL else 0f) to (if (cntR > 0) sumR / cntR else 0f)
                    }
                }
                dst.put(l.coerceIn(-1f, 1f))
                dst.put(r.coerceIn(-1f, 1f))
            }
            return out
        }
    }
}
