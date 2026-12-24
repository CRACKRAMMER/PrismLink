#define _POSIX_C_SOURCE 200809L

#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <drm_fourcc.h>
#include <va/va.h>
#include <va/va_drm.h>
#include <va/va_drmcommon.h>
#include <va/va_vpp.h>

#include <libavcodec/avcodec.h>
#include <libavutil/buffer.h>
#include <libavutil/error.h>
#include <libavutil/frame.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_vaapi.h>
#include <libavutil/opt.h>
#include <libavutil/pixfmt.h>

#define PL_VAAPI_POOL_SIZE 8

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
    /* 1 = H.264, 2 = HEVC, 3 = AV1 */
    uint32_t codec_id;
    /* 0 = Limited (MPEG 16-235), 1 = Full (JPEG 0-255) */
    uint32_t full_range;
    /* 0 = BT.709 8-bit SDR (NV12), 1 = BT.2020 10-bit HDR10 PQ (P010) */
    uint32_t hdr10;
    /* 0 = YUV 4:2:0, 1 = YUV 4:4:4 */
    uint32_t chroma_444;
    /* Optional explicit /dev/dri/renderD* path; NULL or empty = auto-select */
    const char *render_node;
} PlVaapiEncoderConfig;

typedef struct PlVaapiEncoder {
    int drm_fd;
    char render_node_path[64];
    VADisplay va_display;
    VAConfigID vpp_config;
    VAContextID vpp_context;

    AVBufferRef *hw_device_ref;
    AVBufferRef *hw_frames_ref;
    AVCodecContext *codec_ctx;
    AVFrame *work_frame;
    AVFrame *test_sw_frame;
    AVPacket *out_pkt;

    uint32_t width;
    uint32_t height;
    uint32_t fps;
    uint32_t full_range;
    uint32_t hdr10;
    uint32_t chroma_444;
} PlVaapiEncoder;

static void pl_set_err(char *buf, size_t cap, const char *fmt, ...) {
    if (!buf || cap == 0) {
        return;
    }
    va_list args;
    va_start(args, fmt);
    vsnprintf(buf, cap, fmt, args);
    va_end(args);
}

static void pl_set_av_err(char *buf, size_t cap, const char *ctx, int averr) {
    char avmsg[128];
    av_strerror(averr, avmsg, sizeof(avmsg));
    pl_set_err(buf, cap, "%s: %s (%d)", ctx, avmsg, averr);
}

static VAProfile pl_va_profile_for_cfg(uint32_t codec_id, uint32_t hdr10, uint32_t chroma_444) {
    if (codec_id == 1) {
        return VAProfileH264High;
    }
    if (codec_id == 3) {
        return VAProfileAV1Profile0;
    }
#ifdef VAProfileHEVCMain444_10
    if (chroma_444 && hdr10) {
        return VAProfileHEVCMain444_10;
    }
#endif
#ifdef VAProfileHEVCMain444
    if (chroma_444) {
        return VAProfileHEVCMain444;
    }
#endif
    (void)chroma_444;
    if (hdr10) {
        return VAProfileHEVCMain10;
    }
    return VAProfileHEVCMain;
}

static VAProfile pl_va_profile_for_codec(uint32_t codec_id) {
    return pl_va_profile_for_cfg(codec_id, 0, 0);
}

static const char *pl_avcodec_name_for_codec(uint32_t codec_id) {
    switch (codec_id) {
        case 1:
            return "h264_vaapi";
        case 3:
            return "av1_vaapi";
        case 2:
        default:
            return "hevc_vaapi";
    }
}

static uint32_t pl_va_rt_format_for_fourcc(uint32_t fourcc) {
    switch (fourcc) {
        case DRM_FORMAT_NV12:
            return VA_RT_FORMAT_YUV420;
        case DRM_FORMAT_P010:
            return VA_RT_FORMAT_YUV420_10;
        default:
            return VA_RT_FORMAT_RGB32;
    }
}

/* VADRMPRIMESurfaceDescriptor.fourcc requires VA_FOURCC_* (NOT DRM_FORMAT_*!). */
static uint32_t pl_va_fourcc_for_drm_format(uint32_t drm_fourcc) {
    switch (drm_fourcc) {
        case DRM_FORMAT_XRGB8888:
            return VA_FOURCC_BGRX;
        case DRM_FORMAT_ARGB8888:
            return VA_FOURCC_BGRA;
        case DRM_FORMAT_XBGR8888:
            return VA_FOURCC_RGBX;
        case DRM_FORMAT_ABGR8888:
            return VA_FOURCC_RGBA;
        case DRM_FORMAT_NV12:
            return VA_FOURCC_NV12;
        case DRM_FORMAT_P010:
            return VA_FOURCC_P010;
        default:
            return VA_FOURCC_BGRX;
    }
}

static int pl_is_yuv_drm_format(uint32_t drm_fourcc) {
    return drm_fourcc == DRM_FORMAT_NV12 || drm_fourcc == DRM_FORMAT_P010;
}

/* Fill VADRMPRIMESurfaceDescriptor deduplicating shared DMA-BUF fds (e.g. AMD DCC planes)
 * and querying real BO size via lseek when PipeWire reports maxsize=0. */
static void pl_fill_drm_prime2_desc(const PlDmaBufDesc *desc, VADRMPRIMESurfaceDescriptor *prime) {
    memset(prime, 0, sizeof(*prime));
    prime->fourcc = pl_va_fourcc_for_drm_format(desc->drm_fourcc);
    prime->width = desc->width;
    prime->height = desc->height;

    uint32_t planes = desc->num_planes > 4 ? 4 : desc->num_planes;
    prime->num_layers = 1;
    prime->layers[0].drm_format = desc->drm_fourcc;
    prime->layers[0].num_planes = planes;

    uint32_t num_objects = 0;
    for (uint32_t i = 0; i < planes; i++) {
        int fd = desc->fds[i];
        uint32_t obj_idx = num_objects;
        for (uint32_t j = 0; j < num_objects; j++) {
            if (prime->objects[j].fd == fd) {
                obj_idx = j;
                break;
            }
        }
        if (obj_idx == num_objects) {
            uint32_t sz = desc->sizes[i];
            off_t real_sz = lseek(fd, 0, SEEK_END);
            if (real_sz > 0) {
                sz = (uint32_t)real_sz;
                (void)lseek(fd, 0, SEEK_SET);
            }
            prime->objects[num_objects].fd = fd;
            prime->objects[num_objects].size = sz;
            prime->objects[num_objects].drm_format_modifier = desc->modifier;
            num_objects++;
        }
        prime->layers[0].object_index[i] = obj_idx;
        prime->layers[0].offset[i] = desc->offsets[i];
        prime->layers[0].pitch[i] = desc->strides[i];
    }
    prime->num_objects = num_objects;
}

static int pl_node_supports_enc_and_vpp(VADisplay dpy, VAProfile want_profile) {
    int max_ep = vaMaxNumEntrypoints(dpy);
    if (max_ep <= 0) {
        return 0;
    }
    VAEntrypoint *eps = (VAEntrypoint *)calloc((size_t)max_ep, sizeof(VAEntrypoint));
    if (!eps) {
        return 0;
    }
    int num_ep = 0;
    int has_enc = 0;
    if (vaQueryConfigEntrypoints(dpy, want_profile, eps, &num_ep) == VA_STATUS_SUCCESS) {
        for (int i = 0; i < num_ep; i++) {
            if (eps[i] == VAEntrypointEncSlice || eps[i] == VAEntrypointEncSliceLP) {
                has_enc = 1;
                break;
            }
        }
    }
    int has_vpp = 0;
    num_ep = 0;
    if (vaQueryConfigEntrypoints(dpy, VAProfileNone, eps, &num_ep) == VA_STATUS_SUCCESS) {
        for (int i = 0; i < num_ep; i++) {
            if (eps[i] == VAEntrypointVideoProc) {
                has_vpp = 1;
                break;
            }
        }
    }
    free(eps);
    return has_enc && has_vpp;
}

/* Honest hardware capability probe: checks whether any /dev/dri/renderD* supports the requested
 * VAProfile (e.g., VAProfileHEVCMain10 for HDR10, VAProfileHEVCMain444 for hw_444, VAProfileAV1Profile0). */
int pl_vaapi_probe_profile(uint32_t codec_id, uint32_t hdr10, uint32_t chroma_444) {
    if (chroma_444 && codec_id != 2) {
        return 0;
    }
#ifndef VAProfileHEVCMain444
    if (chroma_444) {
        return 0;
    }
#endif
    VAProfile want = pl_va_profile_for_cfg(codec_id, hdr10, chroma_444);
    char candidate[64];
    for (int idx = 128; idx < 136; idx++) {
        snprintf(candidate, sizeof(candidate), "/dev/dri/renderD%d", idx);
        int fd = open(candidate, O_RDWR | O_CLOEXEC);
        if (fd < 0) {
            continue;
        }
        VADisplay dpy = vaGetDisplayDRM(fd);
        if (!dpy) {
            close(fd);
            continue;
        }
        int major = 0, minor = 0;
        int ok = 0;
        if (vaInitialize(dpy, &major, &minor) == VA_STATUS_SUCCESS) {
            ok = pl_node_supports_enc_and_vpp(dpy, want);
        }
        vaTerminate(dpy);
        close(fd);
        if (ok) {
            return 1;
        }
    }
    return 0;
}

/* Probe all /dev/dri/renderD* nodes (multi-GPU safe) or open explicit requested node. */
static int pl_open_matching_render_node(
    const char *explicit_node,
    VAProfile want_profile,
    char *chosen_path,
    size_t chosen_cap,
    VADisplay *out_dpy,
    char *err_buf,
    size_t err_cap
) {

    if (explicit_node && explicit_node[0] != '\0') {
        int fd = open(explicit_node, O_RDWR | O_CLOEXEC);
        if (fd < 0) {
            pl_set_err(err_buf, err_cap, "failed to open %s: %s", explicit_node, strerror(errno));
            return -1;
        }
        VADisplay dpy = vaGetDisplayDRM(fd);
        if (!dpy) {
            close(fd);
            pl_set_err(err_buf, err_cap, "vaGetDisplayDRM failed on %s", explicit_node);
            return -1;
        }
        int major = 0, minor = 0;
        VAStatus st = vaInitialize(dpy, &major, &minor);
        if (st != VA_STATUS_SUCCESS) {
            vaTerminate(dpy);
            close(fd);
            pl_set_err(err_buf, err_cap, "vaInitialize(%s): %s", explicit_node, vaErrorStr(st));
            return -1;
        }
        snprintf(chosen_path, chosen_cap, "%s", explicit_node);
        *out_dpy = dpy;
        return fd;
    }

    char candidate[64];
    for (int idx = 128; idx < 136; idx++) {
        snprintf(candidate, sizeof(candidate), "/dev/dri/renderD%d", idx);
        int fd = open(candidate, O_RDWR | O_CLOEXEC);
        if (fd < 0) {
            continue;
        }
        VADisplay dpy = vaGetDisplayDRM(fd);
        if (!dpy) {
            close(fd);
            continue;
        }
        int major = 0, minor = 0;
        if (vaInitialize(dpy, &major, &minor) != VA_STATUS_SUCCESS) {
            vaTerminate(dpy);
            close(fd);
            continue;
        }
        if (pl_node_supports_enc_and_vpp(dpy, want_profile)) {
            snprintf(chosen_path, chosen_cap, "%s", candidate);
            *out_dpy = dpy;
            return fd;
        }
        vaTerminate(dpy);
        close(fd);
    }

    pl_set_err(
        err_buf,
        err_cap,
        "no /dev/dri/renderD* node supports VA-API VideoProc + EncSlice for VAProfile %d",
        (int)want_profile
    );
    return -1;
}

/* Multi-GPU helper: probe which /dev/dri/renderD* node can import a given DMA-BUF descriptor. */
int pl_vaapi_find_render_node_for_dmabuf(
    const PlDmaBufDesc *desc,
    uint32_t codec_id,
    char *out_path,
    size_t out_cap
) {
    if (!desc || !out_path || out_cap == 0 || desc->num_planes == 0) {
        return -1;
    }
    VAProfile want_profile = pl_va_profile_for_codec(codec_id);
    char candidate[64];

    for (int idx = 128; idx < 136; idx++) {
        snprintf(candidate, sizeof(candidate), "/dev/dri/renderD%d", idx);
        int fd = open(candidate, O_RDWR | O_CLOEXEC);
        if (fd < 0) {
            continue;
        }
        VADisplay dpy = vaGetDisplayDRM(fd);
        if (!dpy) {
            close(fd);
            continue;
        }
        int major = 0, minor = 0;
        if (vaInitialize(dpy, &major, &minor) != VA_STATUS_SUCCESS ||
            !pl_node_supports_enc_and_vpp(dpy, want_profile)) {
            vaTerminate(dpy);
            close(fd);
            continue;
        }

        VADRMPRIMESurfaceDescriptor prime;
        pl_fill_drm_prime2_desc(desc, &prime);

        VASurfaceAttrib attrs[2];
        memset(attrs, 0, sizeof(attrs));
        attrs[0].type = VASurfaceAttribMemoryType;
        attrs[0].flags = VA_SURFACE_ATTRIB_SETTABLE;
        attrs[0].value.type = VAGenericValueTypeInteger;
        attrs[0].value.value.i = VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2;
        attrs[1].type = VASurfaceAttribExternalBufferDescriptor;
        attrs[1].flags = VA_SURFACE_ATTRIB_SETTABLE;
        attrs[1].value.type = VAGenericValueTypePointer;
        attrs[1].value.value.p = &prime;

        VASurfaceID test_surf = VA_INVALID_SURFACE;
        VAStatus st = vaCreateSurfaces(
            dpy,
            pl_va_rt_format_for_fourcc(desc->drm_fourcc),
            desc->width,
            desc->height,
            &test_surf,
            1,
            attrs,
            2
        );
        if (st == VA_STATUS_SUCCESS) {
            vaDestroySurfaces(dpy, &test_surf, 1);
            vaTerminate(dpy);
            close(fd);
            snprintf(out_path, out_cap, "%s", candidate);
            return 0;
        }

        vaTerminate(dpy);
        close(fd);
    }

    return -1;
}

void pl_vaapi_enc_destroy(PlVaapiEncoder *enc) {
    if (!enc) {
        return;
    }
    if (enc->out_pkt) {
        av_packet_free(&enc->out_pkt);
    }
    if (enc->test_sw_frame) {
        av_frame_free(&enc->test_sw_frame);
    }
    if (enc->work_frame) {
        av_frame_free(&enc->work_frame);
    }
    if (enc->codec_ctx) {
        avcodec_free_context(&enc->codec_ctx);
    }
    if (enc->hw_frames_ref) {
        av_buffer_unref(&enc->hw_frames_ref);
    }
    if (enc->hw_device_ref) {
        av_buffer_unref(&enc->hw_device_ref);
    }
    if (enc->va_display) {
        if (enc->vpp_context != VA_INVALID_ID) {
            vaDestroyContext(enc->va_display, enc->vpp_context);
        }
        if (enc->vpp_config != VA_INVALID_ID) {
            vaDestroyConfig(enc->va_display, enc->vpp_config);
        }
        vaTerminate(enc->va_display);
    }
    if (enc->drm_fd >= 0) {
        close(enc->drm_fd);
    }
    free(enc);
}

PlVaapiEncoder *pl_vaapi_enc_create(
    const PlVaapiEncoderConfig *cfg,
    char *err_buf,
    size_t err_cap
) {
    if (!cfg || cfg->width < 2 || cfg->height < 2 || cfg->width > 8192 || cfg->height > 8192 || cfg->fps == 0 || cfg->fps > 360) {
        pl_set_err(err_buf, err_cap, "invalid encoder dimensions or fps");
        return NULL;
    }

    PlVaapiEncoder *enc = (PlVaapiEncoder *)calloc(1, sizeof(PlVaapiEncoder));
    if (!enc) {
        pl_set_err(err_buf, err_cap, "out of memory allocating PlVaapiEncoder");
        return NULL;
    }
    enc->drm_fd = -1;
    enc->vpp_config = VA_INVALID_ID;
    enc->vpp_context = VA_INVALID_ID;
    enc->width = cfg->width;
    enc->height = cfg->height;
    enc->fps = cfg->fps;
    enc->full_range = cfg->full_range;
    enc->hdr10 = cfg->hdr10 ? 1U : 0U;
    enc->chroma_444 = cfg->chroma_444 ? 1U : 0U;

    VAProfile want_profile = pl_va_profile_for_cfg(cfg->codec_id, enc->hdr10, enc->chroma_444);
    enc->drm_fd = pl_open_matching_render_node(
        cfg->render_node,
        want_profile,
        enc->render_node_path,
        sizeof(enc->render_node_path),
        &enc->va_display,
        err_buf,
        err_cap
    );
    if (enc->drm_fd < 0) {
        pl_vaapi_enc_destroy(enc);
        return NULL;
    }

    /* 1. Create VAEntrypointVideoProc config & context on the shared VADisplay */
    VAStatus st = vaCreateConfig(
        enc->va_display,
        VAProfileNone,
        VAEntrypointVideoProc,
        NULL,
        0,
        &enc->vpp_config
    );
    if (st != VA_STATUS_SUCCESS) {
        pl_set_err(err_buf, err_cap, "vaCreateConfig(VideoProc): %s", vaErrorStr(st));
        pl_vaapi_enc_destroy(enc);
        return NULL;
    }

    st = vaCreateContext(
        enc->va_display,
        enc->vpp_config,
        (int)cfg->width,
        (int)cfg->height,
        VA_PROGRESSIVE,
        NULL,
        0,
        &enc->vpp_context
    );
    if (st != VA_STATUS_SUCCESS) {
        pl_set_err(err_buf, err_cap, "vaCreateContext(VideoProc): %s", vaErrorStr(st));
        pl_vaapi_enc_destroy(enc);
        return NULL;
    }

    /* 2. Wrap the EXACT SAME VADisplay in FFmpeg AVHWDeviceContext (strictly shared VADisplay) */
    enc->hw_device_ref = av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_VAAPI);
    if (!enc->hw_device_ref) {
        pl_set_err(err_buf, err_cap, "av_hwdevice_ctx_alloc(VAAPI) failed");
        pl_vaapi_enc_destroy(enc);
        return NULL;
    }
    AVHWDeviceContext *dev_ctx = (AVHWDeviceContext *)enc->hw_device_ref->data;
    AVVAAPIDeviceContext *va_hwctx = (AVVAAPIDeviceContext *)dev_ctx->hwctx;
    va_hwctx->display = enc->va_display;
    /* We own va_display lifetime in PlVaapiEncoder; prevent FFmpeg from calling vaTerminate. */
    dev_ctx->free = NULL;

    int ret = av_hwdevice_ctx_init(enc->hw_device_ref);
    if (ret < 0) {
        pl_set_av_err(err_buf, err_cap, "av_hwdevice_ctx_init(VAAPI)", ret);
        pl_vaapi_enc_destroy(enc);
        return NULL;
    }

    /* 3. Allocate 8-frame NV12 (8-bit SDR) or P010 (10-bit HDR10) AVHWFramesContext borrow pool */
    enc->hw_frames_ref = av_hwframe_ctx_alloc(enc->hw_device_ref);
    if (!enc->hw_frames_ref) {
        pl_set_err(err_buf, err_cap, "av_hwframe_ctx_alloc failed");
        pl_vaapi_enc_destroy(enc);
        return NULL;
    }
    AVHWFramesContext *frames_ctx = (AVHWFramesContext *)enc->hw_frames_ref->data;
    frames_ctx->format = AV_PIX_FMT_VAAPI;
    if (enc->chroma_444) {
#if LIBAVUTIL_VERSION_INT >= AV_VERSION_INT(57, 30, 100)
#ifdef AV_PIX_FMT_XV30
        frames_ctx->sw_format = enc->hdr10 ? AV_PIX_FMT_XV30 : AV_PIX_FMT_VUYX;
#else
        frames_ctx->sw_format = enc->hdr10 ? AV_PIX_FMT_P010 : AV_PIX_FMT_VUYX;
#endif
#else
        frames_ctx->sw_format = enc->hdr10 ? AV_PIX_FMT_P010 : AV_PIX_FMT_0RGB;
#endif
    } else {
        frames_ctx->sw_format = enc->hdr10 ? AV_PIX_FMT_P010 : AV_PIX_FMT_NV12;
    }
    frames_ctx->width = (int)cfg->width;
    frames_ctx->height = (int)cfg->height;
    frames_ctx->initial_pool_size = PL_VAAPI_POOL_SIZE;

    ret = av_hwframe_ctx_init(enc->hw_frames_ref);
    if (ret < 0) {
        pl_set_av_err(err_buf, err_cap, "av_hwframe_ctx_init", ret);
        pl_vaapi_enc_destroy(enc);
        return NULL;
    }

    /* 4. Open VA-API hardware encoder sharing the exact same VADisplay & AVHWFramesContext */
    const char *codec_name = pl_avcodec_name_for_codec(cfg->codec_id);
    const AVCodec *codec = avcodec_find_encoder_by_name(codec_name);
    if (!codec) {
        pl_set_err(err_buf, err_cap, "FFmpeg VA-API encoder '%s' not found", codec_name);
        pl_vaapi_enc_destroy(enc);
        return NULL;
    }

    enc->codec_ctx = avcodec_alloc_context3(codec);
    if (!enc->codec_ctx) {
        pl_set_err(err_buf, err_cap, "avcodec_alloc_context3 failed");
        pl_vaapi_enc_destroy(enc);
        return NULL;
    }

    int64_t bitrate_bps = (int64_t)cfg->bitrate_kbps * 1000LL;
    int64_t hrd_buf;
    if (cfg->codec_id == 3) {
        /* AV1 VA-API (notably AMD VCN 4.0) requires a full-second VBV HRD window at high
         * bitrates (100-150 Mbps) to prevent VCN firmware CBR overflow / amdgpu CS reset.
         * With max_b_frames=0 + async_depth=1 + LOW_DELAY, VBV size adds zero frame latency. */
        hrd_buf = bitrate_bps;
        if (hrd_buf < 4000000LL) {
            hrd_buf = 4000000LL;
        }
        if (hrd_buf > 200000000LL) {
            hrd_buf = 200000000LL;
        }
    } else {
        hrd_buf = (bitrate_bps / (int64_t)cfg->fps) * 4LL;
        if (hrd_buf < 262144LL) {
            hrd_buf = 262144LL;
        }
    }

    const char *rc_mode_str = (cfg->codec_id == 3) ? "VBR" : "CBR";
    for (int attempt = 0; attempt < 2; attempt++) {
        if (!enc->codec_ctx) {
            enc->codec_ctx = avcodec_alloc_context3(codec);
            if (!enc->codec_ctx) {
                pl_set_err(err_buf, err_cap, "avcodec_alloc_context3 failed");
                pl_vaapi_enc_destroy(enc);
                return NULL;
            }
        }
        enc->codec_ctx->width = (int)cfg->width;
        enc->codec_ctx->height = (int)cfg->height;
        enc->codec_ctx->time_base = (AVRational){1, 1000000};
        enc->codec_ctx->framerate = (AVRational){(int)cfg->fps, 1};
        enc->codec_ctx->pix_fmt = AV_PIX_FMT_VAAPI;
        enc->codec_ctx->hw_frames_ctx = av_buffer_ref(enc->hw_frames_ref);

        /* Ultra-low-latency streaming discipline: NO B-frames, LOW_DELAY, compact HRD, inline SPS/PPS */
        enc->codec_ctx->max_b_frames = 0;
        enc->codec_ctx->gop_size = (int)(cfg->fps * 5);
        enc->codec_ctx->bit_rate = bitrate_bps;
        enc->codec_ctx->rc_max_rate = bitrate_bps;
        enc->codec_ctx->rc_buffer_size = (int)hrd_buf;
        enc->codec_ctx->rc_initial_buffer_occupancy = (int)((hrd_buf * 3) / 4);
        enc->codec_ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
        /* Explicitly clear GLOBAL_HEADER so every IDR carries inline Annex-B SPS/PPS(/VPS). */
        enc->codec_ctx->flags &= ~AV_CODEC_FLAG_GLOBAL_HEADER;

        /* Explicit VUI color metadata matching VideoProc and Client WGSL Uniforms:
         * SDR = BT.709, HDR10 = BT.2020 + SMPTE2084 (PQ) */
        if (enc->hdr10) {
            enc->codec_ctx->color_primaries = AVCOL_PRI_BT2020;
            enc->codec_ctx->color_trc = AVCOL_TRC_SMPTE2084;
            enc->codec_ctx->colorspace = AVCOL_SPC_BT2020_NCL;
            if (cfg->codec_id == 2) {
                enc->codec_ctx->profile = AV_PROFILE_HEVC_MAIN_10;
            }
        } else {
            enc->codec_ctx->color_primaries = AVCOL_PRI_BT709;
            enc->codec_ctx->color_trc = AVCOL_TRC_BT709;
            enc->codec_ctx->colorspace = AVCOL_SPC_BT709;
        }
        enc->codec_ctx->color_range = cfg->full_range ? AVCOL_RANGE_JPEG : AVCOL_RANGE_MPEG;

        (void)av_opt_set(enc->codec_ctx->priv_data, "async_depth", "1", 0);
        (void)av_opt_set(
            enc->codec_ctx->priv_data,
            "rc_mode",
            (attempt == 0) ? rc_mode_str : "auto",
            0
        );

        ret = avcodec_open2(enc->codec_ctx, codec, NULL);
        if (ret >= 0) {
            break;
        }
        /* Reallocate a clean AVCodecContext before fallback retry (avoid FFmpeg UB on failed open). */
        avcodec_free_context(&enc->codec_ctx);
    }
    if (ret < 0) {
        pl_set_av_err(err_buf, err_cap, "avcodec_open2(vaapi)", ret);
        pl_vaapi_enc_destroy(enc);
        return NULL;
    }

    enc->work_frame = av_frame_alloc();
    enc->out_pkt = av_packet_alloc();
    if (!enc->work_frame || !enc->out_pkt) {
        pl_set_err(err_buf, err_cap, "failed to allocate AVFrame/AVPacket");
        pl_vaapi_enc_destroy(enc);
        return NULL;
    }

    return enc;
}

const char *pl_vaapi_enc_render_node(const PlVaapiEncoder *enc) {
    return enc ? enc->render_node_path : "";
}

void pl_vaapi_enc_update_bitrate(PlVaapiEncoder *enc, uint32_t bitrate_kbps) {
    if (!enc || !enc->codec_ctx || bitrate_kbps == 0) {
        return;
    }
    int64_t bps = (int64_t)bitrate_kbps * 1000LL;
    int64_t hrd;
    if (enc->codec_ctx->codec_id == AV_CODEC_ID_AV1) {
        hrd = bps;
        if (hrd < 4000000LL) {
            hrd = 4000000LL;
        }
        if (hrd > 200000000LL) {
            hrd = 200000000LL;
        }
    } else {
        hrd = (bps / (int64_t)(enc->fps > 0 ? enc->fps : 60)) * 2LL;
        if (hrd < 131072LL) {
            hrd = 131072LL;
        }
    }
    enc->codec_ctx->bit_rate = bps;
    enc->codec_ctx->rc_max_rate = bps;
    enc->codec_ctx->rc_buffer_size = (int)hrd;
}

static int pl_submit_and_receive(
    PlVaapiEncoder *enc,
    AVFrame *frame,
    int64_t pts_us,
    int force_idr,
    const uint8_t **out_data,
    size_t *out_len,
    int *out_is_idr,
    char *err_buf,
    size_t err_cap
) {
    frame->pts = pts_us;
    if (enc->hdr10) {
        frame->color_primaries = AVCOL_PRI_BT2020;
        frame->color_trc = AVCOL_TRC_SMPTE2084;
        frame->colorspace = AVCOL_SPC_BT2020_NCL;
    } else {
        frame->color_primaries = AVCOL_PRI_BT709;
        frame->color_trc = AVCOL_TRC_BT709;
        frame->colorspace = AVCOL_SPC_BT709;
    }
    frame->color_range = enc->full_range ? AVCOL_RANGE_JPEG : AVCOL_RANGE_MPEG;

    if (force_idr) {
        frame->pict_type = AV_PICTURE_TYPE_I;
        frame->flags |= AV_FRAME_FLAG_KEY;
    } else {
        frame->pict_type = AV_PICTURE_TYPE_NONE;
        frame->flags &= ~AV_FRAME_FLAG_KEY;
    }

    int ret = avcodec_send_frame(enc->codec_ctx, frame);
    if (ret < 0) {
        pl_set_av_err(err_buf, err_cap, "avcodec_send_frame", ret);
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
        pl_set_av_err(err_buf, err_cap, "avcodec_receive_packet", ret);
        return -1;
    }

    *out_data = enc->out_pkt->data;
    *out_len = (size_t)enc->out_pkt->size;
    *out_is_idr = (enc->out_pkt->flags & AV_PKT_FLAG_KEY) ? 1 : 0;
    return 1;
}

/* Zero-copy DMA-BUF -> VAEntrypointVideoProc -> borrowed AVHWFramesContext NV12 -> HW Encode.
 * Strictly borrows PipeWire's DMA-BUF fds (NEVER closes desc->fds[i]). */
int pl_vaapi_enc_encode_dmabuf(
    PlVaapiEncoder *enc,
    const PlDmaBufDesc *desc,
    int64_t pts_us,
    int force_idr,
    const uint8_t **out_data,
    size_t *out_len,
    int *out_is_idr,
    char *err_buf,
    size_t err_cap
) {
    if (!enc || !desc || desc->num_planes == 0 || desc->num_planes > 4) {
        pl_set_err(err_buf, err_cap, "invalid PlDmaBufDesc");
        return -1;
    }

    /* Step 1: Import PipeWire DMA-BUF via DRM_PRIME_2 (strictly borrowing fds, preserving modifier/pitch/offset) */
    VADRMPRIMESurfaceDescriptor prime;
    pl_fill_drm_prime2_desc(desc, &prime);

    VASurfaceAttrib attrs[2];
    memset(attrs, 0, sizeof(attrs));
    attrs[0].type = VASurfaceAttribMemoryType;
    attrs[0].flags = VA_SURFACE_ATTRIB_SETTABLE;
    attrs[0].value.type = VAGenericValueTypeInteger;
    attrs[0].value.value.i = VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2;
    attrs[1].type = VASurfaceAttribExternalBufferDescriptor;
    attrs[1].flags = VA_SURFACE_ATTRIB_SETTABLE;
    attrs[1].value.type = VAGenericValueTypePointer;
    attrs[1].value.value.p = &prime;

    VASurfaceID src_surf = VA_INVALID_SURFACE;
    VAStatus st = vaCreateSurfaces(
        enc->va_display,
        pl_va_rt_format_for_fourcc(desc->drm_fourcc),
        desc->width,
        desc->height,
        &src_surf,
        1,
        attrs,
        2
    );
    if (st != VA_STATUS_SUCCESS) {
        pl_set_err(
            err_buf,
            err_cap,
            "vaCreateSurfaces(DRM_PRIME_2, fourcc=0x%08x, mod=0x%llx): %s",
            desc->drm_fourcc,
            (unsigned long long)desc->modifier,
            vaErrorStr(st)
        );
        return -1;
    }

    /* Step 2: Borrow a free NV12 VASurfaceID from AVHWFramesContext pool (never overwrites in-flight refs) */
    av_frame_unref(enc->work_frame);
    int ret = av_hwframe_get_buffer(enc->hw_frames_ref, enc->work_frame, 0);
    if (ret < 0) {
        vaDestroySurfaces(enc->va_display, &src_surf, 1);
        pl_set_av_err(err_buf, err_cap, "av_hwframe_get_buffer", ret);
        return -1;
    }
    VASurfaceID dst_surf = (VASurfaceID)(uintptr_t)enc->work_frame->data[3];

    /* Step 3: GPU-only VAEntrypointVideoProc (CSC + scale into BT.709 NV12, NO vaSyncSurface stall!) */
    VARectangle src_rect = {0, 0, (uint16_t)desc->width, (uint16_t)desc->height};
    VARectangle dst_rect = {0, 0, (uint16_t)enc->width, (uint16_t)enc->height};

    VAProcPipelineParameterBuffer vpp_param;
    memset(&vpp_param, 0, sizeof(vpp_param));
    vpp_param.surface = src_surf;
    vpp_param.surface_region = &src_rect;
    vpp_param.output_region = &dst_rect;
    vpp_param.output_background_color = 0xFF000000;
    /* RGB sources use VAProcColorStandardNone (sRGB); YUV sources carry matching matrix. */
    vpp_param.surface_color_standard = pl_is_yuv_drm_format(desc->drm_fourcc)
        ? (enc->hdr10 ? VAProcColorStandardBT2020 : VAProcColorStandardBT709)
        : VAProcColorStandardNone;
    vpp_param.output_color_standard =
        enc->hdr10 ? VAProcColorStandardBT2020 : VAProcColorStandardBT709;
    vpp_param.input_color_properties.color_range = VA_SOURCE_RANGE_FULL;
    vpp_param.output_color_properties.color_range =
        enc->full_range ? VA_SOURCE_RANGE_FULL : VA_SOURCE_RANGE_REDUCED;
    vpp_param.filter_flags = VA_FILTER_SCALING_FAST;

    VABufferID vpp_buf = VA_INVALID_ID;
    st = vaCreateBuffer(
        enc->va_display,
        enc->vpp_context,
        VAProcPipelineParameterBufferType,
        sizeof(vpp_param),
        1,
        &vpp_param,
        &vpp_buf
    );
    if (st != VA_STATUS_SUCCESS) {
        av_frame_unref(enc->work_frame);
        vaDestroySurfaces(enc->va_display, &src_surf, 1);
        pl_set_err(err_buf, err_cap, "vaCreateBuffer(VideoProc): %s", vaErrorStr(st));
        return -1;
    }

    st = vaBeginPicture(enc->va_display, enc->vpp_context, dst_surf);
    if (st == VA_STATUS_SUCCESS) {
        st = vaRenderPicture(enc->va_display, enc->vpp_context, &vpp_buf, 1);
    }
    if (st == VA_STATUS_SUCCESS) {
        st = vaEndPicture(enc->va_display, enc->vpp_context);
    }
    vaDestroyBuffer(enc->va_display, vpp_buf);
    /* Safe to destroy wrapper VASurfaceID after vaEndPicture: driver retains BO ref until GPU completes. */
    vaDestroySurfaces(enc->va_display, &src_surf, 1);

    if (st != VA_STATUS_SUCCESS) {
        av_frame_unref(enc->work_frame);
        pl_set_err(err_buf, err_cap, "VideoProc render failed: %s", vaErrorStr(st));
        return -1;
    }

    /* Step 4: Submit borrowed NV12 VASurfaceID directly into VA-API encoder (zero CPU copy) */
    return pl_submit_and_receive(
        enc,
        enc->work_frame,
        pts_us,
        force_idr,
        out_data,
        out_len,
        out_is_idr,
        err_buf,
        err_cap
    );
}

/* Constant Frame Rate (CFR) idle repeat: re-submits the GPU-resident VA-API surface already in
 * `enc->work_frame` with a fresh timestamp (zero copy, zero PipeWire buffer retention). */
int pl_vaapi_enc_repeat_last_frame(
    PlVaapiEncoder *enc,
    int64_t pts_us,
    int force_idr,
    const uint8_t **out_data,
    size_t *out_len,
    int *out_is_idr,
    char *err_buf,
    size_t err_cap
) {
    if (!enc || !enc->work_frame || !enc->work_frame->buf[0]) {
        *out_data = NULL;
        *out_len = 0;
        *out_is_idr = 0;
        return 0;
    }
    return pl_submit_and_receive(
        enc,
        enc->work_frame,
        pts_us,
        force_idr,
        out_data,
        out_len,
        out_is_idr,
        err_buf,
        err_cap
    );
}

/* Hardware benchmark & headless CI helper: reuses a single pre-allocated BT.709 NV12 frame,
 * updates a fast moving motion bar, uploads into a borrowed AVHWFramesContext surface and runs
 * real GPU VA-API hardware encode. */
int pl_vaapi_enc_encode_test_frame(
    PlVaapiEncoder *enc,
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
        pl_set_err(err_buf, err_cap, "null encoder");
        return -1;
    }

    if (!enc->test_sw_frame) {
        AVFrame *sw = av_frame_alloc();
        if (!sw) {
            pl_set_err(err_buf, err_cap, "av_frame_alloc failed");
            return -1;
        }
        sw->format = enc->hdr10 ? AV_PIX_FMT_P010 : AV_PIX_FMT_NV12;
        sw->width = (int)enc->width;
        sw->height = (int)enc->height;
        int ret = av_frame_get_buffer(sw, 32);
        if (ret < 0) {
            av_frame_free(&sw);
            pl_set_av_err(err_buf, err_cap, "av_frame_get_buffer(sw)", ret);
            return -1;
        }
        if (enc->hdr10) {
            /* 10-bit P010 (MSB-aligned in u16): Y = 128<<6 -> 0x2000, UV = 512<<6 -> 0x8000 */
            for (uint32_t y = 0; y < enc->height; y++) {
                uint16_t *row = (uint16_t *)(sw->data[0] + (size_t)y * (size_t)sw->linesize[0]);
                for (uint32_t x = 0; x < enc->width; x++) {
                    row[x] = 0x2000U;
                }
            }
            for (uint32_t y = 0; y < enc->height / 2; y++) {
                uint16_t *row = (uint16_t *)(sw->data[1] + (size_t)y * (size_t)sw->linesize[1]);
                for (uint32_t x = 0; x < enc->width; x++) {
                    row[x] = 0x8000U;
                }
            }
        } else {
            for (uint32_t y = 0; y < enc->height; y++) {
                memset(sw->data[0] + (size_t)y * (size_t)sw->linesize[0], 32, enc->width);
            }
            for (uint32_t y = 0; y < enc->height / 2; y++) {
                memset(sw->data[1] + (size_t)y * (size_t)sw->linesize[1], 128, enc->width);
            }
        }
        enc->test_sw_frame = sw;
    }

    /* Update only a fast moving latency marker bar in Y plane (<0.05ms CPU), safely clamped to width. */
    AVFrame *sw = enc->test_sw_frame;
    uint32_t bar_w = enc->width < 64 ? enc->width : 64;
    uint32_t span = enc->width > bar_w ? (enc->width - bar_w) : 1;
    uint32_t prev_x = enc->width > bar_w ? (((frame_index > 0 ? frame_index - 1 : 0) * 24) % span) : 0;
    uint32_t bar_x = enc->width > bar_w ? ((frame_index * 24) % span) : 0;
    uint32_t bar_h = enc->height < 96 ? enc->height : 96;
    if (enc->hdr10) {
        for (uint32_t y = 0; y < bar_h; y++) {
            uint16_t *row = (uint16_t *)(sw->data[0] + (size_t)y * (size_t)sw->linesize[0]);
            for (uint32_t k = 0; k < bar_w; k++) {
                row[prev_x + k] = 0x2000U;
                row[bar_x + k] = 0xD000U;
            }
        }
    } else {
        for (uint32_t y = 0; y < bar_h; y++) {
            uint8_t *row = sw->data[0] + (size_t)y * (size_t)sw->linesize[0];
            memset(row + prev_x, 32, bar_w);
            memset(row + bar_x, 224, bar_w);
        }
    }

    av_frame_unref(enc->work_frame);
    int ret = av_hwframe_get_buffer(enc->hw_frames_ref, enc->work_frame, 0);
    if (ret < 0) {
        pl_set_av_err(err_buf, err_cap, "av_hwframe_get_buffer", ret);
        return -1;
    }
    ret = av_hwframe_transfer_data(enc->work_frame, sw, 0);
    if (ret < 0) {
        pl_set_av_err(err_buf, err_cap, "av_hwframe_transfer_data", ret);
        return -1;
    }

    return pl_submit_and_receive(
        enc,
        enc->work_frame,
        pts_us,
        force_idr,
        out_data,
        out_len,
        out_is_idr,
        err_buf,
        err_cap
    );
}
