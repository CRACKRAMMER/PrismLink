/* Thin ISO C99 synchronous PipeWire multi-channel system audio (Sink Monitor) capture shim.
 * - Captures system audio directly via PW_KEY_STREAM_CAPTURE_SINK = "true" (zero third-party drivers).
 * - Supports 2.0 (2ch), 5.1 (6ch), and 7.1 (8ch) at 48 kHz F32LE interleaved PCM.
 * - Zero C threads/state machines; driven by Rust dedicated OS audio thread with RAII Drop. */

#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include <pipewire/pipewire.h>
#include <pipewire/thread-loop.h>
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
 * as a standard selectable input source to Discord, Zoom, OBS, games, and browsers.
 *
 * CRITICAL ROUTING & QUALITY GUARANTEES:
 * 1. Creates `prismlink_virtual_mic` (`support.null-audio-sink`, `Audio/Source/Virtual`)
 *    and an internal non-autoconnecting feeder stream (`Audio/Source/Internal`,
 *    `node.autoconnect=false`, `node.dont-fallback=true`, `node.dont-move=true`).
 * 2. Why explicit `link-factory` port linking instead of WirePlumber `target.object`:
 *    WirePlumber's `canLink()` rejects linking a `Stream/Output/Audio` playback stream to
 *    an `Audio/Source/Virtual` node (both have `item.node.direction == "output"`), causing
 *    WirePlumber to either fall back to physical speakers (speaker leak!) or destroy the
 *    feeder node when `node.dont-fallback=true` (total silence!).
 *    Explicitly linking `feeder:capture_MONO -> prismlink_virtual_mic:input_MONO` via
 *    PipeWire's `link-factory` with exact port IDs guarantees:
 *      - Audio ALWAYS reaches `prismlink_virtual_mic:capture_MONO` (OBS/Chrome/Discord/etc.)
 *      - Zero speaker leakage (mathematically impossible: no playback stream, no autoconnect)
 *      - Zero spurious app entry in PulseAudio/KDE volume mixers (`Audio/Source/Internal`).
 * 3. Runs on a dedicated `pw_thread_loop` with `PW_STREAM_FLAG_RT_PROCESS`, lock-free
 *    power-of-two atomic SPSC ring, adaptive pre-buffering (>= 35ms), 2ms fade-in,
 *    5ms crossfaded overrun trim, and 3ms smooth fade-out on underrun (zero pops/clicks).
 * ============================================================================ */

#define PL_VMIC_RING_CAP 16384U
#define PL_VMIC_RING_MASK (PL_VMIC_RING_CAP - 1U)
#define PL_VMIC_MAX_CHANNELS 2U

typedef struct PlPwVirtualMic {
    struct pw_thread_loop *thread_loop;
    struct pw_context *context;
    struct pw_core *core;
    struct spa_hook core_listener;
    struct pw_registry *registry;
    struct spa_hook registry_listener;
    struct pw_proxy *virtual_node;
    struct spa_hook node_listener;
    struct pw_stream *stream;
    struct spa_hook stream_listener;
    struct pw_proxy *link_proxy[PL_VMIC_MAX_CHANNELS];
    uint32_t sample_rate;
    uint32_t channels;
    uint32_t bound_node_id;
    uint32_t stream_node_id;
    uint32_t in_port_id[PL_VMIC_MAX_CHANNELS];
    uint32_t out_port_id[PL_VMIC_MAX_CHANNELS];
    int sync_seq;
    int sync_done;
    int primed;
    _Atomic int reset_requested;
    _Atomic int streaming;
    float last_sample[PL_VMIC_MAX_CHANNELS];
    float ring[PL_VMIC_RING_CAP];
    _Atomic uint32_t read_pos;
    _Atomic uint32_t write_pos;
} PlPwVirtualMic;

static uint64_t pl_monotonic_ms(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0U;
    }
    return (uint64_t)ts.tv_sec * 1000U + (uint64_t)(ts.tv_nsec / 1000000L);
}

static uint32_t pl_vmic_link_channels(const PlPwVirtualMic *vm) {
    uint32_t ch = (vm && vm->channels > 0U) ? vm->channels : 1U;
    return (ch <= PL_VMIC_MAX_CHANNELS) ? ch : PL_VMIC_MAX_CHANNELS;
}

static int pl_vmic_all_linked(const PlPwVirtualMic *vm) {
    uint32_t ch_count = pl_vmic_link_channels(vm);
    for (uint32_t ch = 0; ch < ch_count; ch++) {
        if (!vm->link_proxy[ch]) {
            return 0;
        }
    }
    return 1;
}

static void pl_vmic_maybe_link(PlPwVirtualMic *vm) {
    if (!vm || !vm->core) {
        return;
    }
    if (vm->bound_node_id == SPA_ID_INVALID || vm->stream_node_id == SPA_ID_INVALID) {
        return;
    }
    uint32_t ch_count = pl_vmic_link_channels(vm);
    int created_any = 0;
    for (uint32_t ch = 0; ch < ch_count; ch++) {
        if (vm->link_proxy[ch]) {
            continue;
        }
        if (vm->out_port_id[ch] == SPA_ID_INVALID || vm->in_port_id[ch] == SPA_ID_INVALID) {
            continue;
        }
        char out_node_str[32];
        char out_port_str[32];
        char in_node_str[32];
        char in_port_str[32];
        snprintf(out_node_str, sizeof(out_node_str), "%u", vm->stream_node_id);
        snprintf(out_port_str, sizeof(out_port_str), "%u", vm->out_port_id[ch]);
        snprintf(in_node_str, sizeof(in_node_str), "%u", vm->bound_node_id);
        snprintf(in_port_str, sizeof(in_port_str), "%u", vm->in_port_id[ch]);

        struct pw_properties *link_props = pw_properties_new(
            PW_KEY_LINK_OUTPUT_NODE, out_node_str,
            PW_KEY_LINK_OUTPUT_PORT, out_port_str,
            PW_KEY_LINK_INPUT_NODE, in_node_str,
            PW_KEY_LINK_INPUT_PORT, in_port_str,
            PW_KEY_LINK_PASSIVE, "true",
            PW_KEY_OBJECT_LINGER, "false",
            NULL
        );
        if (!link_props) {
            continue;
        }
        vm->link_proxy[ch] = pw_core_create_object(
            vm->core,
            "link-factory",
            PW_TYPE_INTERFACE_Link,
            PW_VERSION_LINK,
            &link_props->dict,
            0
        );
        pw_properties_free(link_props);
        if (vm->link_proxy[ch]) {
            created_any = 1;
        }
    }
    if (created_any && vm->thread_loop) {
        pw_thread_loop_signal(vm->thread_loop, false);
    }
}

static void on_vmic_registry_global(
    void *userdata,
    uint32_t id,
    uint32_t permissions,
    const char *type,
    uint32_t version,
    const struct spa_dict *props
) {
    (void)permissions;
    (void)version;
    PlPwVirtualMic *vm = (PlPwVirtualMic *)userdata;
    if (!vm || !type || !props || strcmp(type, PW_TYPE_INTERFACE_Port) != 0) {
        return;
    }
    const char *node_str = spa_dict_lookup(props, PW_KEY_NODE_ID);
    const char *dir = spa_dict_lookup(props, PW_KEY_PORT_DIRECTION);
    const char *pid_str = spa_dict_lookup(props, PW_KEY_PORT_ID);
    if (!node_str || !dir) {
        return;
    }
    uint32_t nid = (uint32_t)strtoul(node_str, NULL, 10);
    uint32_t pid = pid_str ? (uint32_t)strtoul(pid_str, NULL, 10) : 0U;
    if (pid >= PL_VMIC_MAX_CHANNELS) {
        return;
    }
    if (nid == vm->bound_node_id && strcmp(dir, "in") == 0) {
        vm->in_port_id[pid] = id;
        pl_vmic_maybe_link(vm);
    } else if (nid == vm->stream_node_id && strcmp(dir, "out") == 0) {
        vm->out_port_id[pid] = id;
        pl_vmic_maybe_link(vm);
    }
}

static void on_vmic_registry_global_remove(void *userdata, uint32_t id) {
    PlPwVirtualMic *vm = (PlPwVirtualMic *)userdata;
    if (!vm) {
        return;
    }
    for (uint32_t ch = 0; ch < PL_VMIC_MAX_CHANNELS; ch++) {
        int removed = 0;
        if (vm->in_port_id[ch] == id) {
            vm->in_port_id[ch] = SPA_ID_INVALID;
            removed = 1;
        }
        if (vm->out_port_id[ch] == id) {
            vm->out_port_id[ch] = SPA_ID_INVALID;
            removed = 1;
        }
        if (removed && vm->link_proxy[ch]) {
            pw_proxy_destroy(vm->link_proxy[ch]);
            vm->link_proxy[ch] = NULL;
        }
    }
}

static const struct pw_registry_events PL_PW_VMIC_REGISTRY_EVENTS = {
    .version = PW_VERSION_REGISTRY_EVENTS,
    .global = on_vmic_registry_global,
    .global_remove = on_vmic_registry_global_remove,
};

static void on_vmic_core_done(void *userdata, uint32_t id, int seq) {
    PlPwVirtualMic *vm = (PlPwVirtualMic *)userdata;
    if (vm && id == PW_ID_CORE && seq == vm->sync_seq) {
        vm->sync_done = 1;
        pw_thread_loop_signal(vm->thread_loop, false);
    }
}

static const struct pw_core_events PL_PW_VMIC_CORE_EVENTS = {
    .version = PW_VERSION_CORE_EVENTS,
    .done = on_vmic_core_done,
};

static void on_vmic_node_bound(void *userdata, uint32_t global_id) {
    PlPwVirtualMic *vm = (PlPwVirtualMic *)userdata;
    if (vm) {
        vm->bound_node_id = global_id;
        pl_vmic_maybe_link(vm);
        pw_thread_loop_signal(vm->thread_loop, false);
    }
}

static const struct pw_proxy_events PL_PW_VMIC_PROXY_EVENTS = {
    .version = PW_VERSION_PROXY_EVENTS,
    .bound = on_vmic_node_bound,
};

static void on_vmic_state_changed(
    void *userdata,
    enum pw_stream_state old,
    enum pw_stream_state state,
    const char *error
) {
    (void)old;
    (void)error;
    PlPwVirtualMic *vm = (PlPwVirtualMic *)userdata;
    if (!vm || !vm->stream) {
        return;
    }
    uint32_t nid = pw_stream_get_node_id(vm->stream);
    if (nid != SPA_ID_INVALID && vm->stream_node_id != nid) {
        vm->stream_node_id = nid;
        pl_vmic_maybe_link(vm);
        if (vm->thread_loop) {
            pw_thread_loop_signal(vm->thread_loop, false);
        }
    }
    if (state == PW_STREAM_STATE_STREAMING) {
        /* Signal the RT consumer thread to flush stale samples without racing on RT-owned fields. */
        atomic_store_explicit(&vm->reset_requested, 1, memory_order_release);
        atomic_store_explicit(&vm->streaming, 1, memory_order_release);
    } else {
        atomic_store_explicit(&vm->streaming, 0, memory_order_release);
        atomic_store_explicit(&vm->reset_requested, 1, memory_order_release);
    }
}

/* Real-time PipeWire audio callback (lock-free SPSC consumer). */
static void on_vmic_process(void *userdata) {
    PlPwVirtualMic *vm = (PlPwVirtualMic *)userdata;
    atomic_store_explicit(&vm->streaming, 1, memory_order_release);
    struct pw_buffer *b = pw_stream_dequeue_buffer(vm->stream);
    if (!b) {
        return;
    }
    struct spa_buffer *buf = b->buffer;
    if (buf && buf->n_datas > 0 && buf->datas[0].data) {
        float *dst = (float *)buf->datas[0].data;
        uint32_t ch = vm->channels > 0U ? vm->channels : 1U;
        uint32_t rate = vm->sample_rate > 0U ? vm->sample_rate : 48000U;
        uint32_t max_frames = buf->datas[0].maxsize / (uint32_t)(sizeof(float) * ch);
        uint32_t req_frames = b->requested > 0 ? (uint32_t)b->requested : 480U;
        if (req_frames > max_frames) {
            req_frames = max_frames;
        }
        uint32_t n_samples = req_frames * ch;

        uint32_t w = atomic_load_explicit(&vm->write_pos, memory_order_acquire);
        uint32_t r = atomic_load_explicit(&vm->read_pos, memory_order_relaxed);
        if (atomic_exchange_explicit(&vm->reset_requested, 0, memory_order_acq_rel)) {
            r = w;
            vm->primed = 0;
            vm->last_sample[0] = 0.0f;
            vm->last_sample[1] = 0.0f;
            atomic_store_explicit(&vm->read_pos, r, memory_order_release);
        }
        uint32_t avail = w - r;

        /* Adaptive pre-buffer & high-water thresholds: ALWAYS larger than both PipeWire's
         * 1024-sample quantum (21.3ms) and 20ms WebRTC packets (960 samples). */
        uint32_t target_water = (rate * 35U / 1000U) * ch;
        if (target_water < n_samples * 2U) {
            target_water = n_samples * 2U;
        }
        uint32_t high_water = (rate * 85U / 1000U) * ch;
        if (high_water < n_samples * 4U) {
            high_water = n_samples * 4U;
        }
        if (high_water > PL_VMIC_RING_CAP - 1024U) {
            high_water = PL_VMIC_RING_CAP - 1024U;
        }
        if (target_water >= high_water) {
            target_water = high_water / 2U;
        }
        target_water -= (target_water % ch);
        high_water -= (high_water % ch);

        if (!vm->primed) {
            if (avail > high_water) {
                r = w - target_water;
                avail = target_water;
            }
            if (avail < target_water) {
                memset(dst, 0, (size_t)n_samples * sizeof(float));
                atomic_store_explicit(&vm->read_pos, r, memory_order_release);
            } else {
                uint32_t avail_frames = avail / ch;
                uint32_t play_frames = (req_frames < avail_frames) ? req_frames : avail_frames;
                vm->primed = (play_frames == req_frames) ? 1 : 0;
                /* 2ms linear fade-in on talkspurt onset to prevent step pop */
                uint32_t fade_frames = (play_frames < 96U) ? play_frames : 96U;
                for (uint32_t f = 0; f < play_frames; f++) {
                    float gain = (f < fade_frames)
                        ? ((float)(f + 1U) / (float)fade_frames)
                        : 1.0f;
                    for (uint32_t c = 0; c < ch; c++) {
                        float s = vm->ring[r & PL_VMIC_RING_MASK] * gain;
                        r++;
                        dst[f * ch + c] = s;
                        if (c < 2U) vm->last_sample[c] = s;
                    }
                }
                if (play_frames < req_frames) {
                    memset(
                        dst + (size_t)play_frames * (size_t)ch,
                        0,
                        (size_t)(req_frames - play_frames) * (size_t)ch * sizeof(float)
                    );
                    vm->last_sample[0] = 0.0f;
                    vm->last_sample[1] = 0.0f;
                }
                atomic_store_explicit(&vm->read_pos, r, memory_order_release);
            }
        } else if (avail > high_water) {
            /* Smooth 5ms crossfaded latency trim when producer drifts ahead of high_water */
            uint32_t new_r = w - target_water;
            uint32_t new_avail_frames = target_water / ch;
            uint32_t play_frames = (req_frames < new_avail_frames) ? req_frames : new_avail_frames;
            uint32_t xfade_frames = (play_frames < 240U) ? play_frames : 240U;
            for (uint32_t f = 0; f < play_frames; f++) {
                float t = (f < xfade_frames)
                    ? ((float)(f + 1U) / (float)xfade_frames)
                    : 1.0f;
                for (uint32_t c = 0; c < ch; c++) {
                    float s_new = vm->ring[(new_r + f * ch + c) & PL_VMIC_RING_MASK];
                    float s_out = s_new;
                    if (f < xfade_frames) {
                        float s_old = vm->ring[(r + f * ch + c) & PL_VMIC_RING_MASK];
                        s_out = s_old * (1.0f - t) + s_new * t;
                    }
                    dst[f * ch + c] = s_out;
                    if (c < 2U) vm->last_sample[c] = s_out;
                }
            }
            if (play_frames < req_frames) {
                memset(
                    dst + (size_t)play_frames * (size_t)ch,
                    0,
                    (size_t)(req_frames - play_frames) * (size_t)ch * sizeof(float)
                );
                vm->last_sample[0] = 0.0f;
                vm->last_sample[1] = 0.0f;
                vm->primed = 0;
            }
            r = new_r + play_frames * ch;
            atomic_store_explicit(&vm->read_pos, r, memory_order_release);
        } else {
            uint32_t underrun_frames = 0;
            int hit_underrun = 0;
            for (uint32_t f = 0; f < req_frames; f++) {
                if ((uint32_t)(w - r) >= ch) {
                    for (uint32_t c = 0; c < ch; c++) {
                        float s = vm->ring[r & PL_VMIC_RING_MASK];
                        r++;
                        dst[f * ch + c] = s;
                        if (c < 2U) vm->last_sample[c] = s;
                    }
                } else {
                    if (!hit_underrun) {
                        hit_underrun = 1;
                        underrun_frames = 0;
                    }
                    /* Smooth 3ms fade-out to 0.0f on underrun (zero sharp clicks) */
                    if (underrun_frames < 144U) {
                        float gain = 1.0f - ((float)(underrun_frames + 1U) / 144.0f);
                        for (uint32_t c = 0; c < ch; c++) {
                            float prev = (c < 2U) ? vm->last_sample[c] : 0.0f;
                            dst[f * ch + c] = prev * gain;
                        }
                        underrun_frames++;
                    } else {
                        for (uint32_t c = 0; c < ch; c++) {
                            dst[f * ch + c] = 0.0f;
                            if (c < 2U) vm->last_sample[c] = 0.0f;
                        }
                    }
                }
            }
            if (hit_underrun) {
                vm->primed = 0;
            }
            atomic_store_explicit(&vm->read_pos, r, memory_order_release);
        }

        if (buf->datas[0].chunk) {
            buf->datas[0].chunk->offset = 0;
            buf->datas[0].chunk->stride = (int32_t)(sizeof(float) * ch);
            buf->datas[0].chunk->size = n_samples * (uint32_t)sizeof(float);
        }
    }
    pw_stream_queue_buffer(vm->stream, b);
}

static const struct pw_stream_events PL_PW_VMIC_EVENTS = {
    .version = PW_VERSION_STREAM_EVENTS,
    .state_changed = on_vmic_state_changed,
    .process = on_vmic_process,
};

void pl_pw_vmic_destroy(PlPwVirtualMic *vm) {
    if (!vm) {
        return;
    }
    if (vm->thread_loop) {
        pw_thread_loop_stop(vm->thread_loop);
    }
    for (uint32_t ch = 0; ch < PL_VMIC_MAX_CHANNELS; ch++) {
        if (vm->link_proxy[ch]) {
            pw_proxy_destroy(vm->link_proxy[ch]);
            vm->link_proxy[ch] = NULL;
        }
    }
    if (vm->stream) {
        pw_stream_destroy(vm->stream);
    }
    if (vm->virtual_node) {
        pw_proxy_destroy(vm->virtual_node);
    }
    if (vm->registry) {
        pw_proxy_destroy((struct pw_proxy *)vm->registry);
    }
    if (vm->core) {
        pw_core_disconnect(vm->core);
    }
    if (vm->context) {
        pw_context_destroy(vm->context);
    }
    if (vm->thread_loop) {
        pw_thread_loop_destroy(vm->thread_loop);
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
    vm->bound_node_id = SPA_ID_INVALID;
    vm->stream_node_id = SPA_ID_INVALID;
    for (uint32_t ch = 0; ch < PL_VMIC_MAX_CHANNELS; ch++) {
        vm->in_port_id[ch] = SPA_ID_INVALID;
        vm->out_port_id[ch] = SPA_ID_INVALID;
    }
    atomic_init(&vm->streaming, 0);
    atomic_init(&vm->read_pos, 0U);
    atomic_init(&vm->write_pos, 0U);

    vm->thread_loop = pw_thread_loop_new("prismlink-pw-vmic-rt", NULL);
    if (!vm->thread_loop) {
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "pw_thread_loop_new(vmic) failed");
        pl_pw_vmic_destroy(vm);
        return NULL;
    }
    if (pw_thread_loop_start(vm->thread_loop) < 0) {
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "pw_thread_loop_start(vmic) failed");
        pl_pw_vmic_destroy(vm);
        return NULL;
    }

    pw_thread_loop_lock(vm->thread_loop);

    vm->context = pw_context_new(pw_thread_loop_get_loop(vm->thread_loop), NULL, 0);
    if (!vm->context) {
        pw_thread_loop_unlock(vm->thread_loop);
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "pw_context_new(vmic) failed");
        pl_pw_vmic_destroy(vm);
        return NULL;
    }
    vm->core = pw_context_connect(vm->context, NULL, 0);
    if (!vm->core) {
        pw_thread_loop_unlock(vm->thread_loop);
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_context_connect(vmic) failed: %s", strerror(errno));
        }
        pl_pw_vmic_destroy(vm);
        return NULL;
    }
    pw_core_add_listener(vm->core, &vm->core_listener, &PL_PW_VMIC_CORE_EVENTS, vm);

    char latency_str[32];
    uint32_t quantum = (vm->sample_rate * (frame_duration_ms > 0 ? frame_duration_ms : 10U)) / 1000U;
    if (quantum < 256U) quantum = 256U;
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
        pw_thread_loop_unlock(vm->thread_loop);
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
        pw_thread_loop_unlock(vm->thread_loop);
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_core_create_object(Audio/Source/Virtual) failed");
        }
        pl_pw_vmic_destroy(vm);
        return NULL;
    }
    pw_proxy_add_listener(vm->virtual_node, &vm->node_listener, &PL_PW_VMIC_PROXY_EVENTS, vm);

    /* 2. Create internal non-autoconnecting feeder stream (`Audio/Source/Internal` +
     * `node.autoconnect=false` + `node.dont-fallback=true` + `node.dont-move=true`).
     * WirePlumber will never route it to physical speakers, never destroy it, and
     * pipewire-pulse will not show a spurious Playback entry in volume mixers. */
    vm->stream = pw_stream_new(
        vm->core,
        "prismlink-vmic-feeder",
        pw_properties_new(
            PW_KEY_MEDIA_TYPE, "Audio",
            PW_KEY_MEDIA_CLASS, "Audio/Source/Internal",
            PW_KEY_NODE_NAME, "prismlink_vmic_feeder",
            "node.virtual", "true",
            "node.autoconnect", "false",
            "node.dont-fallback", "true",
            "node.dont-reconnect", "true",
            "node.dont-move", "true",
            "node.passive", "true",
            "stream.dont-remix", "true",
            PW_KEY_NODE_LATENCY, latency_str,
            NULL
        )
    );
    if (!vm->stream) {
        pw_thread_loop_unlock(vm->thread_loop);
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

    int ret = pw_stream_connect(
        vm->stream,
        PW_DIRECTION_OUTPUT,
        PW_ID_ANY,
        (enum pw_stream_flags)(
            PW_STREAM_FLAG_MAP_BUFFERS
            | PW_STREAM_FLAG_RT_PROCESS
            | PW_STREAM_FLAG_DONT_RECONNECT
        ),
        params,
        1
    );
    if (ret < 0) {
        pw_thread_loop_unlock(vm->thread_loop);
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_stream_connect(vmic feeder) failed: %d", ret);
        }
        pl_pw_vmic_destroy(vm);
        return NULL;
    }

    /* 3. Wait up to 3s until both `prismlink_virtual_mic` and `prismlink_vmic_feeder` have bound IDs. */
    vm->sync_done = 0;
    vm->sync_seq = pw_core_sync(vm->core, PW_ID_CORE, 0);
    uint64_t bind_deadline = pl_monotonic_ms() + 3000U;
    for (int tries = 0;
         tries < 32
         && (!vm->sync_done || vm->bound_node_id == SPA_ID_INVALID || vm->stream_node_id == SPA_ID_INVALID);
         tries++) {
        if (pl_monotonic_ms() >= bind_deadline) {
            break;
        }
        (void)pw_thread_loop_timed_wait(vm->thread_loop, 1);
        if (vm->stream_node_id == SPA_ID_INVALID && vm->stream) {
            uint32_t nid = pw_stream_get_node_id(vm->stream);
            if (nid != SPA_ID_INVALID) {
                vm->stream_node_id = nid;
            }
        }
    }
    if (vm->bound_node_id == SPA_ID_INVALID || vm->stream_node_id == SPA_ID_INVALID) {
        pw_thread_loop_unlock(vm->thread_loop);
        if (err_buf && err_cap > 0) {
            snprintf(
                err_buf,
                err_cap,
                "PipeWire virtual mic failed to bind node IDs (vnode=%u feeder=%u)",
                vm->bound_node_id,
                vm->stream_node_id
            );
        }
        pl_pw_vmic_destroy(vm);
        return NULL;
    }

    /* 4. Subscribe to PipeWire registry AFTER both node IDs are known so the initial global
     * dump + any delayed WirePlumber si-audio-adapter port creation triggers exact port links
     * (`prismlink_vmic_feeder:out -> prismlink_virtual_mic:in`) via `link-factory`. */
    vm->registry = pw_core_get_registry(vm->core, PW_VERSION_REGISTRY, 0);
    if (!vm->registry) {
        pw_thread_loop_unlock(vm->thread_loop);
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "pw_core_get_registry(vmic) failed");
        pl_pw_vmic_destroy(vm);
        return NULL;
    }
    pw_registry_add_listener(vm->registry, &vm->registry_listener, &PL_PW_VMIC_REGISTRY_EVENTS, vm);

    uint64_t link_deadline = pl_monotonic_ms() + 3000U;
    for (int tries = 0; tries < 32 && !pl_vmic_all_linked(vm); tries++) {
        if (pl_monotonic_ms() >= link_deadline) {
            break;
        }
        (void)pw_thread_loop_timed_wait(vm->thread_loop, 1);
    }
    int linked_ok = pl_vmic_all_linked(vm);
    pw_thread_loop_unlock(vm->thread_loop);
    if (!linked_ok) {
        if (err_buf && err_cap > 0) {
            snprintf(
                err_buf,
                err_cap,
                "PipeWire virtual mic failed to link feeder (%u) -> virtual_mic (%u)",
                vm->stream_node_id,
                vm->bound_node_id
            );
        }
        pl_pw_vmic_destroy(vm);
        return NULL;
    }
    return vm;
}

/* Lock-free SPSC producer: called from Rust mixer/vmic thread immediately upon frame arrival. */
void pl_pw_vmic_push_f32(PlPwVirtualMic *vm, const float *samples, uint32_t sample_count) {
    if (!vm || !samples || sample_count == 0U) {
        return;
    }
    /* When no Linux app is capturing from `prismlink_virtual_mic`, skip buffering so stale speech
     * never bursts out minutes later when Discord/OBS/Chrome opens the virtual microphone. */
    if (!atomic_load_explicit(&vm->streaming, memory_order_acquire)) {
        return;
    }
    uint32_t w = atomic_load_explicit(&vm->write_pos, memory_order_relaxed);
    uint32_t r = atomic_load_explicit(&vm->read_pos, memory_order_acquire);
    uint32_t used = w - r;
    uint32_t free_space = (used < PL_VMIC_RING_CAP) ? (PL_VMIC_RING_CAP - used - 1U) : 0U;
    uint32_t to_write = (sample_count < free_space) ? sample_count : free_space;
    uint32_t ch = vm->channels > 0U ? vm->channels : 1U;
    to_write -= (to_write % ch);
    for (uint32_t i = 0; i < to_write; i++) {
        vm->ring[(w + i) & PL_VMIC_RING_MASK] = samples[i];
    }
    atomic_store_explicit(&vm->write_pos, w + to_write, memory_order_release);
}

int pl_pw_vmic_iterate(PlPwVirtualMic *vm, int timeout_ms) {
    (void)timeout_ms;
    return (vm && vm->thread_loop) ? 0 : -1;
}
