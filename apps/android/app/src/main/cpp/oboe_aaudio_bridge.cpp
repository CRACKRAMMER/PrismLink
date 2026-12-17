#include <aaudio/AAudio.h>
#include <android/log.h>
#include <jni.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <memory>
#include <mutex>
#include <new>
#include <thread>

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

    size_t write(const float* src, size_t count, size_t align_channels = 1) noexcept {
        const size_t head = head_.load(std::memory_order_relaxed);
        const size_t tail = tail_.load(std::memory_order_acquire);
        const size_t used = head - tail;
        const size_t free_space = CapacityPow2 - used;
        size_t to_write = std::min(count, free_space);
        if (align_channels > 1) {
            to_write = (to_write / align_channels) * align_channels;
        }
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

struct AAudioBridgeState : public std::enable_shared_from_this<AAudioBridgeState> {
    std::mutex stream_mu;
    AAudioStream* out_stream{nullptr};
    AAudioStream* in_stream{nullptr};
    int32_t out_channels{2};
    std::atomic<int32_t> in_sample_rate{static_cast<int32_t>(kSampleRateHz)};
    double capture_resample_phase{0.0};
    float capture_prev_sample{0.0f};
    bool capture_has_prev{false};
    std::atomic<bool> mic_enabled{false};
    std::atomic<bool> mic_opened{false};
    std::atomic<bool> shutting_down{false};
    std::atomic<uint64_t> playback_underruns{0};
    std::atomic<uint64_t> capture_overruns{0};
    SpscAudioRing<kPlaybackRingSamples> playback_ring;
    SpscAudioRing<kCaptureRingSamples> capture_ring;
};

using BridgeHandle = std::shared_ptr<AAudioBridgeState>;

inline AAudioBridgeState* state_from_handle(jlong handle) noexcept {
    auto* holder = reinterpret_cast<BridgeHandle*>(handle);
    return (holder != nullptr) ? holder->get() : nullptr;
}

void close_stream(AAudioStream*& stream) noexcept;
bool open_output_stream_locked(AAudioBridgeState* state) noexcept;
bool open_mic_stream_locked(AAudioBridgeState* state) noexcept;

// Called by AAudio when audio route changes (Bluetooth headset connect/disconnect, USB DAC, etc.).
// MUST NOT close/reopen on the callback thread -> dispatch asynchronously holding a strong
// `shared_ptr<AAudioBridgeState>` so `nativeStop` can never cause a use-after-free even if
// AudioFlinger stalls a rebuild beyond shutdown.
void playback_error_callback(AAudioStream* /*stream*/, void* user_data, aaudio_result_t error) {
    auto* state = static_cast<AAudioBridgeState*>(user_data);
    if (state == nullptr || state->shutting_down.load(std::memory_order_acquire)) {
        return;
    }
    if (error == AAUDIO_ERROR_DISCONNECTED) {
        __android_log_print(
            ANDROID_LOG_WARN, kLogTag, "AAudio output disconnected; scheduling stream rebuild");
        std::shared_ptr<AAudioBridgeState> self = state->shared_from_this();
        std::thread([self = std::move(self)]() {
            if (!self->shutting_down.load(std::memory_order_acquire)) {
                std::lock_guard<std::mutex> lock(self->stream_mu);
                if (!self->shutting_down.load(std::memory_order_acquire)) {
                    close_stream(self->out_stream);
                    open_output_stream_locked(self.get());
                }
            }
        }).detach();
    }
}

void capture_error_callback(AAudioStream* /*stream*/, void* user_data, aaudio_result_t error) {
    auto* state = static_cast<AAudioBridgeState*>(user_data);
    if (state == nullptr || state->shutting_down.load(std::memory_order_acquire)) {
        return;
    }
    if (error == AAUDIO_ERROR_DISCONNECTED) {
        __android_log_print(
            ANDROID_LOG_WARN, kLogTag, "AAudio mic disconnected; scheduling stream rebuild");
        std::shared_ptr<AAudioBridgeState> self = state->shared_from_this();
        std::thread([self = std::move(self)]() {
            if (!self->shutting_down.load(std::memory_order_acquire)) {
                std::lock_guard<std::mutex> lock(self->stream_mu);
                if (!self->shutting_down.load(std::memory_order_acquire) &&
                    self->mic_opened.load(std::memory_order_acquire)) {
                    close_stream(self->in_stream);
                    open_mic_stream_locked(self.get());
                }
            }
        }).detach();
    }
}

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
    if (!state->mic_enabled.load(std::memory_order_acquire) || num_frames <= 0) {
        return AAUDIO_CALLBACK_RESULT_CONTINUE;
    }
    const auto* in = static_cast<const float*>(audio_data);
    const int32_t src_rate = state->in_sample_rate.load(std::memory_order_relaxed);
    if (src_rate == static_cast<int32_t>(kSampleRateHz) || src_rate <= 0) {
        const size_t total_samples = static_cast<size_t>(num_frames);
        const size_t written = state->capture_ring.write(in, total_samples);
        if (written < total_samples) {
            state->capture_overruns.fetch_add(1, std::memory_order_relaxed);
        }
        return AAUDIO_CALLBACK_RESULT_CONTINUE;
    }

    // Lock-free stateful linear resampler to 48 kHz when Android hardware grants a non-48kHz stream
    // (e.g. 44.1 kHz or 16 kHz Bluetooth HFP), using stack scratch (zero heap allocations).
    if (!state->capture_has_prev) {
        state->capture_prev_sample = in[0];
        state->capture_has_prev = true;
    }
    const double step = static_cast<double>(src_rate) / static_cast<double>(kSampleRateHz);
    float scratch[512];
    size_t scratch_len = 0;
    double phase = state->capture_resample_phase;
    const double limit = static_cast<double>(num_frames);
    while (phase < limit) {
        const int32_t idx = static_cast<int32_t>(phase);
        const float frac = static_cast<float>(phase - static_cast<double>(idx));
        const float a = (idx <= 0) ? state->capture_prev_sample : in[idx - 1];
        const float b = in[(idx < num_frames) ? idx : (num_frames - 1)];
        scratch[scratch_len++] = a + (b - a) * frac;
        if (scratch_len == 512) {
            const size_t written = state->capture_ring.write(scratch, scratch_len);
            if (written < scratch_len) {
                state->capture_overruns.fetch_add(1, std::memory_order_relaxed);
            }
            scratch_len = 0;
        }
        phase += step;
    }
    if (scratch_len > 0) {
        const size_t written = state->capture_ring.write(scratch, scratch_len);
        if (written < scratch_len) {
            state->capture_overruns.fetch_add(1, std::memory_order_relaxed);
        }
    }
    state->capture_resample_phase = phase - limit;
    state->capture_prev_sample = in[num_frames - 1];
    return AAUDIO_CALLBACK_RESULT_CONTINUE;
}

void close_stream(AAudioStream*& stream) noexcept {
    if (stream != nullptr) {
        AAudioStream_requestStop(stream);
        AAudioStream_close(stream);
        stream = nullptr;
    }
}

bool open_output_stream_locked(AAudioBridgeState* state) noexcept {
    if (state == nullptr) {
        return false;
    }
    if (state->out_stream != nullptr) {
        return true;
    }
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
        AAudioStreamBuilder_setErrorCallback(out_builder, playback_error_callback, state);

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
                "AAudio low-latency output started (sr=%dHz, %dch, burst=%d)",
                AAudioStream_getSampleRate(state->out_stream),
                state->out_channels,
                burst);
            return true;
        }
        __android_log_print(ANDROID_LOG_WARN, kLogTag, "AAudio output open failed: %d", res);
    }
    return false;
}

bool open_mic_stream_locked(AAudioBridgeState* state) noexcept {
    if (state == nullptr) {
        return false;
    }
    if (state->in_stream != nullptr) {
        return true;
    }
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
        AAudioStreamBuilder_setErrorCallback(in_builder, capture_error_callback, state);

        aaudio_result_t res = AAudioStreamBuilder_openStream(in_builder, &state->in_stream);
        AAudioStreamBuilder_delete(in_builder);
        if (res == AAUDIO_OK && state->in_stream != nullptr) {
            const int32_t actual_sr = AAudioStream_getSampleRate(state->in_stream);
            state->in_sample_rate.store(actual_sr, std::memory_order_release);
            state->capture_resample_phase = 0.0;
            state->capture_has_prev = false;
            state->mic_opened.store(true, std::memory_order_release);
            AAudioStream_requestStart(state->in_stream);
            __android_log_print(
                ANDROID_LOG_INFO,
                kLogTag,
                "AAudio low-latency mono mic capture started (sr=%dHz)",
                actual_sr);
            return true;
        }
        __android_log_print(
            ANDROID_LOG_WARN, kLogTag, "AAudio mic capture open failed: %d", res);
    }
    return false;
}

bool open_mic_stream_if_needed(AAudioBridgeState* state) noexcept {
    if (state == nullptr) {
        return false;
    }
    std::lock_guard<std::mutex> lock(state->stream_mu);
    if (state->shutting_down.load(std::memory_order_acquire)) {
        return false;
    }
    return open_mic_stream_locked(state);
}

}  // namespace

extern "C" JNIEXPORT jlong JNICALL
Java_com_crackrammer_prismlink_LowLatencyAudioBridge_nativeStart(
    JNIEnv* /*env*/,
    jobject /*thiz*/,
    jint out_channels,
    jboolean open_mic) {
    auto state = std::make_shared<AAudioBridgeState>();
    auto* holder = new (std::nothrow) BridgeHandle(std::move(state));
    if (holder == nullptr) {
        return 0;
    }
    AAudioBridgeState* raw = holder->get();
    raw->out_channels = (out_channels >= 1 && out_channels <= 8) ? out_channels : 2;
    raw->playback_ring.reset();
    raw->capture_ring.reset();

    {
        std::lock_guard<std::mutex> lock(raw->stream_mu);
        open_output_stream_locked(raw);
        if (open_mic == JNI_TRUE) {
            open_mic_stream_locked(raw);
        }
    }

    return reinterpret_cast<jlong>(holder);
}

extern "C" JNIEXPORT jboolean JNICALL
Java_com_crackrammer_prismlink_LowLatencyAudioBridge_nativeOpenMicIfNeeded(
    JNIEnv* /*env*/,
    jobject /*thiz*/,
    jlong handle) {
    return open_mic_stream_if_needed(state_from_handle(handle)) ? JNI_TRUE : JNI_FALSE;
}

extern "C" JNIEXPORT void JNICALL
Java_com_crackrammer_prismlink_LowLatencyAudioBridge_nativeSetMicEnabled(
    JNIEnv* /*env*/,
    jobject /*thiz*/,
    jlong handle,
    jboolean enabled) {
    auto* state = state_from_handle(handle);
    if (state != nullptr) {
        state->mic_enabled.store(enabled == JNI_TRUE, std::memory_order_release);
    }
}

extern "C" JNIEXPORT jint JNICALL
Java_com_crackrammer_prismlink_LowLatencyAudioBridge_nativeWritePlaybackPcm(
    JNIEnv* env,
    jobject /*thiz*/,
    jlong handle,
    jfloatArray pcm_array,
    jint sample_count) {
    auto* state = state_from_handle(handle);
    if (state == nullptr || pcm_array == nullptr || sample_count <= 0) {
        return 0;
    }
    const jsize arr_len = env->GetArrayLength(pcm_array);
    const size_t count = static_cast<size_t>(std::min<jint>(sample_count, arr_len));
    jfloat* elems = env->GetFloatArrayElements(pcm_array, nullptr);
    if (elems == nullptr) {
        return 0;
    }
    const size_t align = static_cast<size_t>(std::max<int32_t>(1, state->out_channels));
    const size_t written = state->playback_ring.write(elems, count, align);
    env->ReleaseFloatArrayElements(pcm_array, elems, JNI_ABORT);
    return static_cast<jint>(written);
}

extern "C" JNIEXPORT jint JNICALL
Java_com_crackrammer_prismlink_LowLatencyAudioBridge_nativeWritePlaybackPcmBytes(
    JNIEnv* env,
    jobject /*thiz*/,
    jlong handle,
    jbyteArray pcm_bytes,
    jint byte_count) {
    auto* state = state_from_handle(handle);
    if (state == nullptr || pcm_bytes == nullptr || byte_count < 4) {
        return 0;
    }
    const jsize arr_len = env->GetArrayLength(pcm_bytes);
    const size_t usable_bytes = static_cast<size_t>(std::min<jint>(byte_count, arr_len));
    const size_t align = static_cast<size_t>(std::max<int32_t>(1, state->out_channels));
    const size_t total_floats = ((usable_bytes / sizeof(float)) / align) * align;
    if (total_floats == 0) {
        return 0;
    }
    jbyte* elems = env->GetByteArrayElements(pcm_bytes, nullptr);
    if (elems == nullptr) {
        return 0;
    }
    constexpr size_t kChunkFloats = 480; /* Divisible by 1, 2, 4, 6, 8 */
    float tmp[kChunkFloats];
    size_t offset_floats = 0;
    while (offset_floats < total_floats) {
        const size_t rem = total_floats - offset_floats;
        const size_t step = (std::min(rem, kChunkFloats) / align) * align;
        if (step == 0) {
            break;
        }
        std::memcpy(
            tmp,
            reinterpret_cast<const uint8_t*>(elems) + offset_floats * sizeof(float),
            step * sizeof(float));
        const size_t wrote = state->playback_ring.write(tmp, step, align);
        offset_floats += wrote;
        if (wrote < step) {
            break;
        }
    }
    env->ReleaseByteArrayElements(pcm_bytes, elems, JNI_ABORT);
    return static_cast<jint>(offset_floats);
}

extern "C" JNIEXPORT jint JNICALL
Java_com_crackrammer_prismlink_LowLatencyAudioBridge_nativeReadMicPcm(
    JNIEnv* env,
    jobject /*thiz*/,
    jlong handle,
    jfloatArray out_array,
    jint max_samples) {
    auto* state = state_from_handle(handle);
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

extern "C" JNIEXPORT jint JNICALL
Java_com_crackrammer_prismlink_LowLatencyAudioBridge_nativeReadMicPcmBytes(
    JNIEnv* env,
    jobject /*thiz*/,
    jlong handle,
    jbyteArray out_bytes,
    jint max_bytes) {
    auto* state = state_from_handle(handle);
    if (state == nullptr || out_bytes == nullptr || max_bytes < 4) {
        return 0;
    }
    const jsize arr_len = env->GetArrayLength(out_bytes);
    const size_t want_floats = static_cast<size_t>(std::min<jint>(max_bytes, arr_len)) / sizeof(float);
    if (want_floats == 0) {
        return 0;
    }
    jbyte* elems = env->GetByteArrayElements(out_bytes, nullptr);
    if (elems == nullptr) {
        return 0;
    }
    constexpr size_t kChunkFloats = 480;
    float tmp[kChunkFloats];
    size_t read_floats = 0;
    while (read_floats < want_floats) {
        const size_t step = std::min(want_floats - read_floats, kChunkFloats);
        const size_t got = state->capture_ring.read(tmp, step);
        if (got > 0) {
            std::memcpy(
                reinterpret_cast<uint8_t*>(elems) + read_floats * sizeof(float),
                tmp,
                got * sizeof(float));
            read_floats += got;
        }
        if (got < step) {
            break;
        }
    }
    env->ReleaseByteArrayElements(out_bytes, elems, 0);
    return static_cast<jint>(read_floats * sizeof(float));
}

extern "C" JNIEXPORT jfloat JNICALL
Java_com_crackrammer_prismlink_LowLatencyAudioBridge_nativePlaybackBufferedMs(
    JNIEnv* /*env*/,
    jobject /*thiz*/,
    jlong handle) {
    auto* state = state_from_handle(handle);
    if (state == nullptr || state->out_channels <= 0) {
        return 0.0f;
    }
    const size_t samples = state->playback_ring.available_to_read();
    return static_cast<float>(samples) / (48.0f * static_cast<float>(state->out_channels));
}

extern "C" JNIEXPORT void JNICALL
Java_com_crackrammer_prismlink_LowLatencyAudioBridge_nativeStop(
    JNIEnv* /*env*/,
    jobject /*thiz*/,
    jlong handle) {
    auto* holder = reinterpret_cast<BridgeHandle*>(handle);
    if (holder == nullptr) {
        return;
    }
    if (AAudioBridgeState* state = holder->get(); state != nullptr) {
        state->shutting_down.store(true, std::memory_order_release);
        std::lock_guard<std::mutex> lock(state->stream_mu);
        close_stream(state->out_stream);
        close_stream(state->in_stream);
    }
    // Releasing the owner handle drops our strong refcount; any still-running detached reopen
    // thread keeps its own `shared_ptr<AAudioBridgeState>` alive until it wakes and exits cleanly.
    delete holder;
}
