/* Thin ISO C99 Zero-sudo PipeWire User-Space Virtual Camera (`Video/Source`) + H.264 Uplink Decoder.
 *
 * Guardrail #3 (Zero-Consumer Safety):
 * - Exposes a real PipeWire `Video/Source` (`PW_DIRECTION_OUTPUT`) named "PrismLink Virtual Camera"
 *   negotiating `SPA_PARAM_EnumFormat` (`SPA_VIDEO_FORMAT_I420`) and `SPA_PARAM_Buffers`.
 * - When no consumer is reading (`pw_stream_dequeue_buffer(stream) == NULL` or stream is paused/idle),
 *   incoming frames are stored as the latest frame and silently dropped without blocking or log spam!
 * - Zero C threads; driven synchronously by Rust dedicated thread with RAII Drop. */

#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif

#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavutil/error.h>
#include <libavutil/frame.h>
#include <libavutil/pixfmt.h>

#include <pipewire/pipewire.h>
#include <spa/param/buffers.h>
#include <spa/param/video/format-utils.h>
#include <spa/pod/builder.h>

extern void pl_ensure_pw_init(void);

typedef struct PlPwVirtualCamera {
    struct pw_loop *loop;
    struct pw_context *context;
    struct pw_core *core;
    struct pw_stream *stream;
    struct spa_hook stream_listener;
    uint32_t width;
    uint32_t height;
    uint32_t fps;
    size_t frame_bytes;
    uint8_t *latest_i420;
    int has_frame;
    int is_streaming;
    /* Optional FFmpeg H.264 Annex-B uplink decoder for compressed camera packets */
    AVCodecContext *h264_ctx;
    AVFrame *h264_frame;
    AVPacket *h264_pkt;
    uint8_t *scaled_i420;
} PlPwVirtualCamera;

static void pl_vcam_fill_default_pattern(PlPwVirtualCamera *cam) {
    if (!cam || !cam->latest_i420) {
        return;
    }
    size_t y_len = (size_t)cam->width * (size_t)cam->height;
    size_t uv_len = y_len / 4U;
    /* Clean dark slate background until the first client camera frame arrives */
    memset(cam->latest_i420, 24, y_len);
    memset(cam->latest_i420 + y_len, 128, uv_len * 2U);
}

static void on_vcam_state_changed(
    void *userdata,
    enum pw_stream_state old_state,
    enum pw_stream_state state,
    const char *error
) {
    (void)old_state;
    (void)error;
    PlPwVirtualCamera *cam = (PlPwVirtualCamera *)userdata;
    if (!cam) {
        return;
    }
    cam->is_streaming = (state == PW_STREAM_STATE_STREAMING) ? 1 : 0;
}

static void on_vcam_param_changed(void *userdata, uint32_t id, const struct spa_pod *param) {
    PlPwVirtualCamera *cam = (PlPwVirtualCamera *)userdata;
    if (!cam || !param || id != SPA_PARAM_Format) {
        return;
    }

    uint32_t size = (uint32_t)cam->frame_bytes;
    uint32_t stride = cam->width;
    uint8_t buf[512];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(buf, sizeof(buf));
    const struct spa_pod *params[1];
    params[0] = (const struct spa_pod *)spa_pod_builder_add_object(
        &b,
        SPA_TYPE_OBJECT_ParamBuffers,
        SPA_PARAM_Buffers,
        SPA_PARAM_BUFFERS_buffers,
        SPA_POD_CHOICE_RANGE_Int(4, 2, 8),
        SPA_PARAM_BUFFERS_blocks,
        SPA_POD_Int(1),
        SPA_PARAM_BUFFERS_size,
        SPA_POD_Int((int32_t)size),
        SPA_PARAM_BUFFERS_stride,
        SPA_POD_Int((int32_t)stride),
        SPA_PARAM_BUFFERS_align,
        SPA_POD_Int(16),
        SPA_PARAM_BUFFERS_dataType,
        SPA_POD_CHOICE_FLAGS_Int(1 << SPA_DATA_MemPtr)
    );
    pw_stream_update_params(cam->stream, params, 1);
}

static void pl_vcam_write_buffer(PlPwVirtualCamera *cam, struct pw_buffer *b) {
    if (!cam || !b || !b->buffer || b->buffer->n_datas == 0) {
        return;
    }
    struct spa_data *d = &b->buffer->datas[0];
    if (!d->data || d->maxsize < cam->frame_bytes) {
        return;
    }
    memcpy(d->data, cam->latest_i420, cam->frame_bytes);
    if (d->chunk) {
        d->chunk->offset = 0;
        d->chunk->size = (uint32_t)cam->frame_bytes;
        d->chunk->stride = (int32_t)cam->width;
        d->chunk->flags = SPA_CHUNK_FLAG_NONE;
    }
}

static void on_vcam_process(void *userdata) {
    PlPwVirtualCamera *cam = (PlPwVirtualCamera *)userdata;
    if (!cam || !cam->stream) {
        return;
    }
    struct pw_buffer *b = pw_stream_dequeue_buffer(cam->stream);
    if (!b) {
        /* Guardrail #3: zero consumers or pool empty -> silently return, zero blocking/spam */
        return;
    }
    pl_vcam_write_buffer(cam, b);
    pw_stream_queue_buffer(cam->stream, b);
}

static const struct pw_stream_events PL_PW_VCAM_EVENTS = {
    .version = PW_VERSION_STREAM_EVENTS,
    .state_changed = on_vcam_state_changed,
    .param_changed = on_vcam_param_changed,
    .process = on_vcam_process,
};

void pl_pw_vcam_destroy(PlPwVirtualCamera *cam) {
    if (!cam) {
        return;
    }
    if (cam->stream) {
        pw_stream_destroy(cam->stream);
    }
    if (cam->core) {
        pw_core_disconnect(cam->core);
    }
    if (cam->context) {
        pw_context_destroy(cam->context);
    }
    if (cam->loop) {
        pw_loop_destroy(cam->loop);
    }
    if (cam->h264_pkt) {
        av_packet_free(&cam->h264_pkt);
    }
    if (cam->h264_frame) {
        av_frame_free(&cam->h264_frame);
    }
    if (cam->h264_ctx) {
        avcodec_free_context(&cam->h264_ctx);
    }
    free(cam->scaled_i420);
    free(cam->latest_i420);
    free(cam);
}

PlPwVirtualCamera *pl_pw_vcam_create(
    const char *device_name,
    uint32_t width,
    uint32_t height,
    uint32_t fps,
    char *err_buf,
    size_t err_cap
) {
    pl_ensure_pw_init();

    uint32_t w = (width >= 160U ? width : 1280U) & ~1U;
    uint32_t h = (height >= 120U ? height : 720U) & ~1U;
    uint32_t f = (fps >= 5U && fps <= 60U) ? fps : 30U;

    PlPwVirtualCamera *cam = (PlPwVirtualCamera *)calloc(1, sizeof(PlPwVirtualCamera));
    if (!cam) {
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "out of memory allocating PlPwVirtualCamera");
        return NULL;
    }
    cam->width = w;
    cam->height = h;
    cam->fps = f;
    cam->frame_bytes = ((size_t)w * (size_t)h * 3U) / 2U;
    cam->latest_i420 = (uint8_t *)malloc(cam->frame_bytes);
    if (!cam->latest_i420) {
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "out of memory allocating I420 frame buffer");
        pl_pw_vcam_destroy(cam);
        return NULL;
    }
    pl_vcam_fill_default_pattern(cam);

    cam->loop = pw_loop_new(NULL);
    if (!cam->loop) {
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "pw_loop_new(vcam) failed");
        pl_pw_vcam_destroy(cam);
        return NULL;
    }
    cam->context = pw_context_new(cam->loop, NULL, 0);
    if (!cam->context) {
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "pw_context_new(vcam) failed");
        pl_pw_vcam_destroy(cam);
        return NULL;
    }
    cam->core = pw_context_connect(cam->context, NULL, 0);
    if (!cam->core) {
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "pw_context_connect(vcam) failed: %s", strerror(errno));
        pl_pw_vcam_destroy(cam);
        return NULL;
    }

    const char *label = (device_name && device_name[0]) ? device_name : "PrismLink Virtual Camera";
    cam->stream = pw_stream_new(
        cam->core,
        "prismlink-virtual-camera",
        pw_properties_new(
            PW_KEY_MEDIA_TYPE, "Video",
            PW_KEY_MEDIA_CATEGORY, "Source",
            PW_KEY_MEDIA_ROLE, "Camera",
            PW_KEY_MEDIA_CLASS, "Video/Source",
            PW_KEY_NODE_NAME, "prismlink-virtual-camera",
            PW_KEY_NODE_DESCRIPTION, label,
            PW_KEY_NODE_NICK, label,
            NULL
        )
    );
    if (!cam->stream) {
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "pw_stream_new(vcam) failed");
        pl_pw_vcam_destroy(cam);
        return NULL;
    }

    pw_stream_add_listener(cam->stream, &cam->stream_listener, &PL_PW_VCAM_EVENTS, cam);

    uint8_t pod_buf[1024];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(pod_buf, sizeof(pod_buf));
    struct spa_rectangle size_def = SPA_RECTANGLE(w, h);
    struct spa_fraction fps_def = SPA_FRACTION(f, 1);
    struct spa_fraction fps_min = SPA_FRACTION(5, 1);
    struct spa_fraction fps_max = SPA_FRACTION(60, 1);

    const struct spa_pod *params[1];
    params[0] = (const struct spa_pod *)spa_pod_builder_add_object(
        &b,
        SPA_TYPE_OBJECT_Format,
        SPA_PARAM_EnumFormat,
        SPA_FORMAT_mediaType,
        SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype,
        SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
        SPA_FORMAT_VIDEO_format,
        SPA_POD_CHOICE_ENUM_Id(2, SPA_VIDEO_FORMAT_I420, SPA_VIDEO_FORMAT_I420),
        SPA_FORMAT_VIDEO_size,
        SPA_POD_Rectangle(&size_def),
        SPA_FORMAT_VIDEO_framerate,
        SPA_POD_CHOICE_RANGE_Fraction(&fps_def, &fps_min, &fps_max)
    );

    int ret = pw_stream_connect(
        cam->stream,
        PW_DIRECTION_OUTPUT,
        PW_ID_ANY,
        (enum pw_stream_flags)(PW_STREAM_FLAG_DRIVER | PW_STREAM_FLAG_MAP_BUFFERS),
        params,
        1
    );
    if (ret < 0) {
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "pw_stream_connect(vcam) failed: %d", ret);
        pl_pw_vcam_destroy(cam);
        return NULL;
    }

    /* Pump initial events so PipeWire registers the Video/Source node immediately */
    for (int i = 0; i < 4; i++) {
        (void)pw_loop_iterate(cam->loop, 5);
    }
    return cam;
}

static void pl_vcam_copy_i420_scaled(
    PlPwVirtualCamera *cam,
    const uint8_t *src_y,
    uint32_t src_y_stride,
    const uint8_t *src_u,
    uint32_t src_u_stride,
    const uint8_t *src_v,
    uint32_t src_v_stride,
    uint32_t src_w,
    uint32_t src_h
) {
    uint32_t dw = cam->width;
    uint32_t dh = cam->height;
    uint8_t *dst_y = cam->latest_i420;
    uint8_t *dst_u = dst_y + (size_t)dw * (size_t)dh;
    uint8_t *dst_v = dst_u + ((size_t)dw * (size_t)dh) / 4U;

    if (src_w == dw && src_h == dh) {
        for (uint32_t y = 0; y < dh; y++) {
            memcpy(dst_y + (size_t)y * dw, src_y + (size_t)y * src_y_stride, dw);
        }
        for (uint32_t y = 0; y < dh / 2U; y++) {
            memcpy(dst_u + (size_t)y * (dw / 2U), src_u + (size_t)y * src_u_stride, dw / 2U);
            memcpy(dst_v + (size_t)y * (dw / 2U), src_v + (size_t)y * src_v_stride, dw / 2U);
        }
        return;
    }

    for (uint32_t dy = 0; dy < dh; dy++) {
        uint32_t sy = (uint32_t)(((uint64_t)dy * src_h) / dh);
        if (sy >= src_h) sy = src_h - 1U;
        const uint8_t *sr = src_y + (size_t)sy * src_y_stride;
        uint8_t *dr = dst_y + (size_t)dy * dw;
        for (uint32_t dx = 0; dx < dw; dx++) {
            uint32_t sx = (uint32_t)(((uint64_t)dx * src_w) / dw);
            if (sx >= src_w) sx = src_w - 1U;
            dr[dx] = sr[sx];
        }
    }
    uint32_t dcw = dw / 2U;
    uint32_t dch = dh / 2U;
    uint32_t scw = src_w / 2U;
    uint32_t sch = src_h / 2U;
    if (scw == 0) scw = 1;
    if (sch == 0) sch = 1;
    for (uint32_t dy = 0; dy < dch; dy++) {
        uint32_t sy = (uint32_t)(((uint64_t)dy * sch) / dch);
        if (sy >= sch) sy = sch - 1U;
        const uint8_t *su = src_u + (size_t)sy * src_u_stride;
        const uint8_t *sv = src_v + (size_t)sy * src_v_stride;
        uint8_t *du = dst_u + (size_t)dy * dcw;
        uint8_t *dv = dst_v + (size_t)dy * dcw;
        for (uint32_t dx = 0; dx < dcw; dx++) {
            uint32_t sx = (uint32_t)(((uint64_t)dx * scw) / dcw);
            if (sx >= scw) sx = scw - 1U;
            du[dx] = su[sx];
            dv[dx] = sv[sx];
        }
    }
}

static void pl_vcam_try_emit_now(PlPwVirtualCamera *cam) {
    if (!cam || !cam->stream || !cam->is_streaming) {
        return;
    }
    struct pw_buffer *b = pw_stream_dequeue_buffer(cam->stream);
    if (!b) {
        /* Guardrail #3: no consumer waiting for a buffer -> drop silently */
        return;
    }
    pl_vcam_write_buffer(cam, b);
    pw_stream_queue_buffer(cam->stream, b);
}

int pl_pw_vcam_push_i420(
    PlPwVirtualCamera *cam,
    uint32_t src_w,
    uint32_t src_h,
    const uint8_t *y_plane,
    const uint8_t *u_plane,
    const uint8_t *v_plane
) {
    if (!cam || !y_plane || !u_plane || !v_plane ||
        src_w < 2U || src_h < 2U || src_w > 3840U || src_h > 2160U ||
        (src_w & 1U) != 0U || (src_h & 1U) != 0U) {
        return -1;
    }
    pl_vcam_copy_i420_scaled(
        cam,
        y_plane,
        src_w,
        u_plane,
        src_w / 2U,
        v_plane,
        src_w / 2U,
        src_w,
        src_h
    );
    cam->has_frame = 1;
    pl_vcam_try_emit_now(cam);
    return 0;
}

int pl_pw_vcam_push_h264(
    PlPwVirtualCamera *cam,
    const uint8_t *data,
    size_t len,
    int64_t pts_us
) {
    if (!cam || !data || len == 0 || len > (16U * 1024U * 1024U)) {
        return -1;
    }
    if (!cam->h264_ctx || !cam->h264_frame || !cam->h264_pkt) {
        if (cam->h264_ctx) avcodec_free_context(&cam->h264_ctx);
        if (cam->h264_frame) av_frame_free(&cam->h264_frame);
        if (cam->h264_pkt) av_packet_free(&cam->h264_pkt);

        const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_H264);
        if (!codec) {
            return -1;
        }
        cam->h264_ctx = avcodec_alloc_context3(codec);
        cam->h264_frame = av_frame_alloc();
        cam->h264_pkt = av_packet_alloc();
        if (!cam->h264_ctx || !cam->h264_frame || !cam->h264_pkt) {
            if (cam->h264_ctx) avcodec_free_context(&cam->h264_ctx);
            if (cam->h264_frame) av_frame_free(&cam->h264_frame);
            if (cam->h264_pkt) av_packet_free(&cam->h264_pkt);
            return -1;
        }
        cam->h264_ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
        cam->h264_ctx->thread_count = 2;
        cam->h264_ctx->thread_type = FF_THREAD_SLICE;
        /* Cap max decoded pixels before FFmpeg allocates DPB reference buffers (R2-H7). */
        cam->h264_ctx->max_pixels = 3840LL * 2160LL;
        if (avcodec_open2(cam->h264_ctx, codec, NULL) < 0) {
            avcodec_free_context(&cam->h264_ctx);
            av_frame_free(&cam->h264_frame);
            av_packet_free(&cam->h264_pkt);
            return -1;
        }
    }

    av_packet_unref(cam->h264_pkt);
    if (av_new_packet(cam->h264_pkt, (int)len) < 0) {
        return -1;
    }
    memcpy(cam->h264_pkt->data, data, len);
    cam->h264_pkt->pts = pts_us;

    if (avcodec_send_packet(cam->h264_ctx, cam->h264_pkt) < 0) {
        return 0; /* Wait for next IDR without failing */
    }
    int decoded = 0;
    while (avcodec_receive_frame(cam->h264_ctx, cam->h264_frame) == 0) {
        AVFrame *f = cam->h264_frame;
        if ((f->format == AV_PIX_FMT_YUV420P || f->format == AV_PIX_FMT_YUVJ420P) &&
            f->width >= 2 && f->height >= 2 &&
            f->width <= 3840 && f->height <= 2160 &&
            f->data[0] != NULL && f->data[1] != NULL && f->data[2] != NULL &&
            f->linesize[0] >= f->width &&
            f->linesize[1] >= (f->width / 2) &&
            f->linesize[2] >= (f->width / 2)) {
            pl_vcam_copy_i420_scaled(
                cam,
                f->data[0],
                (uint32_t)f->linesize[0],
                f->data[1],
                (uint32_t)f->linesize[1],
                f->data[2],
                (uint32_t)f->linesize[2],
                (uint32_t)f->width,
                (uint32_t)f->height
            );
            cam->has_frame = 1;
            pl_vcam_try_emit_now(cam);
            decoded = 1;
        }
        av_frame_unref(f);
    }
    return decoded;
}

int pl_pw_vcam_iterate(PlPwVirtualCamera *cam, int timeout_ms) {
    if (!cam || !cam->loop) {
        return -1;
    }
    int ret = pw_loop_iterate(cam->loop, timeout_ms);
    if (ret < 0 && ret != -EINTR) {
        return ret;
    }
    return 0;
}
