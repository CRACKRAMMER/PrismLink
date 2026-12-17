/* Zero-thread thin C++17 C-ABI wrapper around Google WebRTC AudioProcessing (AEC3 + NS + HPF).
 * Strictly compiled ONLY when `webrtc-audio-processing-1` is detected via pkg-config.
 * Every handle is owned by Rust RAII Drop.
 */

#include <modules/audio_processing/include/audio_processing.h>
#include <api/scoped_refptr.h>

#include <algorithm>
#include <cstdint>
#include <cstring>
#include <new>

extern "C" {

struct PlWebRtcAec3 {
    rtc::scoped_refptr<webrtc::AudioProcessing> apm;
    int sample_rate;
    int frame_samples;
    int stream_delay_ms;
    int enabled;
};

PlWebRtcAec3 *pl_aec3_create(int sample_rate_hz) {
    if (sample_rate_hz != 48000 && sample_rate_hz != 32000 && sample_rate_hz != 16000) {
        sample_rate_hz = 48000;
    }
    PlWebRtcAec3 *ctx = new (std::nothrow) PlWebRtcAec3();
    if (!ctx) {
        return nullptr;
    }
    ctx->apm = webrtc::AudioProcessingBuilder().Create();
    if (!ctx->apm) {
        delete ctx;
        return nullptr;
    }
    ctx->sample_rate = sample_rate_hz;
    ctx->frame_samples = sample_rate_hz / 100; /* 10ms WebRTC standard block (480 @ 48kHz) */
    ctx->stream_delay_ms = 20;
    ctx->enabled = 1;

    webrtc::AudioProcessing::Config cfg;
    cfg.echo_canceller.enabled = true;
    cfg.echo_canceller.mobile_mode = false; /* Full desktop EchoCanceller3 (AEC3) */
    cfg.echo_canceller.enforce_high_pass_filtering = true;
    cfg.high_pass_filter.enabled = true;
    cfg.high_pass_filter.apply_in_full_band = true;
    cfg.noise_suppression.enabled = true;
    cfg.noise_suppression.level = webrtc::AudioProcessing::Config::NoiseSuppression::kModerate;
    cfg.noise_suppression.analyze_linear_aec_output_when_available = true;
    cfg.gain_controller2.enabled = false;
    cfg.gain_controller2.adaptive_digital.enabled = false;
    ctx->apm->ApplyConfig(cfg);
    return ctx;
}

void pl_aec3_configure(
    PlWebRtcAec3 *ctx,
    int aec_enabled,
    int ns_level,
    int agc_enabled,
    int hpf_enabled
) {
    if (!ctx || !ctx->apm) {
        return;
    }
    webrtc::AudioProcessing::Config cfg = ctx->apm->GetConfig();
    cfg.echo_canceller.enabled = (aec_enabled != 0);
    cfg.echo_canceller.mobile_mode = false;
    cfg.echo_canceller.enforce_high_pass_filtering = (hpf_enabled != 0);
    cfg.high_pass_filter.enabled = (hpf_enabled != 0);
    cfg.high_pass_filter.apply_in_full_band = true;
    switch (ns_level) {
        case 0:
            cfg.noise_suppression.enabled = false;
            break;
        case 1:
            cfg.noise_suppression.enabled = true;
            cfg.noise_suppression.level = webrtc::AudioProcessing::Config::NoiseSuppression::kLow;
            break;
        case 2:
            cfg.noise_suppression.enabled = true;
            cfg.noise_suppression.level = webrtc::AudioProcessing::Config::NoiseSuppression::kModerate;
            break;
        default:
            cfg.noise_suppression.enabled = true;
            cfg.noise_suppression.level = webrtc::AudioProcessing::Config::NoiseSuppression::kHigh;
            break;
    }
    cfg.noise_suppression.analyze_linear_aec_output_when_available = true;
    cfg.gain_controller2.enabled = (agc_enabled != 0);
    cfg.gain_controller2.adaptive_digital.enabled = (agc_enabled != 0);
    ctx->apm->ApplyConfig(cfg);
    /* Keep outer enable active whenever any DSP block is requested */
    ctx->enabled = (aec_enabled || ns_level > 0 || agc_enabled || hpf_enabled) ? 1 : 0;
}

void pl_aec3_set_enabled(PlWebRtcAec3 *ctx, int enabled) {
    if (!ctx) {
        return;
    }
    ctx->enabled = enabled ? 1 : 0;
}

void pl_aec3_set_delay_ms(PlWebRtcAec3 *ctx, int delay_ms) {
    if (!ctx) {
        return;
    }
    ctx->stream_delay_ms = std::clamp(delay_ms, 0, 500);
}

int pl_aec3_feed_far_end_10ms(PlWebRtcAec3 *ctx, const float *mono_samples, int sample_count) {
    if (!ctx || !ctx->apm || !mono_samples || sample_count != ctx->frame_samples) {
        return -1;
    }
    if (!ctx->enabled) {
        return 0;
    }
    webrtc::StreamConfig sc(ctx->sample_rate, 1);
    float scratch[480];
    const float *in_ptrs[1] = { mono_samples };
    float *out_ptrs[1] = { scratch };
    return ctx->apm->ProcessReverseStream(in_ptrs, sc, sc, out_ptrs);
}

int pl_aec3_process_near_end_10ms(
    PlWebRtcAec3 *ctx,
    const float *near_mono,
    float *out_mono,
    int sample_count
) {
    if (!ctx || !ctx->apm || !near_mono || !out_mono || sample_count != ctx->frame_samples) {
        return -1;
    }
    if (!ctx->enabled) {
        std::memcpy(out_mono, near_mono, static_cast<size_t>(sample_count) * sizeof(float));
        return 0;
    }
    webrtc::StreamConfig sc(ctx->sample_rate, 1);
    ctx->apm->set_stream_delay_ms(ctx->stream_delay_ms);
    const float *in_ptrs[1] = { near_mono };
    float *out_ptrs[1] = { out_mono };
    return ctx->apm->ProcessStream(in_ptrs, sc, sc, out_ptrs);
}

void pl_aec3_destroy(PlWebRtcAec3 *ctx) {
    delete ctx;
}

} /* extern "C" */
