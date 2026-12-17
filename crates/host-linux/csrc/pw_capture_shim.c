#include <drm_fourcc.h>
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <pipewire/pipewire.h>
#include <spa/buffer/buffer.h>
#include <spa/param/video/format-utils.h>
#include <spa/pod/builder.h>

extern void pl_ensure_pw_init(void);

typedef struct PlDmaBufDesc {
    uint32_t width;
    uint32_t height;
    uint32_t drm_fourcc;
    uint32_t num_planes;
    uint64_t modifier;
    int32_t fds[4];
    uint32_t offsets[4];
    uint32_t strides[4];
    uint32_t sizes[4];
    uint32_t data_type; /* 0 = DmaBuf, 1 = MemFd, 2 = MemPtr */
    uint32_t _pad;
    const uint8_t *cpu_ptr;
    const uint8_t *cpu_ptrs[4];
} PlDmaBufDesc;

typedef struct PlPwCapture {
    struct pw_loop *loop;
    struct pw_context *context;
    struct pw_core *core;
    struct pw_stream *stream;
    struct spa_hook stream_listener;

    int allow_shm_fallback;
    int ever_streaming;
    int stream_error; /* 0 = ok, -1 = stream error/unconnected, -2 = compositor delivered SHM while strict DMA-BUF */
    struct spa_video_info_raw video_info;
    uint32_t drm_fourcc;
    int has_format;
    int frame_ready;
    struct pw_buffer *active_buf;
    PlDmaBufDesc active_desc;
} PlPwCapture;

static uint32_t pl_spa_format_to_drm_fourcc(enum spa_video_format fmt) {
    switch (fmt) {
        case SPA_VIDEO_FORMAT_BGRx:
            return DRM_FORMAT_XRGB8888;
        case SPA_VIDEO_FORMAT_BGRA:
            return DRM_FORMAT_ARGB8888;
        case SPA_VIDEO_FORMAT_RGBx:
            return DRM_FORMAT_XBGR8888;
        case SPA_VIDEO_FORMAT_RGBA:
            return DRM_FORMAT_ABGR8888;
        case SPA_VIDEO_FORMAT_NV12:
            return DRM_FORMAT_NV12;
        default:
            return DRM_FORMAT_XRGB8888;
    }
}

static void on_stream_state_changed(
    void *userdata,
    enum pw_stream_state old,
    enum pw_stream_state state,
    const char *error
) {
    (void)old;
    (void)error;
    PlPwCapture *cap = (PlPwCapture *)userdata;
    if (!cap) {
        return;
    }
    if (state == PW_STREAM_STATE_STREAMING) {
        cap->ever_streaming = 1;
    } else if (state == PW_STREAM_STATE_ERROR) {
        cap->stream_error = -1;
    } else if (state == PW_STREAM_STATE_UNCONNECTED && cap->ever_streaming) {
        cap->stream_error = -1;
    }
}

static void on_param_changed(void *userdata, uint32_t id, const struct spa_pod *param) {
    PlPwCapture *cap = (PlPwCapture *)userdata;
    if (!param || id != SPA_PARAM_Format) {
        return;
    }
    memset(&cap->video_info, 0, sizeof(cap->video_info));
    if (spa_format_video_raw_parse(param, &cap->video_info) < 0) {
        return;
    }
    /* CRITICAL: When PipeWire negotiates an implicit modifier (SPA_VIDEO_FLAG_MODIFIER unset),
     * spa_format_video_raw_parse leaves modifier = 0 (LINEAR), which breaks tiled AMD/Intel BOs!
     * It MUST be DRM_FORMAT_MOD_INVALID so Mesa queries kernel BO tiling metadata. */
    if ((cap->video_info.flags & SPA_VIDEO_FLAG_MODIFIER) == 0) {
        cap->video_info.modifier = DRM_FORMAT_MOD_INVALID;
    }
    cap->drm_fourcc = pl_spa_format_to_drm_fourcc(cap->video_info.format);
    cap->has_format = 1;

    /* Hardware GPU path: strictly negotiate SPA_DATA_DmaBuf.
     * VM software-encoder fallback: allow MemFd / MemPtr (mapped by PipeWire) or linear DmaBuf. */
    uint8_t pod_buf[512];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(pod_buf, sizeof(pod_buf));
    const struct spa_pod *params[1];
    int data_types = cap->allow_shm_fallback
        ? ((1 << SPA_DATA_MemFd) | (1 << SPA_DATA_MemPtr) | (1 << SPA_DATA_DmaBuf))
        : (1 << SPA_DATA_DmaBuf);
    params[0] = (const struct spa_pod *)spa_pod_builder_add_object(
        &b,
        SPA_TYPE_OBJECT_ParamBuffers,
        SPA_PARAM_Buffers,
        SPA_PARAM_BUFFERS_buffers,
        SPA_POD_CHOICE_RANGE_Int(4, 2, 8),
        SPA_PARAM_BUFFERS_dataType,
        SPA_POD_CHOICE_FLAGS_Int(data_types)
    );
    pw_stream_update_params(cap->stream, params, 1);
}

static void on_process(void *userdata) {
    PlPwCapture *cap = (PlPwCapture *)userdata;
    if (!cap->has_format) {
        struct pw_buffer *drop = pw_stream_dequeue_buffer(cap->stream);
        if (drop) {
            pw_stream_queue_buffer(cap->stream, drop);
        }
        return;
    }

    /* Always keep only the newest DMA-BUF frame (drop older queued frames for zero latency) */
    struct pw_buffer *newest = NULL;
    struct pw_buffer *next = NULL;
    while ((next = pw_stream_dequeue_buffer(cap->stream)) != NULL) {
        if (newest) {
            pw_stream_queue_buffer(cap->stream, newest);
        }
        newest = next;
    }
    if (!newest) {
        return;
    }

    if (cap->active_buf) {
        pw_stream_queue_buffer(cap->stream, cap->active_buf);
        cap->active_buf = NULL;
    }

    struct spa_buffer *sb = newest->buffer;
    if (!sb || sb->n_datas == 0) {
        pw_stream_queue_buffer(cap->stream, newest);
        return;
    }
    if (sb->datas[0].chunk && (sb->datas[0].chunk->flags & SPA_CHUNK_FLAG_CORRUPTED)) {
        pw_stream_queue_buffer(cap->stream, newest);
        return;
    }

    uint32_t dt = sb->datas[0].type;
    if (!cap->allow_shm_fallback) {
        if (dt != SPA_DATA_DmaBuf || sb->datas[0].fd < 0) {
            if (dt == SPA_DATA_MemFd || dt == SPA_DATA_MemPtr) {
                /* Compositor delivered CPU/SHM buffers instead of DMA-BUF; signal caller
                 * to cleanly reconnect with SHM/SW fallback instead of dropping silently forever. */
                cap->stream_error = -2;
            }
            pw_stream_queue_buffer(cap->stream, newest);
            return;
        }
    } else {
        int valid_dmabuf = (dt == SPA_DATA_DmaBuf && sb->datas[0].fd >= 0);
        int valid_shm = ((dt == SPA_DATA_MemFd || dt == SPA_DATA_MemPtr) &&
                         (sb->datas[0].data != NULL || sb->datas[0].fd >= 0));
        if (!valid_dmabuf && !valid_shm) {
            pw_stream_queue_buffer(cap->stream, newest);
            return;
        }
    }

    PlDmaBufDesc desc;
    memset(&desc, 0, sizeof(desc));
    desc.width = cap->video_info.size.width;
    desc.height = cap->video_info.size.height;
    if (desc.width == 0 || desc.height == 0 || desc.width > 16384U || desc.height > 16384U) {
        pw_stream_queue_buffer(cap->stream, newest);
        return;
    }
    desc.drm_fourcc = cap->drm_fourcc;
    desc.modifier = cap->video_info.modifier;
    uint32_t planes = sb->n_datas > 4 ? 4 : sb->n_datas;
    desc.num_planes = planes;
    desc.data_type = (dt == SPA_DATA_MemFd) ? 1U : ((dt == SPA_DATA_MemPtr) ? 2U : 0U);
    desc.cpu_ptr = cap->allow_shm_fallback ? (const uint8_t *)sb->datas[0].data : NULL;

    for (uint32_t i = 0; i < planes; i++) {
        desc.fds[i] = (dt == SPA_DATA_MemPtr) ? -1 : (int32_t)sb->datas[i].fd;
        desc.offsets[i] = sb->datas[i].chunk ? sb->datas[i].chunk->offset : 0;
        desc.strides[i] =
            (sb->datas[i].chunk && sb->datas[i].chunk->stride > 0)
                ? (uint32_t)sb->datas[i].chunk->stride
                : (uint32_t)((uint64_t)desc.width * 4ULL);
        desc.cpu_ptrs[i] = cap->allow_shm_fallback ? (const uint8_t *)sb->datas[i].data : NULL;
        uint64_t fallback_sz = (uint64_t)desc.strides[i] * (uint64_t)desc.height;
        if (fallback_sz > (uint64_t)UINT32_MAX) {
            pw_stream_queue_buffer(cap->stream, newest);
            return;
        }
        desc.sizes[i] = sb->datas[i].maxsize > 0 ? sb->datas[i].maxsize : (uint32_t)fallback_sz;
    }

    cap->active_buf = newest;
    cap->active_desc = desc;
    cap->frame_ready = 1;
}

static const struct pw_stream_events PL_PW_STREAM_EVENTS = {
    .version = PW_VERSION_STREAM_EVENTS,
    .state_changed = on_stream_state_changed,
    .param_changed = on_param_changed,
    .process = on_process,
};

void pl_pw_cap_destroy(PlPwCapture *cap) {
    if (!cap) {
        return;
    }
    if (cap->active_buf && cap->stream) {
        pw_stream_queue_buffer(cap->stream, cap->active_buf);
        cap->active_buf = NULL;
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

/* Create a threadless synchronous PipeWire DMA-BUF capture handle driven by Rust's media thread.
 * If pw_fd >= 0, connects via dup(pw_fd) (Portal OpenPipeWireRemote); otherwise default PW socket (KDE). */
PlPwCapture *pl_pw_cap_create(
    int pw_fd,
    uint32_t node_id,
    int allow_shm_fallback,
    char *err_buf,
    size_t err_cap
) {
    pl_ensure_pw_init();

    PlPwCapture *cap = (PlPwCapture *)calloc(1, sizeof(PlPwCapture));
    if (!cap) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "out of memory allocating PlPwCapture");
        }
        return NULL;
    }
    cap->allow_shm_fallback = allow_shm_fallback ? 1 : 0;

    cap->loop = pw_loop_new(NULL);
    if (!cap->loop) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_loop_new failed");
        }
        pl_pw_cap_destroy(cap);
        return NULL;
    }

    cap->context = pw_context_new(cap->loop, NULL, 0);
    if (!cap->context) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_context_new failed");
        }
        pl_pw_cap_destroy(cap);
        return NULL;
    }

    if (pw_fd >= 0) {
        int dup_fd = dup(pw_fd);
        if (dup_fd < 0) {
            if (err_buf && err_cap > 0) {
                snprintf(err_buf, err_cap, "dup(pw_fd) failed: %s", strerror(errno));
            }
            pl_pw_cap_destroy(cap);
            return NULL;
        }
        cap->core = pw_context_connect_fd(cap->context, dup_fd, NULL, 0);
    } else {
        cap->core = pw_context_connect(cap->context, NULL, 0);
    }
    if (!cap->core) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_context_connect failed: %s", strerror(errno));
        }
        pl_pw_cap_destroy(cap);
        return NULL;
    }

    cap->stream = pw_stream_new(
        cap->core,
        "prismlink-screencast",
        pw_properties_new(
            PW_KEY_MEDIA_TYPE, "Video",
            PW_KEY_MEDIA_CATEGORY, "Capture",
            PW_KEY_MEDIA_ROLE, "Screen",
            NULL
        )
    );
    if (!cap->stream) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_stream_new failed");
        }
        pl_pw_cap_destroy(cap);
        return NULL;
    }

    pw_stream_add_listener(cap->stream, &cap->stream_listener, &PL_PW_STREAM_EVENTS, cap);

    uint8_t pod_buf[2048];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(pod_buf, sizeof(pod_buf));
    struct spa_rectangle def_rect = SPA_RECTANGLE(1920, 1080);
    struct spa_rectangle min_rect = SPA_RECTANGLE(1, 1);
    struct spa_rectangle max_rect = SPA_RECTANGLE(8192, 4320);
    struct spa_fraction def_fps = SPA_FRACTION(0, 1);
    struct spa_fraction min_fps = SPA_FRACTION(0, 1);
    struct spa_fraction max_fps = SPA_FRACTION(360, 1);
    struct spa_fraction def_max_fps = SPA_FRACTION(120, 1);
    struct spa_fraction min_max_fps = SPA_FRACTION(1, 1);
    struct spa_fraction max_max_fps = SPA_FRACTION(360, 1);

    const struct spa_pod *params[2];
    /* Pod 0: Explicit DRM modifier negotiation (prefer LINEAR or implicit INVALID, auto-fixated by PipeWire) */
    struct spa_pod_frame f_obj;
    spa_pod_builder_push_object(&b, &f_obj, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat);
    spa_pod_builder_add(
        &b,
        SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
        SPA_FORMAT_VIDEO_format, SPA_POD_CHOICE_ENUM_Id(
            6,
            SPA_VIDEO_FORMAT_BGRx,
            SPA_VIDEO_FORMAT_BGRx,
            SPA_VIDEO_FORMAT_BGRA,
            SPA_VIDEO_FORMAT_RGBx,
            SPA_VIDEO_FORMAT_RGBA,
            SPA_VIDEO_FORMAT_NV12
        ),
        SPA_FORMAT_VIDEO_size, SPA_POD_CHOICE_RANGE_Rectangle(&def_rect, &min_rect, &max_rect),
        SPA_FORMAT_VIDEO_framerate, SPA_POD_CHOICE_RANGE_Fraction(&def_fps, &min_fps, &max_fps),
        SPA_FORMAT_VIDEO_maxFramerate, SPA_POD_CHOICE_RANGE_Fraction(&def_max_fps, &min_max_fps, &max_max_fps),
        0
    );
    spa_pod_builder_prop(&b, SPA_FORMAT_VIDEO_modifier, SPA_POD_PROP_FLAG_MANDATORY);
    struct spa_pod_frame f_choice;
    spa_pod_builder_push_choice(&b, &f_choice, SPA_CHOICE_Enum, 0);
    spa_pod_builder_long(&b, (int64_t)DRM_FORMAT_MOD_LINEAR);
    spa_pod_builder_long(&b, (int64_t)DRM_FORMAT_MOD_LINEAR);
    spa_pod_builder_long(&b, (int64_t)DRM_FORMAT_MOD_INVALID);
    spa_pod_builder_pop(&b, &f_choice);
    params[0] = (const struct spa_pod *)spa_pod_builder_pop(&b, &f_obj);

    /* Pod 1: Implicit-modifier DMA-BUF fallback for compositors not advertising explicit modifiers */
    params[1] = (const struct spa_pod *)spa_pod_builder_add_object(
        &b,
        SPA_TYPE_OBJECT_Format,
        SPA_PARAM_EnumFormat,
        SPA_FORMAT_mediaType,
        SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype,
        SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
        SPA_FORMAT_VIDEO_format,
        SPA_POD_CHOICE_ENUM_Id(
            6,
            SPA_VIDEO_FORMAT_BGRx,
            SPA_VIDEO_FORMAT_BGRx,
            SPA_VIDEO_FORMAT_BGRA,
            SPA_VIDEO_FORMAT_RGBx,
            SPA_VIDEO_FORMAT_RGBA,
            SPA_VIDEO_FORMAT_NV12
        ),
        SPA_FORMAT_VIDEO_size,
        SPA_POD_CHOICE_RANGE_Rectangle(&def_rect, &min_rect, &max_rect),
        SPA_FORMAT_VIDEO_framerate,
        SPA_POD_CHOICE_RANGE_Fraction(&def_fps, &min_fps, &max_fps),
        SPA_FORMAT_VIDEO_maxFramerate,
        SPA_POD_CHOICE_RANGE_Fraction(&def_max_fps, &min_max_fps, &max_max_fps)
    );

    enum pw_stream_flags stream_flags =
        (enum pw_stream_flags)(PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_DONT_RECONNECT);
    const struct spa_pod *connect_params[2];
    uint32_t n_connect_params = 2;
    if (cap->allow_shm_fallback) {
        stream_flags = (enum pw_stream_flags)(stream_flags | PW_STREAM_FLAG_MAP_BUFFERS);
        /* In VM software fallback, prefer plain SHM/unmodified format first so Virtio-GPU
         * compositors cleanly deliver mapped CPU-readable buffers. */
        connect_params[0] = params[1];
        connect_params[1] = params[0];
    } else {
        connect_params[0] = params[0];
        connect_params[1] = params[1];
    }

    int ret = pw_stream_connect(
        cap->stream,
        PW_DIRECTION_INPUT,
        node_id,
        stream_flags,
        connect_params,
        n_connect_params
    );
    if (ret < 0) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "pw_stream_connect(node=%u) failed: %d", node_id, ret);
        }
        pl_pw_cap_destroy(cap);
        return NULL;
    }

    return cap;
}

/* Iterate synchronous PipeWire loop once; returns 1 when a borrowed DMA-BUF frame is ready,
 * 0 on timeout (static frame), or <0 on fatal error. */
int pl_pw_cap_poll(PlPwCapture *cap, int timeout_ms, PlDmaBufDesc *out_desc) {
    if (!cap || !cap->loop || !out_desc) {
        return -1;
    }
    if (cap->stream_error < 0) {
        return cap->stream_error;
    }
    if (cap->frame_ready) {
        *out_desc = cap->active_desc;
        cap->frame_ready = 0;
        return 1;
    }

    int ret = pw_loop_iterate(cap->loop, timeout_ms);
    if (cap->stream_error < 0) {
        return cap->stream_error;
    }
    if (ret < 0 && ret != -EINTR) {
        return ret;
    }
    if (cap->frame_ready) {
        *out_desc = cap->active_desc;
        cap->frame_ready = 0;
        return 1;
    }
    return 0;
}

/* Release currently borrowed DMA-BUF buffer back to PipeWire (NEVER closes PipeWire's fd)
 * and flush the PipeWire loop immediately without blocking so KWin can reuse the buffer ASAP. */
void pl_pw_cap_release_frame(PlPwCapture *cap) {
    if (cap && cap->active_buf && cap->stream) {
        pw_stream_queue_buffer(cap->stream, cap->active_buf);
        cap->active_buf = NULL;
        if (cap->loop) {
            (void)pw_loop_iterate(cap->loop, 0);
        }
    }
}
