/* Thin ISO C99 synchronous PipeWire multi-channel system audio (Sink Monitor) capture shim.
 * - Captures system audio directly via PW_KEY_STREAM_CAPTURE_SINK = "true" (zero third-party drivers).
 * - Supports 2.0 (2ch), 5.1 (6ch), and 7.1 (8ch) at 48 kHz F32LE interleaved PCM.
 * - Zero C threads/state machines; driven by Rust dedicated OS audio thread with RAII Drop. */

#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>
#include <spa/pod/builder.h>

static pthread_once_t PL_PW_INIT_ONCE = PTHREAD_ONCE_INIT;
static void pl_pw_init_once_fn(void) {
    pw_init(NULL, NULL);
}

void pl_ensure_pw_init(void) {
    pthread_once(&PL_PW_INIT_ONCE, pl_pw_init_once_fn);
}

typedef void (*PlAudioPcmCallback)(void *userdata, const float *samples, uint32_t sample_count);

typedef struct PlPwAudioCap {
    struct pw_loop *loop;
    struct pw_context *context;
    struct pw_core *core;
    struct pw_stream *stream;
    struct spa_hook stream_listener;
    uint32_t channels;
    PlAudioPcmCallback cb;
    void *userdata;
} PlPwAudioCap;

static void on_audio_process(void *userdata) {
    PlPwAudioCap *cap = (PlPwAudioCap *)userdata;
    struct pw_buffer *b = pw_stream_dequeue_buffer(cap->stream);
    if (!b) {
        return;
    }
    struct spa_buffer *buf = b->buffer;
    if (buf && buf->n_datas > 0 && buf->datas[0].data && buf->datas[0].chunk && cap->cb) {
        uint32_t maxsize = buf->datas[0].maxsize;
        uint32_t offset = buf->datas[0].chunk->offset;
        uint32_t size = buf->datas[0].chunk->size;
        if (offset <= maxsize && size <= (maxsize - offset) && size >= sizeof(float)) {
            const uint8_t *raw = (const uint8_t *)buf->datas[0].data + offset;
            uint32_t n_floats = size / (uint32_t)sizeof(float);
            if ((((uintptr_t)raw) & (sizeof(float) - 1U)) == 0U) {
                cap->cb(cap->userdata, (const float *)raw, n_floats);
            } else {
                /* Unaligned SPA chunk: copy into aligned stack buffer to avoid UB */
                float aligned[1024];
                uint32_t rem = n_floats;
                const uint8_t *src = raw;
                while (rem > 0U) {
                    uint32_t take = rem > 1024U ? 1024U : rem;
                    memcpy(aligned, src, (size_t)take * sizeof(float));
                    cap->cb(cap->userdata, aligned, take);
                    src += (size_t)take * sizeof(float);
                    rem -= take;
                }
            }
        }
    }
    pw_stream_queue_buffer(cap->stream, b);
}

static const struct pw_stream_events PL_PW_AUDIO_EVENTS = {
    .version = PW_VERSION_STREAM_EVENTS,
    .process = on_audio_process,
};

void pl_pw_audio_destroy(PlPwAudioCap *cap) {
    if (!cap) {
        return;
    }
    if (cap->stream) {
        pw_stream_destroy(cap->stream);
    }
    if (cap->core) {
        pw_core_disconnect(cap->core);
    }
    if (cap->context) {
        pw_context_destroy(cap->context);
    }
    if (cap->loop) {
        pw_loop_destroy(cap->loop);
    }
    free(cap);
}

PlPwAudioCap *pl_pw_audio_create(
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t frame_duration_ms,
    const char *target_object,
    PlAudioPcmCallback cb,
    void *userdata,
    char *err_buf,
    size_t err_cap
) {
    pl_ensure_pw_init();

    PlPwAudioCap *cap = (PlPwAudioCap *)calloc(1, sizeof(PlPwAudioCap));
    if (!cap) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "out of memory allocating PlPwAudioCap");
        }
        return NULL;
    }
    cap->channels = channels;
    cap->cb = cb;
    cap->userdata = userdata;

    cap->loop = pw_loop_new(NULL);
    if (!cap->loop) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_loop_new failed");
        }
        pl_pw_audio_destroy(cap);
        return NULL;
    }

    cap->context = pw_context_new(cap->loop, NULL, 0);
    if (!cap->context) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_context_new failed");
        }
        pl_pw_audio_destroy(cap);
        return NULL;
    }

    cap->core = pw_context_connect(cap->context, NULL, 0);
    if (!cap->core) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_context_connect failed: %s", strerror(errno));
        }
        pl_pw_audio_destroy(cap);
        return NULL;
    }

    char latency_str[32];
    uint32_t quantum = (sample_rate * (frame_duration_ms > 0 ? frame_duration_ms : 10)) / 1000;
    if (quantum < 128) quantum = 128;
    snprintf(latency_str, sizeof(latency_str), "%u/%u", quantum, sample_rate);

    struct pw_properties *props = pw_properties_new(
        PW_KEY_MEDIA_TYPE, "Audio",
        PW_KEY_MEDIA_CATEGORY, "Capture",
        PW_KEY_MEDIA_ROLE, "Game",
        PW_KEY_STREAM_CAPTURE_SINK, "true",
        PW_KEY_NODE_LATENCY, latency_str,
        NULL
    );
    if (props && target_object && target_object[0] != '\0' && strcmp(target_object, "auto") != 0) {
        pw_properties_set(props, PW_KEY_TARGET_OBJECT, target_object);
    }
    cap->stream = pw_stream_new(
        cap->core,
        "prismlink-system-audio",
        props
    );
    if (!cap->stream) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_stream_new(audio) failed");
        }
        pl_pw_audio_destroy(cap);
        return NULL;
    }

    pw_stream_add_listener(cap->stream, &cap->stream_listener, &PL_PW_AUDIO_EVENTS, cap);

    uint8_t pod_buf[512];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(pod_buf, sizeof(pod_buf));
    struct spa_audio_info_raw info;
    memset(&info, 0, sizeof(info));
    info.format = SPA_AUDIO_FORMAT_F32;
    info.rate = sample_rate;
    info.channels = channels;
    if (channels == 2) {
        info.position[0] = SPA_AUDIO_CHANNEL_FL;
        info.position[1] = SPA_AUDIO_CHANNEL_FR;
    } else if (channels == 6) {
        info.position[0] = SPA_AUDIO_CHANNEL_FL;
        info.position[1] = SPA_AUDIO_CHANNEL_FR;
        info.position[2] = SPA_AUDIO_CHANNEL_FC;
        info.position[3] = SPA_AUDIO_CHANNEL_LFE;
        info.position[4] = SPA_AUDIO_CHANNEL_RL;
        info.position[5] = SPA_AUDIO_CHANNEL_RR;
    } else if (channels == 8) {
        info.position[0] = SPA_AUDIO_CHANNEL_FL;
        info.position[1] = SPA_AUDIO_CHANNEL_FR;
        info.position[2] = SPA_AUDIO_CHANNEL_FC;
        info.position[3] = SPA_AUDIO_CHANNEL_LFE;
        info.position[4] = SPA_AUDIO_CHANNEL_RL;
        info.position[5] = SPA_AUDIO_CHANNEL_RR;
        info.position[6] = SPA_AUDIO_CHANNEL_SL;
        info.position[7] = SPA_AUDIO_CHANNEL_SR;
    }

    const struct spa_pod *params[1];
    params[0] = spa_format_audio_raw_build(&b, SPA_PARAM_EnumFormat, &info);

    int ret = pw_stream_connect(
        cap->stream,
        PW_DIRECTION_INPUT,
        PW_ID_ANY,
        (enum pw_stream_flags)(PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS),
        params,
        1
    );
    if (ret < 0) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_stream_connect(audio) failed: %d", ret);
        }
        pl_pw_audio_destroy(cap);
        return NULL;
    }
    return cap;
}

int pl_pw_audio_iterate(PlPwAudioCap *cap, int timeout_ms) {
    if (!cap || !cap->loop) {
        return -1;
    }
    int ret = pw_loop_iterate(cap->loop, timeout_ms);
    if (ret < 0 && ret != -EINTR) {
        return ret;
    }
    return 0;
}

/* ============================================================================
 * PipeWire native user-space Virtual Microphone (`Audio/Source/Virtual`)
 * Zero third-party drivers, zero sudo: exposes "PrismLink Virtual Microphone"
 * as a standard selectable input source to Discord, Zoom, games, and browsers.
 * ============================================================================ */

#define PL_VMIC_RING_CAP 16384U

typedef struct PlPwVirtualMic {
    struct pw_loop *loop;
    struct pw_context *context;
    struct pw_core *core;
    struct pw_proxy *virtual_node;
    struct pw_stream *stream;
    struct spa_hook stream_listener;
    uint32_t sample_rate;
    uint32_t channels;
    float ring[PL_VMIC_RING_CAP];
    uint32_t read_pos;
    uint32_t write_pos;
} PlPwVirtualMic;

static void on_vmic_process(void *userdata) {
    PlPwVirtualMic *vm = (PlPwVirtualMic *)userdata;
    struct pw_buffer *b = pw_stream_dequeue_buffer(vm->stream);
    if (!b) {
        return;
    }
    struct spa_buffer *buf = b->buffer;
    if (buf && buf->n_datas > 0 && buf->datas[0].data) {
        float *dst = (float *)buf->datas[0].data;
        uint32_t max_frames = buf->datas[0].maxsize / (uint32_t)(sizeof(float) * vm->channels);
        uint32_t req_frames = b->requested > 0 ? (uint32_t)b->requested : 480U;
        if (req_frames > max_frames) {
            req_frames = max_frames;
        }
        uint32_t n_samples = req_frames * vm->channels;
        for (uint32_t i = 0; i < n_samples; i++) {
            if (vm->read_pos != vm->write_pos) {
                dst[i] = vm->ring[vm->read_pos];
                vm->read_pos = (vm->read_pos + 1U) % PL_VMIC_RING_CAP;
            } else {
                dst[i] = 0.0f;
            }
        }
        if (buf->datas[0].chunk) {
            buf->datas[0].chunk->offset = 0;
            buf->datas[0].chunk->stride = (int32_t)(sizeof(float) * vm->channels);
            buf->datas[0].chunk->size = n_samples * (uint32_t)sizeof(float);
        }
    }
    pw_stream_queue_buffer(vm->stream, b);
}

static const struct pw_stream_events PL_PW_VMIC_EVENTS = {
    .version = PW_VERSION_STREAM_EVENTS,
    .process = on_vmic_process,
};

void pl_pw_vmic_destroy(PlPwVirtualMic *vm) {
    if (!vm) {
        return;
    }
    if (vm->stream) {
        pw_stream_destroy(vm->stream);
    }
    if (vm->virtual_node) {
        pw_proxy_destroy(vm->virtual_node);
    }
    if (vm->core) {
        pw_core_disconnect(vm->core);
    }
    if (vm->context) {
        pw_context_destroy(vm->context);
    }
    if (vm->loop) {
        pw_loop_destroy(vm->loop);
    }
    free(vm);
}

PlPwVirtualMic *pl_pw_vmic_create(
    const char *device_name,
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t frame_duration_ms,
    char *err_buf,
    size_t err_cap
) {
    pl_ensure_pw_init();

    PlPwVirtualMic *vm = (PlPwVirtualMic *)calloc(1, sizeof(PlPwVirtualMic));
    if (!vm) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "out of memory allocating PlPwVirtualMic");
        }
        return NULL;
    }
    vm->sample_rate = sample_rate > 0 ? sample_rate : 48000U;
    vm->channels = channels > 0 ? channels : 1U;

    vm->loop = pw_loop_new(NULL);
    if (!vm->loop) {
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "pw_loop_new(vmic) failed");
        pl_pw_vmic_destroy(vm);
        return NULL;
    }
    vm->context = pw_context_new(vm->loop, NULL, 0);
    if (!vm->context) {
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "pw_context_new(vmic) failed");
        pl_pw_vmic_destroy(vm);
        return NULL;
    }
    vm->core = pw_context_connect(vm->context, NULL, 0);
    if (!vm->core) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_context_connect(vmic) failed: %s", strerror(errno));
        }
        pl_pw_vmic_destroy(vm);
        return NULL;
    }

    char latency_str[32];
    uint32_t quantum = (vm->sample_rate * (frame_duration_ms > 0 ? frame_duration_ms : 10U)) / 1000U;
    if (quantum < 128U) quantum = 128U;
    snprintf(latency_str, sizeof(latency_str), "%u/%u", quantum, vm->sample_rate);

    const char *desc = (device_name && device_name[0] != '\0')
        ? device_name
        : "PrismLink Virtual Microphone";

    char ch_str[16];
    snprintf(ch_str, sizeof(ch_str), "%u", vm->channels);
    const char *pos_str = (vm->channels == 1U) ? "[ MONO ]" : "[ FL FR ]";

    /* 1. Create official PipeWire `Audio/Source/Virtual` node via `support.null-audio-sink`
     * adapter factory (`object.linger = false` so it auto-removes on disconnect). */
    struct pw_properties *node_props = pw_properties_new(
        PW_KEY_FACTORY_NAME, "support.null-audio-sink",
        PW_KEY_NODE_NAME, "prismlink_virtual_mic",
        PW_KEY_NODE_DESCRIPTION, desc,
        PW_KEY_MEDIA_CLASS, "Audio/Source/Virtual",
        PW_KEY_AUDIO_CHANNELS, ch_str,
        "audio.position", pos_str,
        "monitor.channel-volumes", "true",
        "object.linger", "false",
        NULL
    );
    if (!node_props) {
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "pw_properties_new(vmic) failed");
        pl_pw_vmic_destroy(vm);
        return NULL;
    }
    vm->virtual_node = pw_core_create_object(
        vm->core,
        "adapter",
        PW_TYPE_INTERFACE_Node,
        PW_VERSION_NODE,
        &node_props->dict,
        0
    );
    pw_properties_free(node_props);
    if (!vm->virtual_node) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_core_create_object(Audio/Source/Virtual) failed");
        }
        pl_pw_vmic_destroy(vm);
        return NULL;
    }
    /* Let PipeWire register the virtual source node before autoconnecting feeder stream */
    for (int i = 0; i < 4; i++) {
        pw_loop_iterate(vm->loop, 5);
    }

    /* 2. Connect a clean playback stream directly into `prismlink_virtual_mic`. */
    vm->stream = pw_stream_new(
        vm->core,
        "prismlink-vmic-feeder",
        pw_properties_new(
            PW_KEY_MEDIA_TYPE, "Audio",
            PW_KEY_MEDIA_CATEGORY, "Playback",
            PW_KEY_MEDIA_ROLE, "Communication",
            PW_KEY_TARGET_OBJECT, "prismlink_virtual_mic",
            PW_KEY_NODE_LATENCY, latency_str,
            NULL
        )
    );
    if (!vm->stream) {
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "pw_stream_new(vmic) failed");
        pl_pw_vmic_destroy(vm);
        return NULL;
    }

    pw_stream_add_listener(vm->stream, &vm->stream_listener, &PL_PW_VMIC_EVENTS, vm);

    uint8_t pod_buf[512];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(pod_buf, sizeof(pod_buf));
    struct spa_audio_info_raw info;
    memset(&info, 0, sizeof(info));
    info.format = SPA_AUDIO_FORMAT_F32;
    info.rate = vm->sample_rate;
    info.channels = vm->channels;
    if (vm->channels == 1U) {
        info.position[0] = SPA_AUDIO_CHANNEL_MONO;
    } else {
        info.position[0] = SPA_AUDIO_CHANNEL_FL;
        info.position[1] = SPA_AUDIO_CHANNEL_FR;
    }

    const struct spa_pod *params[1];
    params[0] = spa_format_audio_raw_build(&b, SPA_PARAM_EnumFormat, &info);

    /* Omit PW_STREAM_FLAG_RT_PROCESS so on_vmic_process runs synchronously on our pw_loop_iterate
     * thread, eliminating any cross-thread data race on `vm->ring` with `pl_pw_vmic_push_f32`. */
    int ret = pw_stream_connect(
        vm->stream,
        PW_DIRECTION_OUTPUT,
        PW_ID_ANY,
        (enum pw_stream_flags)(PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS),
        params,
        1
    );
    if (ret < 0) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_stream_connect(vmic) failed: %d", ret);
        }
        pl_pw_vmic_destroy(vm);
        return NULL;
    }
    return vm;
}

void pl_pw_vmic_push_f32(PlPwVirtualMic *vm, const float *samples, uint32_t sample_count) {
    if (!vm || !samples || sample_count == 0) {
        return;
    }
    for (uint32_t i = 0; i < sample_count; i++) {
        uint32_t next_w = (vm->write_pos + 1U) % PL_VMIC_RING_CAP;
        if (next_w == vm->read_pos) {
            /* Drop oldest sample on ring full to keep real-time voice latency tight */
            vm->read_pos = (vm->read_pos + 1U) % PL_VMIC_RING_CAP;
        }
        vm->ring[vm->write_pos] = samples[i];
        vm->write_pos = next_w;
    }
    /* High-water latency trim (~30 ms cap, trim back to ~15 ms) to prevent clock-drift buildup */
    uint32_t ch = vm->channels > 0U ? vm->channels : 1U;
    uint32_t rate = vm->sample_rate > 0U ? vm->sample_rate : 48000U;
    uint32_t high_water = (rate * 30U / 1000U) * ch;
    uint32_t target_water = (rate * 15U / 1000U) * ch;
    if (high_water < 960U * ch) high_water = 960U * ch;
    if (high_water >= PL_VMIC_RING_CAP - 1U) high_water = PL_VMIC_RING_CAP / 2U;
    if (target_water >= high_water) target_water = high_water / 2U;
    uint32_t avail = (vm->write_pos + PL_VMIC_RING_CAP - vm->read_pos) % PL_VMIC_RING_CAP;
    if (avail > high_water) {
        uint32_t drop = avail - target_water;
        /* Keep channel frame alignment when trimming */
        drop -= (drop % ch);
        vm->read_pos = (vm->read_pos + drop) % PL_VMIC_RING_CAP;
    }
}

int pl_pw_vmic_iterate(PlPwVirtualMic *vm, int timeout_ms) {
    if (!vm || !vm->loop) {
        return -1;
    }
    int ret = pw_loop_iterate(vm->loop, timeout_ms);
    if (ret < 0 && ret != -EINTR) {
        return ret;
    }
    return 0;
}
