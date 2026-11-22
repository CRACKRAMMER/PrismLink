#include <aaudio/AAudio.h>
#include <android/log.h>
#include <jni.h>

#include <algorithm>
#include <atomic>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <new>

namespace {

constexpr const char* kLogTag = "PrismLinkAAudio";
constexpr uint32_t kSampleRateHz = 48000;
// Power-of-two lock-free SPSC ring capacities (~340ms stereo @ 48kHz, ~340ms mono @ 48kHz)
constexpr size_t kPlaybackRingSamples = 32768;
constexpr size_t kCaptureRingSamples = 16384;

/**
 * Wait-free single-producer single-consumer (SPSC) audio ring buffer.
 *
 * REAL-TIME AUDIO THREAD DISCIPLINE:
 * - Zero mutexes or condition variables.
 * - Zero dynamic heap allocations after construction.
 * - Zero JNI calls inside AAudio audio callbacks.
 * - Strict acquire/release atomics on `head` (write index) and `tail` (read index).
 */
template <size_t CapacityPow2>
class SpscAudioRing {
    static_assert((CapacityPow2 & (CapacityPow2 - 1)) == 0, "CapacityPow2 must be power of two");

public:
    void reset() noexcept {
        head_.store(0, std::memory_order_relaxed);
        tail_.store(0, std::memory_order_relaxed);
    }

    size_t write(const float* src, size_t count) noexcept {
        const size_t head = head_.load(std::memory_order_relaxed);
        const size_t tail = tail_.load(std::memory_order_acquire);
        const size_t used = head - tail;
        const size_t free_space = CapacityPow2 - used;
        const size_t to_write = std::min(count, free_space);
        if (to_write == 0) {
            return 0;
        }
        const size_t first_idx = head & (CapacityPow2 - 1);
        const size_t first_part = std::min(to_write, CapacityPow2 - first_idx);
        std::memcpy(buf_ + first_idx, src, first_part * sizeof(float));
        if (to_write > first_part) {
            std::memcpy(buf_, src + first_part, (to_write - first_part) * sizeof(float));
        }
        head_.store(head + to_write, std::memory_order_release);
        return to_write;
    }

    size_t read(float* dst, size_t count) noexcept {
        const size_t tail = tail_.load(std::memory_order_relaxed);
        const size_t head = head_.load(std::memory_order_acquire);
        const size_t avail = head - tail;
        const size_t to_read = std::min(count, avail);
        if (to_read == 0) {
            return 0;
        }
        const size_t first_idx = tail & (CapacityPow2 - 1);
        const size_t first_part = std::min(to_read, CapacityPow2 - first_idx);
        std::memcpy(dst, buf_ + first_idx, first_part * sizeof(float));
        if (to_read > first_part) {
            std::memcpy(dst + first_part, buf_, (to_read - first_part) * sizeof(float));
        }
        tail_.store(tail + to_read, std::memory_order_release);
        return to_read;
    }

    size_t available_to_read() const noexcept {
        const size_t head = head_.load(std::memory_order_acquire);
        const size_t tail = tail_.load(std::memory_order_acquire);
        return head - tail;
    }

private:
    alignas(64) std::atomic<size_t> head_{0};
    alignas(64) std::atomic<size_t> tail_{0};
    float buf_[CapacityPow2]{};
};

struct AAudioBridgeState {
    AAudioStream* out_stream{nullptr};
    AAudioStream* in_stream{nullptr};
    int32_t out_channels{2};
    std::atomic<bool> mic_enabled{false};
    std::atomic<uint64_t> playback_underruns{0};
    std::atomic<uint64_t> capture_overruns{0};
    SpscAudioRing<kPlaybackRingSamples> playback_ring;
    SpscAudioRing<kCaptureRingSamples> capture_ring;
};

// REAL-TIME OUTPUT CALLBACK: NO locks, NO heap allocations, NO JNI!
aaudio_data_callback_result_t playback_data_callback(
    AAudioStream* /*stream*/,
    void* user_data,
    void* audio_data,
    int32_t num_frames) {
    auto* state = static_cast<AAudioBridgeState*>(user_data);
    auto* out = static_cast<float*>(audio_data);
    const size_t total_samples = static_cast<size_t>(num_frames) *
                                 static_cast<size_t>(state->out_channels);
    const size_t got = state->playback_ring.read(out, total_samples);
    if (got < total_samples) {
        std::memset(out + got, 0, (total_samples - got) * sizeof(float));
        state->playback_underruns.fetch_add(1, std::memory_order_relaxed);
    }
    return AAUDIO_CALLBACK_RESULT_CONTINUE;
}

// REAL-TIME INPUT CALLBACK: NO locks, NO heap allocations, NO JNI!
aaudio_data_callback_result_t capture_data_callback(
    AAudioStream* /*stream*/,
    void* user_data,
    void* audio_data,
    int32_t num_frames) {
    auto* state = static_cast<AAudioBridgeState*>(user_data);
    if (!state->mic_enabled.load(std::memory_order_acquire)) {
        return AAUDIO_CALLBACK_RESULT_CONTINUE;
    }
    const auto* in = static_cast<const float*>(audio_data);
    const size_t total_samples = static_cast<size_t>(num_frames);
    const size_t written = state->capture_ring.write(in, total_samples);
    if (written < total_samples) {
        state->capture_overruns.fetch_add(1, std::memory_order_relaxed);
    }
    return AAUDIO_CALLBACK_RESULT_CONTINUE;
}

void close_stream(AAudioStream*& stream) noexcept {
    if (stream != nullptr) {
        AAudioStream_requestStop(stream);
        AAudioStream_close(stream);
        stream = nullptr;
    }
}

}  // namespace

extern "C" JNIEXPORT jlong JNICALL
Java_org_prismlink_android_LowLatencyAudioBridge_nativeStart(
    JNIEnv* /*env*/,
    jobject /*thiz*/,
    jint out_channels,
    jboolean open_mic) {
    auto* state = new (std::nothrow) AAudioBridgeState();
    if (state == nullptr) {
        return 0;
    }
    state->out_channels = (out_channels >= 1 && out_channels <= 8) ? out_channels : 2;
    state->playback_ring.reset();
    state->capture_ring.reset();

    // 1. Open Exclusive Low-Latency Output Stream (48 kHz F32)
    AAudioStreamBuilder* out_builder = nullptr;
    if (AAudio_createStreamBuilder(&out_builder) == AAUDIO_OK && out_builder != nullptr) {
        AAudioStreamBuilder_setDirection(out_builder, AAUDIO_DIRECTION_OUTPUT);
        AAudioStreamBuilder_setPerformanceMode(out_builder, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
        AAudioStreamBuilder_setSharingMode(out_builder, AAUDIO_SHARING_MODE_EXCLUSIVE);
        AAudioStreamBuilder_setFormat(out_builder, AAUDIO_FORMAT_PCM_FLOAT);
        AAudioStreamBuilder_setSampleRate(out_builder, static_cast<int32_t>(kSampleRateHz));
        AAudioStreamBuilder_setChannelCount(out_builder, state->out_channels);
        AAudioStreamBuilder_setUsage(out_builder, AAUDIO_USAGE_GAME);
        AAudioStreamBuilder_setDataCallback(out_builder, playback_data_callback, state);

        aaudio_result_t res = AAudioStreamBuilder_openStream(out_builder, &state->out_stream);
        AAudioStreamBuilder_delete(out_builder);
        if (res == AAUDIO_OK && state->out_stream != nullptr) {
            const int32_t burst = AAudioStream_getFramesPerBurst(state->out_stream);
            if (burst > 0) {
                AAudioStream_setBufferSizeInFrames(state->out_stream, burst * 2);
            }
            AAudioStream_requestStart(state->out_stream);
            __android_log_print(
                ANDROID_LOG_INFO,
                kLogTag,
                "AAudio low-latency output started (48kHz, %dch, burst=%d)",
                state->out_channels,
                burst);
        } else {
            __android_log_print(ANDROID_LOG_WARN, kLogTag, "AAudio output open failed: %d", res);
        }
    }

    // 2. Optionally Open Low-Latency Mono Voice Capture Stream (48 kHz F32)
    if (open_mic == JNI_TRUE) {
        AAudioStreamBuilder* in_builder = nullptr;
        if (AAudio_createStreamBuilder(&in_builder) == AAUDIO_OK && in_builder != nullptr) {
            AAudioStreamBuilder_setDirection(in_builder, AAUDIO_DIRECTION_INPUT);
            AAudioStreamBuilder_setPerformanceMode(in_builder, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
            AAudioStreamBuilder_setSharingMode(in_builder, AAUDIO_SHARING_MODE_EXCLUSIVE);
            AAudioStreamBuilder_setFormat(in_builder, AAUDIO_FORMAT_PCM_FLOAT);
            AAudioStreamBuilder_setSampleRate(in_builder, static_cast<int32_t>(kSampleRateHz));
            AAudioStreamBuilder_setChannelCount(in_builder, 1);
            AAudioStreamBuilder_setInputPreset(
                in_builder, AAUDIO_INPUT_PRESET_VOICE_COMMUNICATION);
            AAudioStreamBuilder_setDataCallback(in_builder, capture_data_callback, state);

            aaudio_result_t res = AAudioStreamBuilder_openStream(in_builder, &state->in_stream);
            AAudioStreamBuilder_delete(in_builder);
            if (res == AAUDIO_OK && state->in_stream != nullptr) {
                AAudioStream_requestStart(state->in_stream);
                __android_log_print(
                    ANDROID_LOG_INFO, kLogTag, "AAudio low-latency mono mic capture started");
            } else {
                __android_log_print(
                    ANDROID_LOG_WARN, kLogTag, "AAudio mic capture open failed: %d", res);
            }
        }
    }

    return reinterpret_cast<jlong>(state);
}

extern "C" JNIEXPORT void JNICALL
Java_org_prismlink_android_LowLatencyAudioBridge_nativeSetMicEnabled(
    JNIEnv* /*env*/,
    jobject /*thiz*/,
    jlong handle,
    jboolean enabled) {
    auto* state = reinterpret_cast<AAudioBridgeState*>(handle);
    if (state != nullptr) {
        state->mic_enabled.store(enabled == JNI_TRUE, std::memory_order_release);
    }
}

extern "C" JNIEXPORT jint JNICALL
Java_org_prismlink_android_LowLatencyAudioBridge_nativeWritePlaybackPcm(
    JNIEnv* env,
    jobject /*thiz*/,
    jlong handle,
    jfloatArray pcm_array,
    jint sample_count) {
    auto* state = reinterpret_cast<AAudioBridgeState*>(handle);
    if (state == nullptr || pcm_array == nullptr || sample_count <= 0) {
        return 0;
    }
    const jsize arr_len = env->GetArrayLength(pcm_array);
    const size_t count = static_cast<size_t>(std::min<jint>(sample_count, arr_len));
    jfloat* elems = env->GetFloatArrayElements(pcm_array, nullptr);
    if (elems == nullptr) {
        return 0;
    }
    const size_t written = state->playback_ring.write(elems, count);
    env->ReleaseFloatArrayElements(pcm_array, elems, JNI_ABORT);
    return static_cast<jint>(written);
}

extern "C" JNIEXPORT jint JNICALL
Java_org_prismlink_android_LowLatencyAudioBridge_nativeReadMicPcm(
    JNIEnv* env,
    jobject /*thiz*/,
    jlong handle,
    jfloatArray out_array,
    jint max_samples) {
    auto* state = reinterpret_cast<AAudioBridgeState*>(handle);
    if (state == nullptr || out_array == nullptr || max_samples <= 0) {
        return 0;
    }
    const jsize arr_len = env->GetArrayLength(out_array);
    const size_t want = static_cast<size_t>(std::min<jint>(max_samples, arr_len));
    jfloat* elems = env->GetFloatArrayElements(out_array, nullptr);
    if (elems == nullptr) {
        return 0;
    }
    const size_t read = state->capture_ring.read(elems, want);
    env->ReleaseFloatArrayElements(out_array, elems, 0);
    return static_cast<jint>(read);
}

extern "C" JNIEXPORT jfloat JNICALL
Java_org_prismlink_android_LowLatencyAudioBridge_nativePlaybackBufferedMs(
    JNIEnv* /*env*/,
    jobject /*thiz*/,
    jlong handle) {
    auto* state = reinterpret_cast<AAudioBridgeState*>(handle);
    if (state == nullptr || state->out_channels <= 0) {
        return 0.0f;
    }
    const size_t samples = state->playback_ring.available_to_read();
    return static_cast<float>(samples) / (48.0f * static_cast<float>(state->out_channels));
}

extern "C" JNIEXPORT void JNICALL
Java_org_prismlink_android_LowLatencyAudioBridge_nativeStop(
    JNIEnv* /*env*/,
    jobject /*thiz*/,
    jlong handle) {
    auto* state = reinterpret_cast<AAudioBridgeState*>(handle);
    if (state == nullptr) {
        return;
    }
    close_stream(state->out_stream);
    close_stream(state->in_stream);
    delete state;
}
