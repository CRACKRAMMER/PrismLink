package com.crackrammer.prismlink.daemon.compat

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.ParcelFileDescriptor
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import java.io.FileDescriptor
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

/**
 * Privileged Android system audio capture (`CAPTURE_AUDIO_OUTPUT` via `REMOTE_SUBMIX`) streaming
 * 48 kHz stereo `f32` PCM frames (10 ms or 20 ms) over a non-blocking Unix `socketpair`.
 *
 * Strict RFC Decision 4/5 guarantees:
 * 1. Aligned to 48 kHz stereo 10ms (480 samples/ch = 3840B) or 20ms (960 samples/ch = 7680B).
 * 2. Non-blocking write (`O_NONBLOCK`): drops stale frames on EAGAIN/EWOULDBLOCK instead of
 *    blocking the AudioRecord capture thread.
 * 3. Instant AudioRecord release on stop() or EPIPE/ECONNRESET to prevent background battery drain.
 * 4. Fault isolation: any failure returns `false` / stops cleanly without crashing video/input.
 */
object AudioCaptureCompat {
    const val TARGET_SAMPLE_RATE_HZ = 48_000
    const val CHANNELS = 2

    private val running = AtomicBoolean(false)
    private val droppedFrames = AtomicLong(0)
    @Volatile
    private var captureThread: Thread? = null
    @Volatile
    private var activeRecord: AudioRecord? = null
    @Volatile
    private var activePfd: ParcelFileDescriptor? = null

    fun frameBytesForDurationMs(frameDurationMs: Int): Int {
        val samplesPerChannel = if (frameDurationMs >= 20) 960 else 480
        return samplesPerChannel * CHANNELS * 4 // interleaved IEEE-754 f32 LE
    }

    fun isRunning(): Boolean = running.get()

    fun droppedFrameCount(): Long = droppedFrames.get()

    @SuppressLint("MissingPermission")
    fun start(writeFd: ParcelFileDescriptor, sampleRateHz: Int, frameDurationMs: Int): Boolean {
        stop()
        val rate = if (sampleRateHz == TARGET_SAMPLE_RATE_HZ) TARGET_SAMPLE_RATE_HZ else TARGET_SAMPLE_RATE_HZ
        val frameBytes = frameBytesForDurationMs(frameDurationMs)
        val floatCount = frameBytes / 4

        val minBuf = runCatching {
            AudioRecord.getMinBufferSize(
                rate,
                AudioFormat.CHANNEL_IN_STEREO,
                AudioFormat.ENCODING_PCM_FLOAT,
            )
        }.getOrDefault(-1)
        if (minBuf <= 0) {
            runCatching { writeFd.close() }
            return false
        }

        val record = try {
            AudioRecord.Builder()
                .setAudioSource(MediaRecorder.AudioSource.REMOTE_SUBMIX)
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setSampleRate(rate)
                        .setChannelMask(AudioFormat.CHANNEL_IN_STEREO)
                        .setEncoding(AudioFormat.ENCODING_PCM_FLOAT)
                        .build(),
                )
                .setBufferSizeInBytes(maxOf(minBuf, frameBytes * 4))
                .build()
        } catch (_: Throwable) {
            runCatching { writeFd.close() }
            return false
        }

        if (record.state != AudioRecord.STATE_INITIALIZED) {
            runCatching { record.release() }
            runCatching { writeFd.close() }
            return false
        }

        // Enforce O_NONBLOCK on the write FD so backpressure NEVER stalls AudioRecord.
        val rawFd: FileDescriptor = writeFd.fileDescriptor
        runCatching {
            val flags = Os.fcntlInt(rawFd, OsConstants.F_GETFL, 0)
            Os.fcntlInt(rawFd, OsConstants.F_SETFL, flags or OsConstants.O_NONBLOCK)
        }

        activeRecord = record
        activePfd = writeFd
        running.set(true)
        droppedFrames.set(0)

        val worker = Thread({
            val floats = FloatArray(floatCount)
            val byteBuf = ByteBuffer.allocate(frameBytes).order(ByteOrder.LITTLE_ENDIAN)
            try {
                record.startRecording()
                while (running.get()) {
                    val readCount = record.read(floats, 0, floats.size, AudioRecord.READ_BLOCKING)
                    if (readCount <= 0) {
                        if (readCount < 0) break
                        continue
                    }
                    if (readCount != floats.size) {
                        continue
                    }
                    byteBuf.clear()
                    for (sample in floats) {
                        byteBuf.putFloat(sample)
                    }
                    val arr = byteBuf.array()
                    if (!writeNonBlockingOrDrop(rawFd, arr)) {
                        // Peer closed socketpair (EPIPE/ECONNRESET) -> immediately stop & release!
                        break
                    }
                }
            } catch (_: Throwable) {
                // Graceful audio fault isolation: never crash privileged daemon.
            } finally {
                running.set(false)
                runCatching { record.stop() }
                runCatching { record.release() }
                if (activeRecord === record) {
                    activeRecord = null
                }
                runCatching { writeFd.close() }
                if (activePfd === writeFd) {
                    activePfd = null
                }
            }
        }, "prismlink-priv-audio")
        worker.isDaemon = true
        captureThread = worker
        worker.start()
        return true
    }

    /**
     * Write one complete PCM frame non-blocking.
     * - Returns `true` if written OR dropped due to `EAGAIN`/`EWOULDBLOCK` backpressure.
     * - Returns `false` on fatal pipe close (`EPIPE`/`ECONNRESET`/`EBADF`) so capture stops immediately.
     */
    internal fun writeNonBlockingOrDrop(fd: FileDescriptor, payload: ByteArray): Boolean {
        return try {
            val written = Os.write(fd, payload, 0, payload.size)
            if (written < payload.size) {
                droppedFrames.incrementAndGet()
            }
            true
        } catch (e: ErrnoException) {
            // On Linux/Android EWOULDBLOCK == EAGAIN.
            if (e.errno == OsConstants.EAGAIN) {
                droppedFrames.incrementAndGet()
                true
            } else {
                false
            }
        } catch (_: Throwable) {
            false
        }
    }

    fun stop() {
        running.set(false)
        // Stop AudioRecord FIRST so READ_BLOCKING unblocks cleanly before joining & closing FD
        runCatching { activeRecord?.stop() }
        val worker = captureThread
        worker?.interrupt()
        if (worker != null && worker !== Thread.currentThread()) {
            runCatching { worker.join(500L) }
        }
        captureThread = null
        activeRecord = null
        runCatching { activePfd?.close() }
        activePfd = null
    }
}
