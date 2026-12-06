package com.crackrammer.prismlink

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
    private val handleLock = ReentrantReadWriteLock()
    private var nativeHandle: Long = 0L

    fun start(outputChannels: Int = 2, enableMicCapture: Boolean = true) {
        handleLock.write {
            if (nativeHandle != 0L) {
                nativeStop(nativeHandle)
                nativeHandle = 0L
            }
            nativeHandle = nativeStart(outputChannels, enableMicCapture)
        }
    }

    fun openMicIfNeeded(): Boolean {
        return handleLock.write {
            if (nativeHandle != 0L) nativeOpenMicIfNeeded(nativeHandle) else false
        }
    }

    fun setMicEnabled(enabled: Boolean) {
        handleLock.read {
            if (nativeHandle != 0L) {
                nativeSetMicEnabled(nativeHandle, enabled)
            }
        }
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

    private external fun nativeStart(outChannels: Int, openMic: Boolean): Long
    private external fun nativeOpenMicIfNeeded(handle: Long): Boolean
    private external fun nativeSetMicEnabled(handle: Long, enabled: Boolean)
    private external fun nativeWritePlaybackPcm(handle: Long, pcm: FloatArray, count: Int): Int
    private external fun nativeWritePlaybackPcmBytes(handle: Long, pcmBytes: ByteArray, byteCount: Int): Int
    private external fun nativeReadMicPcm(handle: Long, outPcm: FloatArray, maxSamples: Int): Int
    private external fun nativeReadMicPcmBytes(handle: Long, outBytes: ByteArray, maxBytes: Int): Int
    private external fun nativePlaybackBufferedMs(handle: Long): Float
    private external fun nativeStop(handle: Long)

    companion object {
        init {
            System.loadLibrary("prismlink_aaudio")
        }
    }
}
