package com.crackrammer.prismlink.daemon.compat

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Build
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
 * 48 kHz stereo `f32` PCM frames (10 ms or 20 ms) over a non-blocking Unix `SOCK_SEQPACKET` socketpair.
 *
 * Strict RFC Decision 4/5 guarantees:
 * 1. Aligned to 48 kHz stereo 10ms (480 samples/ch = 3840B) or 20ms (960 samples/ch = 7680B).
 * 2. Non-blocking write (`O_NONBLOCK`): drops stale frames on EAGAIN/EWOULDBLOCK instead of
 *    blocking the AudioRecord capture thread; rejects partial writes to prevent float misalignment.
 * 3. Per-session `AtomicBoolean` + `@Synchronized` lifecycle so an exiting prior worker can NEVER
 *    kill a freshly started session's capture or leak `AudioRecord` / FDs.
 * 4. Fault isolation: any failure returns `false` / stops cleanly without crashing video/input.
 */
object AudioCaptureCompat {
    const val TARGET_SAMPLE_RATE_HZ = 48_000
    const val CHANNELS = 2

    private val droppedFrames = AtomicLong(0)

    @Volatile
    private var activeSessionRunning: AtomicBoolean? = null

    @Volatile
    private var captureThread: Thread? = null

    @Volatile
    private var activeRecord: AudioRecord? = null

    fun frameBytesForDurationMs(frameDurationMs: Int): Int {
        val samplesPerChannel = if (frameDurationMs >= 20) 960 else 480
        return samplesPerChannel * CHANNELS * 4 // interleaved IEEE-754 f32 LE
    }

    fun isRunning(): Boolean = activeSessionRunning?.get() == true

    fun droppedFrameCount(): Long = droppedFrames.get()

    @Synchronized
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

        val record = buildAudioRecord(rate, maxOf(minBuf, frameBytes * 4))
        if (record == null || record.state != AudioRecord.STATE_INITIALIZED) {
            runCatching { record?.release() }
            runCatching { writeFd.close() }
            return false
        }

        // Enforce O_NONBLOCK on the write FD so backpressure NEVER stalls AudioRecord.
        // Android 10 (API 29) callers create the socketpair with SOCK_NONBLOCK directly; on API 30+
        // we also defensively ensure O_NONBLOCK via Os.fcntlInt.
        val rawFd: FileDescriptor = writeFd.fileDescriptor
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            runCatching {
                val flags = Os.fcntlInt(rawFd, OsConstants.F_GETFL, 0)
                Os.fcntlInt(rawFd, OsConstants.F_SETFL, flags or OsConstants.O_NONBLOCK)
            }
        }

        val sessionRunning = AtomicBoolean(true)
        activeRecord = record
        activeSessionRunning = sessionRunning
        droppedFrames.set(0)

        val worker = Thread({
            val floats = FloatArray(floatCount)
            val byteBuf = ByteBuffer.allocate(frameBytes).order(ByteOrder.LITTLE_ENDIAN)
            try {
                record.startRecording()
                while (sessionRunning.get()) {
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
                        // Peer closed socketpair (EPIPE/ECONNRESET) or short write -> immediately stop!
                        break
                    }
                }
            } catch (_: Throwable) {
                // Graceful audio fault isolation: never crash privileged daemon.
            } finally {
                sessionRunning.set(false)
                runCatching { record.stop() }
                runCatching { record.release() }
                if (activeRecord === record) {
                    activeRecord = null
                }
                if (activeSessionRunning === sessionRunning) {
                    activeSessionRunning = null
                }
                // Worker strictly owns closing its own writeFd after exiting the read/write loop.
                runCatching { writeFd.close() }
            }
        }, "prismlink-priv-audio")
        worker.isDaemon = true
        captureThread = worker
        worker.start()
        return true
    }

    // REMOTE_SUBMIX is excluded from the public app AudioSource IntDef. Only the
    // shell/root process with CAPTURE_AUDIO_OUTPUT uses this playback-only source.
    @SuppressLint("MissingPermission", "WrongConstant")
    private fun buildAudioRecord(rate: Int, bufferBytes: Int): AudioRecord? {
        val format = AudioFormat.Builder()
            .setSampleRate(rate)
            .setChannelMask(AudioFormat.CHANNEL_IN_STEREO)
            .setEncoding(AudioFormat.ENCODING_PCM_FLOAT)
            .build()

        // On Android 12–16 (API 31+), attach our shell AttributionSource Context so standalone
        // `app_process` passes AppOps/MediaRecorder permission attribution cleanly.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val ctx = PrivilegedContextCompat.getOrCreateShellContext()
            if (ctx != null) {
                val withCtx = runCatching {
                    AudioRecord.Builder()
                        .setContext(ctx)
                        .setAudioSource(MediaRecorder.AudioSource.REMOTE_SUBMIX)
                        .setAudioFormat(format)
                        .setBufferSizeInBytes(bufferBytes)
                        .build()
                }.getOrNull()
                if (withCtx != null && withCtx.state == AudioRecord.STATE_INITIALIZED) {
                    return withCtx
                }
                runCatching { withCtx?.release() }
            }
        }

        return runCatching {
            AudioRecord.Builder()
                .setAudioSource(MediaRecorder.AudioSource.REMOTE_SUBMIX)
                .setAudioFormat(format)
                .setBufferSizeInBytes(bufferBytes)
                .build()
        }.getOrNull()
    }

    /**
     * Write one complete PCM frame atomically non-blocking (over `SOCK_SEQPACKET`).
     * - Returns `true` if full frame written OR cleanly dropped due to `EAGAIN`/`EWOULDBLOCK`.
     * - Returns `false` on fatal pipe close (`EPIPE`/`ECONNRESET`/`EBADF`) or partial write
     *   (partial writes would misalign 4-byte f32 samples and emit ear-splitting static).
     */
    internal fun writeNonBlockingOrDrop(fd: FileDescriptor, payload: ByteArray): Boolean {
        return try {
            val written = Os.write(fd, payload, 0, payload.size)
            if (written == payload.size) {
                true
            } else {
                // Partial write on a non-seqpacket stream would corrupt float alignment: abort cleanly.
                false
            }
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

    @Synchronized
    fun stop() {
        val flag = activeSessionRunning
        activeSessionRunning = null
        flag?.set(false)
        // Stop AudioRecord FIRST so READ_BLOCKING unblocks cleanly before joining.
        val rec = activeRecord
        activeRecord = null
        runCatching { rec?.stop() }
        val worker = captureThread
        captureThread = null
        worker?.interrupt()
        if (worker != null && worker !== Thread.currentThread()) {
            runCatching { worker.join(500L) }
        }
    }
}
