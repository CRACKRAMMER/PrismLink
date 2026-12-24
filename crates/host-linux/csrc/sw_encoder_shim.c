#define _POSIX_C_SOURCE 200809L

/* Thin ISO C99 low-latency software fallback encoder shim (ONLY used on VMs / headless Linux
 * hosts with no VA-API hardware render node). Zero C threads/state machines; Rust RAII Drop. */

#include <drm_fourcc.h>
#include <linux/dma-buf.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#include <libavcodec/avcodec.h>
#include <libavutil/error.h>
#include <libavutil/frame.h>
#include <libavutil/opt.h>
#include <libavutil/pixfmt.h>
#include <libswscale/swscale.h>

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

typedef struct PlVaapiEncoderConfig {
    uint32_t width;
    uint32_t height;
    uint32_t fps;
    uint32_t bitrate_kbps;
    uint32_t codec_id;   /* 1 = H.264, 2 = HEVC, 3 = AV1 */
    uint32_t full_range; /* 0 = Limited, 1 = Full */
    uint32_t hdr10;      /* 0 = SDR BT.709, 1 = HDR10 */
    uint32_t chroma_444; /* 0 = YUV 4:2:0, 1 = SW YUV 4:4:4 ("Sharp Text") */
    const char *render_node;
} PlVaapiEncoderConfig;

typedef struct PlSwEncoderOptions {
    uint32_t preset_idx;     /* 0 = ultrafast, 1 = superfast, 2 = veryfast */
    uint32_t threads;        /* 0 = auto (clamped 2..8), otherwise explicit slice thread count */
    uint32_t rate_control;   /* 0 = CBR, 1 = VBR, 2 = CRF */
    uint32_t crf;            /* 14..38, used when rate_control == 2 */
    uint32_t vbv_ms;         /* 16..500 ms VBV buffer window */
} PlSwEncoderOptions;

typedef struct PlSwEncoder {
    AVCodecContext *codec_ctx;
    AVFrame *yuv_frame;
    AVPacket *out_pkt;
    struct SwsContext *sws_ctx;
    uint32_t sws_src_w;
    uint32_t sws_src_h;
    enum AVPixelFormat sws_src_fmt;
    int sws_threads;
    uint32_t width;
    uint32_t height;
    uint32_t fps;
    uint32_t full_range;
    uint32_t chroma_444;
    uint32_t rate_control;
    uint32_t vbv_ms;
    int is_nvenc;
    int test_initialized;
    int has_encoded_frame;
    char backend_name[64];
} PlSwEncoder;

static uint64_t pl_sw_now_us(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000ULL + (uint64_t)ts.tv_nsec / 1000ULL;
}

static enum AVPixelFormat pl_drm_fourcc_to_av_pixfmt(uint32_t drm_fourcc) {
    switch (drm_fourcc) {
        case DRM_FORMAT_XRGB8888:
            return AV_PIX_FMT_BGR0;
        case DRM_FORMAT_ARGB8888:
            return AV_PIX_FMT_BGRA;
        case DRM_FORMAT_XBGR8888:
            return AV_PIX_FMT_RGB0;
        case DRM_FORMAT_ABGR8888:
            return AV_PIX_FMT_RGBA;
        case DRM_FORMAT_NV12:
            return AV_PIX_FMT_NV12;
        default:
            return AV_PIX_FMT_BGR0;
    }
}

static const char *pl_sw_preset_name(uint32_t preset_idx) {
    switch (preset_idx) {
        case 1:
            return "superfast";
        case 2:
            return "veryfast";
        default:
            return "ultrafast";
    }
}

static void pl_sw_set_err(char *buf, size_t cap, const char *fmt, ...) {
    if (!buf || cap == 0) {
        return;
    }
    va_list args;
    va_start(args, fmt);
    vsnprintf(buf, cap, fmt, args);
    va_end(args);
}

static void pl_sw_set_av_err(char *buf, size_t cap, const char *ctx, int averr) {
    char avmsg[128];
    av_strerror(averr, avmsg, sizeof(avmsg));
    pl_sw_set_err(buf, cap, "%s: %s (%d)", ctx, avmsg, averr);
}

static const char *pl_sw_codec_name(uint32_t codec_id) {
    switch (codec_id) {
        case 1:
            return "libx264";
        case 2:
            return "libx265";
        case 3:
            return "libsvtav1";
        default:
            return "libx264";
    }
}

void pl_sw_enc_destroy(PlSwEncoder *enc) {
    if (!enc) {
        return;
    }
    if (enc->sws_ctx) {
        sws_freeContext(enc->sws_ctx);
        enc->sws_ctx = NULL;
    }
    if (enc->out_pkt) {
        av_packet_free(&enc->out_pkt);
    }
    if (enc->yuv_frame) {
        av_frame_free(&enc->yuv_frame);
    }
    if (enc->codec_ctx) {
        avcodec_free_context(&enc->codec_ctx);
    }
    free(enc);
}

PlSwEncoder *pl_sw_enc_create_tuned(
    const PlVaapiEncoderConfig *cfg,
    const PlSwEncoderOptions *opts,
    char *err_buf,
    size_t err_cap
) {
    if (!cfg || cfg->width < 2 || cfg->height < 2 || cfg->width > 8192 || cfg->height > 8192 || cfg->fps == 0 || cfg->fps > 360) {
        pl_sw_set_err(err_buf, err_cap, "invalid software encoder dimensions or fps");
        return NULL;
    }

    PlSwEncoderOptions eff;
    if (opts) {
        eff = *opts;
    } else {
        eff.preset_idx = 0;
        eff.threads = 0;
        eff.rate_control = 0;
        eff.crf = 23;
        eff.vbv_ms = 50;
    }
    if (eff.vbv_ms < 16) eff.vbv_ms = 16;
    if (eff.vbv_ms > 500) eff.vbv_ms = 500;
    if (eff.crf < 14) eff.crf = 14;
    if (eff.crf > 38) eff.crf = 38;

    const char *preset = pl_sw_preset_name(eff.preset_idx);
    const char *codec_name = pl_sw_codec_name(cfg->codec_id);
    const AVCodec *codec = avcodec_find_encoder_by_name(codec_name);
    if (!codec) {
        pl_sw_set_err(err_buf, err_cap, "FFmpeg software encoder '%s' not found", codec_name);
        return NULL;
    }

    PlSwEncoder *enc = (PlSwEncoder *)calloc(1, sizeof(PlSwEncoder));
    if (!enc) {
        pl_sw_set_err(err_buf, err_cap, "out of memory allocating PlSwEncoder");
        return NULL;
    }
    /* Ensure even dimensions */
    enc->width = cfg->width & ~1U;
    enc->height = cfg->height & ~1U;
    enc->fps = cfg->fps;
    enc->full_range = cfg->full_range;
    enc->chroma_444 = cfg->chroma_444 ? 1U : 0U;
    enc->rate_control = eff.rate_control;
    enc->vbv_ms = eff.vbv_ms;
    snprintf(
        enc->backend_name,
        sizeof(enc->backend_name),
        enc->chroma_444 ? "sw-444-sharp(%s/%s)" : "sw-zerolatency(%s/%s)",
        codec_name,
        preset
    );

    enc->codec_ctx = avcodec_alloc_context3(codec);
    if (!enc->codec_ctx) {
        pl_sw_set_err(err_buf, err_cap, "avcodec_alloc_context3 failed");
        pl_sw_enc_destroy(enc);
        return NULL;
    }

    int64_t bps = (int64_t)cfg->bitrate_kbps * 1000LL;
    if (bps < 500000LL) bps = 500000LL;
    int64_t hrd = (bps * (int64_t)eff.vbv_ms) / 1000LL;
    int64_t min_hrd = (bps / (int64_t)cfg->fps) * 2LL;
    if (hrd < min_hrd) hrd = min_hrd;
    if (hrd < 131072LL) hrd = 131072LL;

    long online_cpus = sysconf(_SC_NPROCESSORS_ONLN);
    int n_threads = (int)eff.threads;
    if (n_threads <= 0) {
        n_threads = (online_cpus > 0) ? (int)online_cpus : 4;
        if (n_threads < 2) n_threads = 2;
        if (n_threads > 8) n_threads = 8;
    } else if (n_threads > 32) {
        n_threads = 32;
    }

    enc->codec_ctx->width = (int)enc->width;
    enc->codec_ctx->height = (int)enc->height;
    enc->codec_ctx->time_base = (AVRational){1, 1000000};
    enc->codec_ctx->framerate = (AVRational){(int)cfg->fps, 1};
    enc->codec_ctx->pix_fmt = enc->chroma_444 ? AV_PIX_FMT_YUV444P : AV_PIX_FMT_YUV420P;
    enc->codec_ctx->max_b_frames = 0;
    enc->codec_ctx->gop_size = (int)(cfg->fps * 5);
    if (eff.rate_control == 2) {
        /* CRF with VBV maxrate cap */
        enc->codec_ctx->bit_rate = 0;
        enc->codec_ctx->rc_max_rate = bps;
        enc->codec_ctx->rc_buffer_size = (int)hrd;
    } else if (eff.rate_control == 1) {
        /* VBR */
        enc->codec_ctx->bit_rate = bps;
        enc->codec_ctx->rc_max_rate = (bps * 3LL) / 2LL;
        enc->codec_ctx->rc_buffer_size = (int)hrd;
    } else {
        /* CBR (default low-latency streaming) */
        enc->codec_ctx->bit_rate = bps;
        enc->codec_ctx->rc_max_rate = bps;
        enc->codec_ctx->rc_buffer_size = (int)hrd;
    }
    enc->codec_ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
    enc->codec_ctx->flags &= ~AV_CODEC_FLAG_GLOBAL_HEADER;
    /* Strict slice-only threading (NEVER FF_THREAD_FRAME!) for single-frame-in single-frame-out */
    enc->codec_ctx->thread_count = n_threads;
    enc->codec_ctx->thread_type = FF_THREAD_SLICE;
    enc->sws_threads = n_threads;
    enc->sws_src_fmt = AV_PIX_FMT_NONE;

    enc->codec_ctx->color_primaries = AVCOL_PRI_BT709;
    enc->codec_ctx->color_trc = AVCOL_TRC_BT709;
    enc->codec_ctx->colorspace = AVCOL_SPC_BT709;
    enc->codec_ctx->color_range = cfg->full_range ? AVCOL_RANGE_JPEG : AVCOL_RANGE_MPEG;

    if (cfg->codec_id == 1) {
        (void)av_opt_set(enc->codec_ctx->priv_data, "preset", preset, 0);
        (void)av_opt_set(enc->codec_ctx->priv_data, "tune", "zerolatency", 0);
        if (enc->chroma_444) {
            (void)av_opt_set(enc->codec_ctx->priv_data, "profile", "high444", 0);
        }
        if (eff.rate_control == 2) {
            (void)av_opt_set_int(enc->codec_ctx->priv_data, "crf", (int64_t)eff.crf, 0);
        }
        char x264_params[256];
        snprintf(
            x264_params,
            sizeof(x264_params),
            "repeat-headers=1:bframes=0:sliced-threads=1:threads=%d:rc-lookahead=0:sync-lookahead=0:scenecut=0",
            n_threads
        );
        (void)av_opt_set(enc->codec_ctx->priv_data, "x264-params", x264_params, 0);
    } else if (cfg->codec_id == 2) {
        (void)av_opt_set(enc->codec_ctx->priv_data, "preset", preset, 0);
        (void)av_opt_set(enc->codec_ctx->priv_data, "tune", "zerolatency", 0);
        if (enc->chroma_444) {
            (void)av_opt_set(enc->codec_ctx->priv_data, "profile", "main444-8", 0);
        }
        if (eff.rate_control == 2) {
            (void)av_opt_set_int(enc->codec_ctx->priv_data, "crf", (int64_t)eff.crf, 0);
        }
        uint32_t vbv_max_k = (uint32_t)(enc->codec_ctx->rc_max_rate / 1000LL);
        uint32_t vbv_buf_k = (uint32_t)(hrd / 1000LL);
        if (vbv_buf_k < 128U) vbv_buf_k = 128U;
        char x265_params[320];
        snprintf(
            x265_params,
            sizeof(x265_params),
            "repeat-headers=1:bframes=0:annexb=1:keyint=%u:rc-lookahead=0:frame-threads=1:pools=%d:vbv-maxrate=%u:vbv-bufsize=%u:log-level=error",
            cfg->fps * 5U,
            n_threads,
            vbv_max_k,
            vbv_buf_k
        );
        (void)av_opt_set(enc->codec_ctx->priv_data, "x265-params", x265_params, 0);
    } else if (cfg->codec_id == 3) {
        /* SVT-AV1 low-delay CBR mode (enables fresh Linux Firefox WebRTC without OpenH264) */
        (void)av_opt_set_int(enc->codec_ctx->priv_data, "preset", 11, 0);
        char svt_params[192];
        snprintf(
            svt_params,
            sizeof(svt_params),
            "rc=2:pred-struct=1:lookahead=0:fast-decode=1:keyint=%u:lp=%d",
            cfg->fps,
            n_threads
        );
        (void)av_opt_set(enc->codec_ctx->priv_data, "svtav1-params", svt_params, 0);
    }

    int ret = avcodec_open2(enc->codec_ctx, codec, NULL);
    if (ret < 0) {
        pl_sw_set_av_err(err_buf, err_cap, "avcodec_open2(sw)", ret);
        pl_sw_enc_destroy(enc);
        return NULL;
    }

    enc->yuv_frame = av_frame_alloc();
    enc->out_pkt = av_packet_alloc();
    if (!enc->yuv_frame || !enc->out_pkt) {
        pl_sw_set_err(err_buf, err_cap, "failed to allocate AVFrame/AVPacket");
        pl_sw_enc_destroy(enc);
        return NULL;
    }
    enc->yuv_frame->format = enc->chroma_444 ? AV_PIX_FMT_YUV444P : AV_PIX_FMT_YUV420P;
    enc->yuv_frame->width = (int)enc->width;
    enc->yuv_frame->height = (int)enc->height;
    ret = av_frame_get_buffer(enc->yuv_frame, 32);
    if (ret < 0) {
        pl_sw_set_av_err(err_buf, err_cap, "av_frame_get_buffer(yuv420p)", ret);
        pl_sw_enc_destroy(enc);
        return NULL;
    }

    return enc;
}

static enum AVPixelFormat pl_sw_dst_pixfmt(const PlSwEncoder *enc) {
    if (enc->is_nvenc) {
        return enc->chroma_444 ? AV_PIX_FMT_YUV444P : AV_PIX_FMT_NV12;
    }
    return enc->chroma_444 ? AV_PIX_FMT_YUV444P : AV_PIX_FMT_YUV420P;
}

/* Runtime FFmpeg NVENC probe gated strictly on `/dev/nvidia0` (zero overhead on AMD/Intel/VM). */
int pl_nvenc_probe_codec(uint32_t codec_id) {
    if (access("/dev/nvidia0", F_OK) != 0) {
        return 0;
    }
    const char *name = (codec_id == 3)
        ? "av1_nvenc"
        : ((codec_id == 2) ? "hevc_nvenc" : (codec_id == 1 ? "h264_nvenc" : NULL));
    if (!name) {
        return 0;
    }
    const AVCodec *codec = avcodec_find_encoder_by_name(name);
    if (!codec) {
        return 0;
    }
    AVCodecContext *ctx = avcodec_alloc_context3(codec);
    if (!ctx) {
        return 0;
    }
    ctx->width = 320;
    ctx->height = 180;
    ctx->time_base = (AVRational){1, 60};
    ctx->framerate = (AVRational){60, 1};
    ctx->pix_fmt = AV_PIX_FMT_NV12;
    ctx->max_b_frames = 0;
    (void)av_opt_set(ctx->priv_data, "preset", "p1", 0);
    (void)av_opt_set(ctx->priv_data, "tune", "ull", 0);
    (void)av_opt_set_int(ctx->priv_data, "zerolatency", 1, 0);
    int ok = (avcodec_open2(ctx, codec, NULL) == 0) ? 1 : 0;
    avcodec_free_context(&ctx);
    return ok;
}

PlSwEncoder *pl_nvenc_enc_create(
    const PlVaapiEncoderConfig *cfg,
    char *err_buf,
    size_t err_cap
) {
    if (access("/dev/nvidia0", F_OK) != 0) {
        pl_sw_set_err(err_buf, err_cap, "NVENC unavailable: /dev/nvidia0 not present");
        return NULL;
    }
    if (!cfg || cfg->width < 2 || cfg->height < 2 || cfg->width > 8192 || cfg->height > 8192 || cfg->fps == 0 || cfg->fps > 360) {
        pl_sw_set_err(err_buf, err_cap, "invalid NVENC encoder dimensions or fps");
        return NULL;
    }
    const char *codec_name = (cfg->codec_id == 3)
        ? "av1_nvenc"
        : ((cfg->codec_id == 2) ? "hevc_nvenc" : (cfg->codec_id == 1 ? "h264_nvenc" : NULL));
    if (!codec_name) {
        pl_sw_set_err(err_buf, err_cap, "NVENC shim supports H.264, HEVC, and AV1");
        return NULL;
    }
    const AVCodec *codec = avcodec_find_encoder_by_name(codec_name);
    if (!codec) {
        pl_sw_set_err(err_buf, err_cap, "FFmpeg encoder '%s' not compiled in", codec_name);
        return NULL;
    }

    PlSwEncoder *enc = (PlSwEncoder *)calloc(1, sizeof(PlSwEncoder));
    if (!enc) {
        pl_sw_set_err(err_buf, err_cap, "out of memory allocating NVENC PlSwEncoder");
        return NULL;
    }
    enc->width = cfg->width & ~1U;
    enc->height = cfg->height & ~1U;
    enc->fps = cfg->fps;
    enc->full_range = cfg->full_range;
    enc->chroma_444 = cfg->chroma_444 ? 1U : 0U;
    enc->rate_control = 0;
    enc->vbv_ms = 50;
    enc->is_nvenc = 1;
    snprintf(enc->backend_name, sizeof(enc->backend_name), "nvenc(%s/ull)", codec_name);

    enc->codec_ctx = avcodec_alloc_context3(codec);
    if (!enc->codec_ctx) {
        pl_sw_set_err(err_buf, err_cap, "avcodec_alloc_context3(nvenc) failed");
        pl_sw_enc_destroy(enc);
        return NULL;
    }

    int64_t bps = (int64_t)cfg->bitrate_kbps * 1000LL;
    if (bps < 500000LL) bps = 500000LL;
    int64_t hrd = (bps / (int64_t)cfg->fps) * 2LL;
    if (hrd < 131072LL) hrd = 131072LL;

    enc->codec_ctx->width = (int)enc->width;
    enc->codec_ctx->height = (int)enc->height;
    enc->codec_ctx->time_base = (AVRational){1, 1000000};
    enc->codec_ctx->framerate = (AVRational){(int)cfg->fps, 1};
    enc->codec_ctx->pix_fmt = pl_sw_dst_pixfmt(enc);
    enc->codec_ctx->max_b_frames = 0;
    enc->codec_ctx->gop_size = (int)(cfg->fps * 5);
    enc->codec_ctx->bit_rate = bps;
    enc->codec_ctx->rc_max_rate = bps;
    enc->codec_ctx->rc_buffer_size = (int)hrd;
    enc->codec_ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
    enc->codec_ctx->flags &= ~AV_CODEC_FLAG_GLOBAL_HEADER;
    enc->codec_ctx->color_primaries = AVCOL_PRI_BT709;
    enc->codec_ctx->color_trc = AVCOL_TRC_BT709;
    enc->codec_ctx->colorspace = AVCOL_SPC_BT709;
    enc->codec_ctx->color_range = cfg->full_range ? AVCOL_RANGE_JPEG : AVCOL_RANGE_MPEG;
    enc->sws_threads = 4;
    enc->sws_src_fmt = AV_PIX_FMT_NONE;

    (void)av_opt_set(enc->codec_ctx->priv_data, "preset", "p1", 0);
    (void)av_opt_set(enc->codec_ctx->priv_data, "tune", "ull", 0);
    (void)av_opt_set(enc->codec_ctx->priv_data, "rc", "cbr", 0);
    (void)av_opt_set_int(enc->codec_ctx->priv_data, "zerolatency", 1, 0);
    (void)av_opt_set_int(enc->codec_ctx->priv_data, "delay", 0, 0);
    (void)av_opt_set_int(enc->codec_ctx->priv_data, "forced-idr", 1, 0);

    int ret = avcodec_open2(enc->codec_ctx, codec, NULL);
    if (ret < 0) {
        pl_sw_set_av_err(err_buf, err_cap, "avcodec_open2(nvenc)", ret);
        pl_sw_enc_destroy(enc);
        return NULL;
    }

    enc->yuv_frame = av_frame_alloc();
    enc->out_pkt = av_packet_alloc();
    if (!enc->yuv_frame || !enc->out_pkt) {
        pl_sw_set_err(err_buf, err_cap, "failed to allocate AVFrame/AVPacket for NVENC");
        pl_sw_enc_destroy(enc);
        return NULL;
    }
    enc->yuv_frame->format = pl_sw_dst_pixfmt(enc);
    enc->yuv_frame->width = (int)enc->width;
    enc->yuv_frame->height = (int)enc->height;
    ret = av_frame_get_buffer(enc->yuv_frame, 32);
    if (ret < 0) {
        pl_sw_set_av_err(err_buf, err_cap, "av_frame_get_buffer(nvenc)", ret);
        pl_sw_enc_destroy(enc);
        return NULL;
    }
    return enc;
}

PlSwEncoder *pl_sw_enc_create(
    const PlVaapiEncoderConfig *cfg,
    char *err_buf,
    size_t err_cap
) {
    return pl_sw_enc_create_tuned(cfg, NULL, err_buf, err_cap);
}

const char *pl_sw_enc_backend_name(const PlSwEncoder *enc) {
    return enc ? enc->backend_name : "sw-invalid";
}

void pl_sw_enc_update_bitrate(PlSwEncoder *enc, uint32_t bitrate_kbps) {
    if (!enc || !enc->codec_ctx || bitrate_kbps == 0) {
        return;
    }
    int64_t bps = (int64_t)bitrate_kbps * 1000LL;
    int64_t hrd = (bps * (int64_t)(enc->vbv_ms ? enc->vbv_ms : 50U)) / 1000LL;
    if (hrd < 131072LL) hrd = 131072LL;
    if (enc->rate_control == 2) {
        enc->codec_ctx->rc_max_rate = bps;
    } else if (enc->rate_control == 1) {
        enc->codec_ctx->bit_rate = bps;
        enc->codec_ctx->rc_max_rate = (bps * 3LL) / 2LL;
    } else {
        enc->codec_ctx->bit_rate = bps;
        enc->codec_ctx->rc_max_rate = bps;
    }
    enc->codec_ctx->rc_buffer_size = (int)hrd;
}

/* Exact BT.709 Limited BGRX/BGRA/RGBX/RGBA -> YUV420P converter with nearest-neighbor scaling. */
static void pl_rgb32_to_bt709_yuv420p(
    const uint8_t *src,
    uint32_t src_w,
    uint32_t src_h,
    uint32_t src_stride,
    uint32_t drm_fourcc,
    AVFrame *dst
) {
    uint32_t dst_w = (uint32_t)dst->width;
    uint32_t dst_h = (uint32_t)dst->height;
    int swap_rb = (drm_fourcc == DRM_FORMAT_XBGR8888 || drm_fourcc == DRM_FORMAT_ABGR8888);

    uint8_t *y_plane = dst->data[0];
    uint8_t *u_plane = dst->data[1];
    uint8_t *v_plane = dst->data[2];
    int y_ls = dst->linesize[0];
    int u_ls = dst->linesize[1];
    int v_ls = dst->linesize[2];

    for (uint32_t dy = 0; dy < dst_h; dy++) {
        uint32_t sy = (uint32_t)(((uint64_t)dy * src_h) / dst_h);
        if (sy >= src_h) sy = src_h - 1;
        const uint8_t *srow = src + (size_t)sy * src_stride;
        uint8_t *yrow = y_plane + (size_t)dy * (size_t)y_ls;
        uint8_t *urow = (dy & 1U) == 0 ? (u_plane + (size_t)(dy >> 1) * (size_t)u_ls) : NULL;
        uint8_t *vrow = (dy & 1U) == 0 ? (v_plane + (size_t)(dy >> 1) * (size_t)v_ls) : NULL;

        for (uint32_t dx = 0; dx < dst_w; dx++) {
            uint32_t sx = (uint32_t)(((uint64_t)dx * src_w) / dst_w);
            if (sx >= src_w) sx = src_w - 1;
            const uint8_t *px = srow + (size_t)sx * 4U;
            int32_t r = swap_rb ? px[0] : px[2];
            int32_t g = px[1];
            int32_t b = swap_rb ? px[2] : px[0];

            /* BT.709 Limited (Q8 fixed-point):
             * Y  =  16 + ( 47*R + 157*G +  16*B + 128) >> 8
             * Cb = 128 + (-26*R -  87*G + 112*B + 128) >> 8
             * Cr = 128 + (112*R - 102*G -  10*B + 128) >> 8 */
            int32_t yv = 16 + ((47 * r + 157 * g + 16 * b + 128) >> 8);
            if (yv < 16) yv = 16;
            if (yv > 235) yv = 235;
            yrow[dx] = (uint8_t)yv;

            if (urow && (dx & 1U) == 0) {
                int32_t uv = 128 + ((-26 * r - 87 * g + 112 * b + 128) >> 8);
                int32_t vv = 128 + ((112 * r - 102 * g - 10 * b + 128) >> 8);
                if (uv < 16) uv = 16;
                if (uv > 240) uv = 240;
                if (vv < 16) vv = 16;
                if (vv > 240) vv = 240;
                urow[dx >> 1] = (uint8_t)uv;
                vrow[dx >> 1] = (uint8_t)vv;
            }
        }
    }
}

/* Exact full-resolution BT.709 Limited BGRX/BGRA/RGBX/RGBA -> YUV444P (ZERO chroma subsampling!). */
static void pl_rgb32_to_bt709_yuv444p(
    const uint8_t *src,
    uint32_t src_w,
    uint32_t src_h,
    uint32_t src_stride,
    uint32_t drm_fourcc,
    AVFrame *dst
) {
    uint32_t dst_w = (uint32_t)dst->width;
    uint32_t dst_h = (uint32_t)dst->height;
    int swap_rb = (drm_fourcc == DRM_FORMAT_XBGR8888 || drm_fourcc == DRM_FORMAT_ABGR8888);

    uint8_t *y_plane = dst->data[0];
    uint8_t *u_plane = dst->data[1];
    uint8_t *v_plane = dst->data[2];
    int y_ls = dst->linesize[0];
    int u_ls = dst->linesize[1];
    int v_ls = dst->linesize[2];

    for (uint32_t dy = 0; dy < dst_h; dy++) {
        uint32_t sy = (uint32_t)(((uint64_t)dy * src_h) / dst_h);
        if (sy >= src_h) sy = src_h - 1;
        const uint8_t *srow = src + (size_t)sy * src_stride;
        uint8_t *yrow = y_plane + (size_t)dy * (size_t)y_ls;
        uint8_t *urow = u_plane + (size_t)dy * (size_t)u_ls;
        uint8_t *vrow = v_plane + (size_t)dy * (size_t)v_ls;

        for (uint32_t dx = 0; dx < dst_w; dx++) {
            uint32_t sx = (uint32_t)(((uint64_t)dx * src_w) / dst_w);
            if (sx >= src_w) sx = src_w - 1;
            const uint8_t *px = srow + (size_t)sx * 4U;
            int32_t r = swap_rb ? px[0] : px[2];
            int32_t g = px[1];
            int32_t b = swap_rb ? px[2] : px[0];

            int32_t yv = 16 + ((47 * r + 157 * g + 16 * b + 128) >> 8);
            int32_t uv = 128 + ((-26 * r - 87 * g + 112 * b + 128) >> 8);
            int32_t vv = 128 + ((112 * r - 102 * g - 10 * b + 128) >> 8);
            if (yv < 16) yv = 16;
            if (yv > 235) yv = 235;
            if (uv < 16) uv = 16;
            if (uv > 240) uv = 240;
            if (vv < 16) vv = 16;
            if (vv > 240) vv = 240;
            yrow[dx] = (uint8_t)yv;
            urow[dx] = (uint8_t)uv;
            vrow[dx] = (uint8_t)vv;
        }
    }
}

static int pl_sw_submit_and_receive(
    PlSwEncoder *enc,
    int64_t pts_us,
    int force_idr,
    const uint8_t **out_data,
    size_t *out_len,
    int *out_is_idr,
    char *err_buf,
    size_t err_cap
) {
    AVFrame *f = enc->yuv_frame;
    f->pts = pts_us;
    f->color_primaries = AVCOL_PRI_BT709;
    f->color_trc = AVCOL_TRC_BT709;
    f->colorspace = AVCOL_SPC_BT709;
    f->color_range = enc->full_range ? AVCOL_RANGE_JPEG : AVCOL_RANGE_MPEG;
    if (force_idr) {
        f->pict_type = AV_PICTURE_TYPE_I;
        f->flags |= AV_FRAME_FLAG_KEY;
    } else {
        f->pict_type = AV_PICTURE_TYPE_NONE;
        f->flags &= ~AV_FRAME_FLAG_KEY;
    }

    int ret = avcodec_send_frame(enc->codec_ctx, f);
    if (ret < 0) {
        pl_sw_set_av_err(err_buf, err_cap, "avcodec_send_frame(sw)", ret);
        return -1;
    }
    av_packet_unref(enc->out_pkt);
    ret = avcodec_receive_packet(enc->codec_ctx, enc->out_pkt);
    if (ret == AVERROR(EAGAIN)) {
        *out_data = NULL;
        *out_len = 0;
        *out_is_idr = 0;
        return 0;
    }
    if (ret < 0) {
        pl_sw_set_av_err(err_buf, err_cap, "avcodec_receive_packet(sw)", ret);
        return -1;
    }
    *out_data = enc->out_pkt->data;
    *out_len = (size_t)enc->out_pkt->size;
    *out_is_idr = (enc->out_pkt->flags & AV_PKT_FLAG_KEY) ? 1 : 0;
    return 1;
}

static int pl_sw_convert_with_swscale(
    PlSwEncoder *enc,
    const uint8_t *src_ptr,
    const uint8_t *src_plane1_ptr,
    const PlDmaBufDesc *desc
) {
    enum AVPixelFormat src_fmt = pl_drm_fourcc_to_av_pixfmt(desc->drm_fourcc);
    enum AVPixelFormat dst_fmt = pl_sw_dst_pixfmt(enc);

    if (!enc->sws_ctx ||
        enc->sws_src_w != desc->width ||
        enc->sws_src_h != desc->height ||
        enc->sws_src_fmt != src_fmt) {
        if (enc->sws_ctx) {
            sws_freeContext(enc->sws_ctx);
            enc->sws_ctx = NULL;
        }
        int flags = (desc->width == enc->width && desc->height == enc->height)
            ? SWS_POINT
            : SWS_FAST_BILINEAR;
        /* Allocate -> set options (including `threads` BEFORE sws_init_context!) -> init.
         * Calling av_opt_set_int("threads") after sws_getCachedContext is silently ignored by FFmpeg. */
        struct SwsContext *ctx = sws_alloc_context();
        if (!ctx) {
            return -1;
        }
        (void)av_opt_set_int(ctx, "srcw", (int64_t)desc->width, 0);
        (void)av_opt_set_int(ctx, "srch", (int64_t)desc->height, 0);
        (void)av_opt_set_int(ctx, "src_format", (int64_t)src_fmt, 0);
        (void)av_opt_set_int(ctx, "dstw", (int64_t)enc->width, 0);
        (void)av_opt_set_int(ctx, "dsth", (int64_t)enc->height, 0);
        (void)av_opt_set_int(ctx, "dst_format", (int64_t)dst_fmt, 0);
        (void)av_opt_set_int(ctx, "sws_flags", (int64_t)flags, 0);
        if (enc->sws_threads > 1) {
            (void)av_opt_set_int(ctx, "threads", (int64_t)enc->sws_threads, 0);
        }
        if (sws_init_context(ctx, NULL, NULL) < 0) {
            sws_freeContext(ctx);
            return -1;
        }
        enc->sws_ctx = ctx;
        enc->sws_src_w = desc->width;
        enc->sws_src_h = desc->height;
        enc->sws_src_fmt = src_fmt;

        /* Lock exact BT.709 colorspace & Limited/Full range so WGSL matches 100%. */
        const int *coeffs = sws_getCoefficients(SWS_CS_ITU709);
        int src_full = (src_fmt == AV_PIX_FMT_NV12) ? (enc->full_range ? 1 : 0) : 1;
        int dst_full = enc->full_range ? 1 : 0;
        (void)sws_setColorspaceDetails(
            enc->sws_ctx,
            coeffs,
            src_full,
            coeffs,
            dst_full,
            0,
            1 << 16,
            1 << 16
        );
    }

    const uint8_t *src_slices[4] = { src_ptr, NULL, NULL, NULL };
    int src_strides[4] = { (int)desc->strides[0], 0, 0, 0 };
    if (src_fmt == AV_PIX_FMT_NV12 && desc->num_planes >= 2) {
        if (!src_plane1_ptr) {
            return -1;
        }
        src_slices[1] = src_plane1_ptr;
        src_strides[1] = (int)desc->strides[1];
    }

    int out_h = sws_scale(
        enc->sws_ctx,
        src_slices,
        src_strides,
        0,
        (int)desc->height,
        enc->yuv_frame->data,
        enc->yuv_frame->linesize
    );
    return (out_h > 0) ? 0 : -1;
}

int pl_sw_enc_encode_frame(
    PlSwEncoder *enc,
    const PlDmaBufDesc *desc,
    int64_t pts_us,
    int force_idr,
    const uint8_t **out_data,
    size_t *out_len,
    int *out_is_idr,
    uint32_t *out_convert_us,
    uint32_t *out_encode_us,
    char *err_buf,
    size_t err_cap
) {
    if (out_convert_us) *out_convert_us = 0;
    if (out_encode_us) *out_encode_us = 0;

    if (!enc || !desc || desc->width == 0 || desc->height == 0 ||
        desc->width > 16384U || desc->height > 16384U || desc->strides[0] == 0) {
        pl_sw_set_err(err_buf, err_cap, "invalid PlDmaBufDesc for software encoder");
        return -1;
    }

    uint64_t min_stride0 = (desc->drm_fourcc == DRM_FORMAT_NV12)
        ? (uint64_t)desc->width
        : (uint64_t)desc->width * 4ULL;
    if ((uint64_t)desc->strides[0] < min_stride0) {
        pl_sw_set_err(err_buf, err_cap, "software encoder plane 0 stride smaller than row width");
        return -1;
    }
    uint64_t plane0_end = (uint64_t)desc->offsets[0] + (uint64_t)desc->strides[0] * (uint64_t)desc->height;
    if (desc->sizes[0] > 0 && plane0_end > (uint64_t)desc->sizes[0]) {
        pl_sw_set_err(err_buf, err_cap, "software encoder plane 0 exceeds buffer size");
        return -1;
    }
    uint64_t required_map_len = plane0_end;
    uint64_t uv_plane1_end = 0;
    if (desc->drm_fourcc == DRM_FORMAT_NV12 && desc->num_planes >= 2) {
        if ((uint64_t)desc->strides[1] < (uint64_t)desc->width) {
            pl_sw_set_err(err_buf, err_cap, "software encoder NV12 plane 1 stride too small");
            return -1;
        }
        uint64_t uv_h = ((uint64_t)desc->height + 1ULL) / 2ULL;
        uint64_t plane1_end = (uint64_t)desc->offsets[1] + (uint64_t)desc->strides[1] * uv_h;
        uint64_t limit1 = desc->sizes[1] > 0 ? (uint64_t)desc->sizes[1] : (uint64_t)desc->sizes[0];
        if (limit1 > 0 && plane1_end > limit1) {
            pl_sw_set_err(err_buf, err_cap, "software encoder NV12 plane 1 exceeds buffer size");
            return -1;
        }
        uv_plane1_end = plane1_end;
        if ((desc->fds[1] < 0 || desc->fds[1] == desc->fds[0]) && plane1_end > required_map_len) {
            required_map_len = plane1_end;
        }
    }

    int ret = av_frame_make_writable(enc->yuv_frame);
    if (ret < 0) {
        pl_sw_set_av_err(err_buf, err_cap, "av_frame_make_writable", ret);
        return -1;
    }

    uint64_t t_conv_start = pl_sw_now_us();

    const uint8_t *src_ptr = desc->cpu_ptrs[0] ? desc->cpu_ptrs[0] : desc->cpu_ptr;
    const uint8_t *src_plane1_ptr = desc->cpu_ptrs[1];
    void *mapped_base = NULL;
    size_t mapped_len = 0;
    int dmabuf_synced_fd = -1;
    void *mapped_base1 = NULL;
    size_t mapped_len1 = 0;
    int dmabuf_synced_fd1 = -1;

    if (!src_ptr) {
        if (desc->fds[0] < 0) {
            pl_sw_set_err(err_buf, err_cap, "software encoder frame has neither cpu_ptr nor valid fd");
            return -1;
        }
        mapped_len = (size_t)required_map_len;
        if ((uint64_t)desc->sizes[0] > required_map_len) {
            mapped_len = (size_t)desc->sizes[0];
        }
        mapped_base = mmap(NULL, mapped_len, PROT_READ, MAP_SHARED, desc->fds[0], 0);
        if (mapped_base == MAP_FAILED) {
            pl_sw_set_err(err_buf, err_cap, "mmap(fd=%d, len=%zu) failed", desc->fds[0], mapped_len);
            return -1;
        }
#ifdef DMA_BUF_IOCTL_SYNC
        if (desc->data_type == 0U) {
            struct dma_buf_sync sync_start;
            sync_start.flags = DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ;
            (void)ioctl(desc->fds[0], DMA_BUF_IOCTL_SYNC, &sync_start);
            dmabuf_synced_fd = desc->fds[0];
        }
#endif
        src_ptr = (const uint8_t *)mapped_base + desc->offsets[0];
    } else {
        src_ptr += desc->offsets[0];
    }

    if (desc->drm_fourcc == DRM_FORMAT_NV12 && desc->num_planes >= 2) {
        if (src_plane1_ptr) {
            src_plane1_ptr += desc->offsets[1];
        } else if (desc->fds[1] >= 0 && desc->fds[1] != desc->fds[0]) {
            mapped_len1 = (size_t)uv_plane1_end;
            if ((uint64_t)desc->sizes[1] > uv_plane1_end) {
                mapped_len1 = (size_t)desc->sizes[1];
            }
            mapped_base1 = mmap(NULL, mapped_len1, PROT_READ, MAP_SHARED, desc->fds[1], 0);
            if (mapped_base1 == MAP_FAILED) {
                mapped_base1 = NULL;
                pl_sw_set_err(err_buf, err_cap, "mmap(plane1 fd=%d, len=%zu) failed", desc->fds[1], mapped_len1);
#ifdef DMA_BUF_IOCTL_SYNC
                if (dmabuf_synced_fd >= 0) {
                    struct dma_buf_sync sync_end;
                    sync_end.flags = DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ;
                    (void)ioctl(dmabuf_synced_fd, DMA_BUF_IOCTL_SYNC, &sync_end);
                }
#endif
                if (mapped_base) munmap(mapped_base, mapped_len);
                return -1;
            }
#ifdef DMA_BUF_IOCTL_SYNC
            if (desc->data_type == 0U) {
                struct dma_buf_sync sync_start1;
                sync_start1.flags = DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ;
                (void)ioctl(desc->fds[1], DMA_BUF_IOCTL_SYNC, &sync_start1);
                dmabuf_synced_fd1 = desc->fds[1];
            }
#endif
            src_plane1_ptr = (const uint8_t *)mapped_base1 + desc->offsets[1];
        } else if (mapped_base && uv_plane1_end <= mapped_len) {
            src_plane1_ptr = (const uint8_t *)mapped_base + desc->offsets[1];
        }
    }

    /* Fast path: SIMD multi-threaded libswscale (AVX2/AVX-512/SSE2); fallback strictly to 32-bit RGB -> planar YUV. */
    int conv_ok = (pl_sw_convert_with_swscale(enc, src_ptr, src_plane1_ptr, desc) == 0);
    if (!conv_ok) {
        enum AVPixelFormat dst_fmt = pl_sw_dst_pixfmt(enc);
        int src_is_rgb32 = (desc->drm_fourcc != DRM_FORMAT_NV12);
        if (src_is_rgb32 && enc->chroma_444 && dst_fmt == AV_PIX_FMT_YUV444P) {
            pl_rgb32_to_bt709_yuv444p(
                src_ptr,
                desc->width,
                desc->height,
                desc->strides[0],
                desc->drm_fourcc,
                enc->yuv_frame
            );
            conv_ok = 1;
        } else if (src_is_rgb32 && !enc->chroma_444 && dst_fmt == AV_PIX_FMT_YUV420P) {
            pl_rgb32_to_bt709_yuv420p(
                src_ptr,
                desc->width,
                desc->height,
                desc->strides[0],
                desc->drm_fourcc,
                enc->yuv_frame
            );
            conv_ok = 1;
        }
    }

#ifdef DMA_BUF_IOCTL_SYNC
    if (dmabuf_synced_fd1 >= 0) {
        struct dma_buf_sync sync_end1;
        sync_end1.flags = DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ;
        (void)ioctl(dmabuf_synced_fd1, DMA_BUF_IOCTL_SYNC, &sync_end1);
    }
    if (dmabuf_synced_fd >= 0) {
        struct dma_buf_sync sync_end;
        sync_end.flags = DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ;
        (void)ioctl(dmabuf_synced_fd, DMA_BUF_IOCTL_SYNC, &sync_end);
    }
#endif
    if (mapped_base1) {
        munmap(mapped_base1, mapped_len1);
    }
    if (mapped_base) {
        munmap(mapped_base, mapped_len);
    }
    if (!conv_ok) {
        pl_sw_set_err(err_buf, err_cap, "pixel format conversion failed");
        return -1;
    }

    uint64_t t_enc_start = pl_sw_now_us();
    if (out_convert_us) {
        *out_convert_us = (uint32_t)(t_enc_start - t_conv_start);
    }

    enc->has_encoded_frame = 1;
    int rc = pl_sw_submit_and_receive(
        enc,
        pts_us,
        force_idr,
        out_data,
        out_len,
        out_is_idr,
        err_buf,
        err_cap
    );

    uint64_t t_enc_end = pl_sw_now_us();
    if (out_encode_us) {
        *out_encode_us = (uint32_t)(t_enc_end - t_enc_start);
    }
    return rc;
}

/* Constant Frame Rate (CFR) idle repeat for SW/NVENC encoders using the last prepared YUV frame. */
int pl_sw_enc_repeat_last_frame(
    PlSwEncoder *enc,
    int64_t pts_us,
    int force_idr,
    const uint8_t **out_data,
    size_t *out_len,
    int *out_is_idr,
    uint32_t *out_encode_us,
    char *err_buf,
    size_t err_cap
) {
    if (!enc || !enc->has_encoded_frame || !enc->yuv_frame) {
        *out_data = NULL;
        *out_len = 0;
        *out_is_idr = 0;
        if (out_encode_us) *out_encode_us = 0;
        return 0;
    }
    uint64_t t_enc_start = pl_sw_now_us();
    int rc = pl_sw_submit_and_receive(
        enc,
        pts_us,
        force_idr,
        out_data,
        out_len,
        out_is_idr,
        err_buf,
        err_cap
    );
    uint64_t t_enc_end = pl_sw_now_us();
    if (out_encode_us) {
        *out_encode_us = (uint32_t)(t_enc_end - t_enc_start);
    }
    return rc;
}

int pl_sw_enc_encode_test_frame(
    PlSwEncoder *enc,
    uint32_t frame_index,
    int64_t pts_us,
    int force_idr,
    const uint8_t **out_data,
    size_t *out_len,
    int *out_is_idr,
    char *err_buf,
    size_t err_cap
) {
    if (!enc) {
        pl_sw_set_err(err_buf, err_cap, "null software encoder");
        return -1;
    }
    int ret = av_frame_make_writable(enc->yuv_frame);
    if (ret < 0) {
        pl_sw_set_av_err(err_buf, err_cap, "av_frame_make_writable", ret);
        return -1;
    }
    AVFrame *f = enc->yuv_frame;
    if (!enc->test_initialized) {
        for (uint32_t y = 0; y < enc->height; y++) {
            memset(f->data[0] + (size_t)y * (size_t)f->linesize[0], 42, enc->width);
        }
        if (f->format == AV_PIX_FMT_NV12) {
            uint32_t ch_h = enc->height / 2;
            for (uint32_t y = 0; y < ch_h; y++) {
                memset(f->data[1] + (size_t)y * (size_t)f->linesize[1], 128, enc->width);
            }
        } else {
            uint32_t ch_h = enc->chroma_444 ? enc->height : (enc->height / 2);
            uint32_t ch_w = enc->chroma_444 ? enc->width : (enc->width / 2);
            for (uint32_t y = 0; y < ch_h; y++) {
                memset(f->data[1] + (size_t)y * (size_t)f->linesize[1], 128, ch_w);
                memset(f->data[2] + (size_t)y * (size_t)f->linesize[2], 128, ch_w);
            }
        }
        enc->test_initialized = 1;
    }
    uint32_t bar_w = enc->width < 64 ? enc->width : 64;
    uint32_t span = enc->width > bar_w ? (enc->width - bar_w) : 1;
    uint32_t prev_x = enc->width > bar_w ? (((frame_index > 0 ? frame_index - 1 : 0) * 24) % span) : 0;
    uint32_t bar_x = enc->width > bar_w ? ((frame_index * 24) % span) : 0;
    uint32_t bar_h = enc->height < 96 ? enc->height : 96;
    for (uint32_t y = 0; y < bar_h; y++) {
        uint8_t *row = f->data[0] + (size_t)y * (size_t)f->linesize[0];
        memset(row + prev_x, 42, bar_w);
        memset(row + bar_x, 224, bar_w);
    }
    return pl_sw_submit_and_receive(
        enc,
        pts_us,
        force_idr,
        out_data,
        out_len,
        out_is_idr,
        err_buf,
        err_cap
    );
}
