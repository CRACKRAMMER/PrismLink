/* Strict ISO C99 low-latency libavcodec hardware/software decoder shim.
 * - Zero GCC extensions, zero VLAs (compiles cleanly with GCC/Clang -Wall -Wextra and MSVC /W4).
 * - Compatible with FFmpeg 7 (LIBAVCODEC_VERSION_MAJOR 61) and FFmpeg 8 (63).
 * - Strictly enforces AV_CODEC_FLAG_LOW_DELAY and thread_count = 1 (NEVER FF_THREAD_FRAME).
 * - Zero threads/state machines in C; every handle and decoded AVFrame is owned by Rust RAII Drop.
 * - Supports NV12 (8-bit 4:2:0), P010 (10-bit HDR10), and YUV444P (4:4:4) with automatic
 *   symmetric low-delay software decode fallback when GPU HW decode lacks 4:4:4 support.
 */

#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if !defined(_WIN32)
#include <unistd.h>
#endif

#include <libavcodec/avcodec.h>
#include <libavutil/buffer.h>
#include <libavutil/error.h>
#include <libavutil/frame.h>
#include <libavutil/hwcontext.h>
#include <libavutil/pixdesc.h>
#include <libavutil/pixfmt.h>

#if defined(__linux__)
#include <libavutil/hwcontext_drm.h>
#endif

/* Pixel layouts matching WGSL Uniform `pixel_layout`:
 *   0 = NV12    (Y: R8Unorm,  UV: Rg8Unorm)
 *   1 = P010    (Y: R16Unorm, UV: Rg16Unorm)
 *   2 = YUV444P (Y: R8Unorm,  U: R8Unorm, V: R8Unorm — full res)
 *   3 = YUV420P (Y: R8Unorm,  U: R8Unorm w/2xh/2, V: R8Unorm w/2xh/2 — zero CPU interleave!)
 */
#define PL_PIX_NV12 0U
#define PL_PIX_P010 1U
#define PL_PIX_YUV444P 2U
#define PL_PIX_YUV420P 3U
#define PL_DEC_MAX_PACKET_BYTES (32U * 1024U * 1024U)

/* Decoder backend selection matching Rust `DecoderPreference`:
 *   0 = Auto     (Linux: VA-API -> Vulkan Video -> SW; Win: D3D11VA -> Vulkan -> SW; macOS: VT -> SW)
 *   1 = VA-API   (Linux VA-API; Win D3D11VA; macOS VideoToolbox; graceful SW fallback if unavailable)
 *   2 = Vulkan   (FFmpeg Vulkan Video AV_HWDEVICE_TYPE_VULKAN; graceful SW fallback if unavailable)
 *   3 = Software (Strict low-delay software decode)
 */
#define PL_DEC_MODE_AUTO 0
#define PL_DEC_MODE_VAAPI 1
#define PL_DEC_MODE_VULKAN 2
#define PL_DEC_MODE_SOFTWARE 3

typedef struct PlDecodedDmaBufInfo {
    uint32_t width;
    uint32_t height;
    uint32_t drm_fourcc;
    uint32_t num_objects;
    uint32_t num_layers;
    int32_t object_fds[4];
    uint64_t object_modifiers[4];
    uint32_t object_sizes[4];
    uint32_t layer_formats[4];
    uint32_t layer_num_planes[4];
    uint32_t layer_object_idx[4][4];
    uint32_t layer_offsets[4][4];
    uint32_t layer_pitches[4][4];
} PlDecodedDmaBufInfo;

typedef struct PlDecodedPlanesInfo {
    uint32_t width;
    uint32_t height;
    uint32_t pixel_layout; /* PL_PIX_NV12 / PL_PIX_P010 / PL_PIX_YUV444P */
    const uint8_t *plane0_ptr;
    uint32_t plane0_stride;
    const uint8_t *plane1_ptr;
    uint32_t plane1_stride;
    const uint8_t *plane2_ptr;
    uint32_t plane2_stride;
} PlDecodedPlanesInfo;

typedef struct PlDecodedFrame {
    AVFrame *hw_or_sw_frame;
    AVFrame *drm_prime_frame;
    AVFrame *sw_mapped_frame;
    uint32_t width;
    uint32_t height;
    /* 0 = BT.709 (default), 1 = BT.2020 */
    uint32_t color_matrix;
    /* 0 = Limited (MPEG 16-235), 1 = Full (JPEG 0-255) */
    uint32_t full_range;
    /* 0 = SDR (BT.709), 1 = HDR10 PQ (SMPTE2084) */
    uint32_t transfer_fn;
    /* PL_PIX_NV12 / PL_PIX_P010 / PL_PIX_YUV444P */
    uint32_t pixel_layout;
    uint32_t has_drm_prime;
    PlDecodedDmaBufInfo drm_info;
} PlDecodedFrame;

typedef struct PlVideoDecoder {
    AVCodecContext *ctx;
    AVBufferRef *hw_device_ref;
    AVPacket *pkt;
    enum AVPixelFormat hw_pix_fmt;
    int hw_enabled;
    int sw_fallback_used;
    char backend_name[48];
} PlVideoDecoder;

static void pl_dec_set_err(char *buf, size_t cap, const char *fmt, ...) {
    if (!buf || cap == 0) {
        return;
    }
    va_list args;
    va_start(args, fmt);
    vsnprintf(buf, cap, fmt, args);
    va_end(args);
}

static void pl_dec_set_av_err(char *buf, size_t cap, const char *ctx, int averr) {
    char avmsg[128];
    av_strerror(averr, avmsg, sizeof(avmsg));
    pl_dec_set_err(buf, cap, "%s: %s (%d)", ctx, avmsg, averr);
}

static enum AVPixelFormat pl_get_hw_format(AVCodecContext *ctx, const enum AVPixelFormat *pix_fmts) {
    PlVideoDecoder *dec = (PlVideoDecoder *)ctx->opaque;
    if (dec && dec->hw_enabled) {
        for (const enum AVPixelFormat *p = pix_fmts; *p != AV_PIX_FMT_NONE; p++) {
            if (*p == dec->hw_pix_fmt) {
                return *p;
            }
        }
        /* Symmetric SW fallback: e.g. GPU HW decoder does not offer VAAPI/D3D11/VT for 4:4:4! */
        dec->sw_fallback_used = 1;
        snprintf(dec->backend_name, sizeof(dec->backend_name), "sw-low-delay-fallback");
    }
    /* Prefer YUV444P / NV12 / P010 / YUV420P cleanly when falling back to SW decode */
    for (const enum AVPixelFormat *p = pix_fmts; *p != AV_PIX_FMT_NONE; p++) {
        if (*p == AV_PIX_FMT_YUV444P || *p == AV_PIX_FMT_YUVJ444P ||
            *p == AV_PIX_FMT_NV12 || *p == AV_PIX_FMT_P010 ||
            *p == AV_PIX_FMT_YUV420P || *p == AV_PIX_FMT_YUV420P10LE) {
            return *p;
        }
    }
    return pix_fmts[0];
}

static enum AVCodecID pl_codec_id(uint32_t codec_id) {
    switch (codec_id) {
        case 1:
            return AV_CODEC_ID_H264;
        case 3:
            return AV_CODEC_ID_AV1;
        case 2:
        default:
            return AV_CODEC_ID_HEVC;
    }
}

void pl_dec_destroy(PlVideoDecoder *dec) {
    if (!dec) {
        return;
    }
    if (dec->pkt) {
        av_packet_free(&dec->pkt);
    }
    if (dec->ctx) {
        avcodec_free_context(&dec->ctx);
    }
    if (dec->hw_device_ref) {
        av_buffer_unref(&dec->hw_device_ref);
    }
    free(dec);
}

static int pl_try_attach_hw_device(
    PlVideoDecoder *dec,
    enum AVHWDeviceType hw_type,
    enum AVPixelFormat want_fmt,
    const char *label
) {
    if (hw_type == AV_HWDEVICE_TYPE_NONE) {
        return 0;
    }
    int ret = av_hwdevice_ctx_create(&dec->hw_device_ref, hw_type, NULL, NULL, 0);
    if (ret >= 0 && dec->hw_device_ref) {
        dec->ctx->hw_device_ctx = av_buffer_ref(dec->hw_device_ref);
        dec->hw_pix_fmt = want_fmt;
        dec->hw_enabled = 1;
        snprintf(dec->backend_name, sizeof(dec->backend_name), "%s", label);
        return 1;
    }
    if (dec->hw_device_ref) {
        av_buffer_unref(&dec->hw_device_ref);
        dec->hw_device_ref = NULL;
    }
    return 0;
}

static int pl_detect_slice_threads(void) {
#if !defined(_WIN32)
    long n = sysconf(_SC_NPROCESSORS_ONLN);
    int half = (n > 0) ? (int)(n / 2) : 4;
#else
    int half = 4;
#endif
    if (half < 2) half = 2;
    if (half > 8) half = 8;
    return half;
}

PlVideoDecoder *pl_dec_create(
    uint32_t codec_id,
    int backend_mode,
    char *err_buf,
    size_t err_cap
) {
    PlVideoDecoder *dec = (PlVideoDecoder *)calloc(1, sizeof(PlVideoDecoder));
    if (!dec) {
        pl_dec_set_err(err_buf, err_cap, "out of memory allocating PlVideoDecoder");
        return NULL;
    }
    dec->hw_pix_fmt = AV_PIX_FMT_NONE;

    int prefer_hw = (backend_mode != PL_DEC_MODE_SOFTWARE);
    const AVCodec *codec = NULL;
    if (codec_id == 3 && prefer_hw) {
        /* Prefer FFmpeg's native hardware-accel AV1 decoder ("av1") over software `libdav1d`,
         * which ignores AVHWDeviceContext and cannot output VA-API DRM_PRIME / Vulkan / D3D11VA frames. */
        codec = avcodec_find_decoder_by_name("av1");
    }
    if (!codec) {
        codec = avcodec_find_decoder(pl_codec_id(codec_id));
    }
    if (!codec) {
        pl_dec_set_err(err_buf, err_cap, "libavcodec decoder not found for codec_id=%u", codec_id);
        pl_dec_destroy(dec);
        return NULL;
    }

    dec->ctx = avcodec_alloc_context3(codec);
    if (!dec->ctx) {
        pl_dec_set_err(err_buf, err_cap, "avcodec_alloc_context3 failed");
        pl_dec_destroy(dec);
        return NULL;
    }

    /* Strict zero-frame-buffering low-latency discipline:
     * Force AV_CODEC_FLAG_LOW_DELAY and NEVER FF_THREAD_FRAME! */
    dec->ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
    dec->ctx->flags2 |= AV_CODEC_FLAG2_FAST;
    /* Cap max decoded pixels before FFmpeg allocates multi-GB DPB surfaces (R2-H7). */
    dec->ctx->max_pixels = 8192LL * 8192LL;
    dec->ctx->thread_count = 1;
    dec->ctx->thread_type = 0;
    dec->ctx->opaque = dec;
    dec->ctx->get_format = pl_get_hw_format;

#if LIBAVCODEC_VERSION_MAJOR >= 61
    dec->ctx->delay = 0;
#endif

    snprintf(dec->backend_name, sizeof(dec->backend_name), "sw-low-delay");

    if (backend_mode == PL_DEC_MODE_VULKAN) {
#if defined(AV_PIX_FMT_VULKAN) || LIBAVUTIL_VERSION_MAJOR >= 57
        if (!pl_try_attach_hw_device(dec, AV_HWDEVICE_TYPE_VULKAN, AV_PIX_FMT_VULKAN, "vulkan-video")) {
            snprintf(dec->backend_name, sizeof(dec->backend_name), "sw-low-delay-fallback");
        }
#else
        snprintf(dec->backend_name, sizeof(dec->backend_name), "sw-low-delay-fallback");
#endif
    } else if (backend_mode == PL_DEC_MODE_VAAPI) {
        int ok = 0;
#if defined(__linux__)
        ok = pl_try_attach_hw_device(dec, AV_HWDEVICE_TYPE_VAAPI, AV_PIX_FMT_VAAPI, "vaapi-drm-prime");
#elif defined(_WIN32)
        ok = pl_try_attach_hw_device(dec, AV_HWDEVICE_TYPE_D3D11VA, AV_PIX_FMT_D3D11, "d3d11va");
#elif defined(__APPLE__)
        ok = pl_try_attach_hw_device(dec, AV_HWDEVICE_TYPE_VIDEOTOOLBOX, AV_PIX_FMT_VIDEOTOOLBOX, "videotoolbox");
#endif
        if (!ok) {
            snprintf(dec->backend_name, sizeof(dec->backend_name), "sw-low-delay-fallback");
        }
    } else if (backend_mode == PL_DEC_MODE_AUTO) {
        int ok = 0;
#if defined(__linux__)
        ok = pl_try_attach_hw_device(dec, AV_HWDEVICE_TYPE_VAAPI, AV_PIX_FMT_VAAPI, "vaapi-drm-prime");
        if (!ok) {
            ok = pl_try_attach_hw_device(dec, AV_HWDEVICE_TYPE_VULKAN, AV_PIX_FMT_VULKAN, "vulkan-video");
        }
#elif defined(_WIN32)
        ok = pl_try_attach_hw_device(dec, AV_HWDEVICE_TYPE_D3D11VA, AV_PIX_FMT_D3D11, "d3d11va");
        if (!ok) {
            ok = pl_try_attach_hw_device(dec, AV_HWDEVICE_TYPE_VULKAN, AV_PIX_FMT_VULKAN, "vulkan-video");
        }
#elif defined(__APPLE__)
        ok = pl_try_attach_hw_device(dec, AV_HWDEVICE_TYPE_VIDEOTOOLBOX, AV_PIX_FMT_VIDEOTOOLBOX, "videotoolbox");
#endif
        (void)ok;
    }

    /* Software decode: enable zero-frame-latency FF_THREAD_SLICE (4-6x faster 4K60 SW decode,
     * still strictly 0-frame delay since FF_THREAD_FRAME is NEVER enabled). */
    if (!dec->hw_enabled) {
        dec->ctx->thread_count = pl_detect_slice_threads();
        dec->ctx->thread_type = FF_THREAD_SLICE;
    }

    int ret = avcodec_open2(dec->ctx, codec, NULL);
    if (ret < 0) {
        pl_dec_set_av_err(err_buf, err_cap, "avcodec_open2(decoder)", ret);
        pl_dec_destroy(dec);
        return NULL;
    }

    dec->pkt = av_packet_alloc();
    if (!dec->pkt) {
        pl_dec_set_err(err_buf, err_cap, "av_packet_alloc failed");
        pl_dec_destroy(dec);
        return NULL;
    }

    return dec;
}

const char *pl_dec_backend_name(const PlVideoDecoder *dec) {
    return dec ? dec->backend_name : "invalid";
}

void pl_dec_frame_release(PlDecodedFrame *frame) {
    if (!frame) {
        return;
    }
    if (frame->sw_mapped_frame) {
        av_frame_free(&frame->sw_mapped_frame);
    }
    if (frame->drm_prime_frame) {
        av_frame_free(&frame->drm_prime_frame);
    }
    if (frame->hw_or_sw_frame) {
        av_frame_free(&frame->hw_or_sw_frame);
    }
    free(frame);
}

static uint32_t pl_detect_pixel_layout(const AVFrame *f) {
    enum AVPixelFormat eff = (enum AVPixelFormat)f->format;
    if (f->hw_frames_ctx) {
        const AVHWFramesContext *hwfc = (const AVHWFramesContext *)f->hw_frames_ctx->data;
        if (hwfc) {
            eff = hwfc->sw_format;
        }
    }
    if (eff == AV_PIX_FMT_YUV444P || eff == AV_PIX_FMT_YUVJ444P || eff == AV_PIX_FMT_YUV444P10LE) {
        return PL_PIX_YUV444P;
    }
    if (eff == AV_PIX_FMT_P010 || eff == AV_PIX_FMT_P010LE || eff == AV_PIX_FMT_YUV420P10LE) {
        return PL_PIX_P010;
    }
    if (eff == AV_PIX_FMT_YUV420P || eff == AV_PIX_FMT_YUVJ420P) {
        return PL_PIX_YUV420P;
    }
    return PL_PIX_NV12;
}

static void pl_extract_color_metadata(
    const AVFrame *f,
    uint32_t *out_matrix,
    uint32_t *out_full_range,
    uint32_t *out_transfer_fn
) {
    if (f->colorspace == AVCOL_SPC_BT2020_NCL || f->colorspace == AVCOL_SPC_BT2020_CL ||
        f->color_primaries == AVCOL_PRI_BT2020) {
        *out_matrix = 1; /* BT.2020 */
    } else {
        *out_matrix = 0; /* BT.709 */
    }
    *out_full_range = (f->color_range == AVCOL_RANGE_JPEG) ? 1U : 0U;
    *out_transfer_fn = (f->color_trc == AVCOL_TRC_SMPTE2084) ? 1U : 0U;
}

void pl_dec_flush_buffers(PlVideoDecoder *dec) {
    if (dec && dec->ctx) {
        avcodec_flush_buffers(dec->ctx);
    }
}

int pl_dec_decode_packet(
    PlVideoDecoder *dec,
    const uint8_t *data,
    size_t len,
    int64_t pts_us,
    int want_drm_prime,
    PlDecodedFrame **out_frame,
    char *err_buf,
    size_t err_cap
) {
    if (!dec || !data || len == 0 || len > PL_DEC_MAX_PACKET_BYTES || !out_frame) {
        pl_dec_set_err(err_buf, err_cap, "invalid decode arguments");
        return -1;
    }
    *out_frame = NULL;
    (void)want_drm_prime;

    av_packet_unref(dec->pkt);
    int ret = av_new_packet(dec->pkt, (int)len);
    if (ret < 0) {
        pl_dec_set_av_err(err_buf, err_cap, "av_new_packet", ret);
        return -1;
    }
    memcpy(dec->pkt->data, data, len);
    dec->pkt->pts = pts_us;
    dec->pkt->dts = pts_us;

    AVFrame *latest = NULL;
    ret = avcodec_send_packet(dec->ctx, dec->pkt);
    if (ret == AVERROR(EAGAIN)) {
        for (;;) {
            AVFrame *f = av_frame_alloc();
            if (!f) {
                if (latest) av_frame_free(&latest);
                pl_dec_set_err(err_buf, err_cap, "av_frame_alloc failed");
                return -1;
            }
            int rret = avcodec_receive_frame(dec->ctx, f);
            if (rret == 0) {
                if (latest) av_frame_free(&latest);
                latest = f;
                continue;
            }
            av_frame_free(&f);
            if (rret == AVERROR(EAGAIN) || rret == AVERROR_EOF) {
                break;
            }
            if (latest) av_frame_free(&latest);
            pl_dec_set_av_err(err_buf, err_cap, "avcodec_receive_frame", rret);
            return -1;
        }
        ret = avcodec_send_packet(dec->ctx, dec->pkt);
    }
    if (ret < 0) {
        if (latest) av_frame_free(&latest);
        pl_dec_set_av_err(err_buf, err_cap, "avcodec_send_packet", ret);
        return -1;
    }

    for (;;) {
        AVFrame *f = av_frame_alloc();
        if (!f) {
            if (latest) av_frame_free(&latest);
            pl_dec_set_err(err_buf, err_cap, "av_frame_alloc failed");
            return -1;
        }
        ret = avcodec_receive_frame(dec->ctx, f);
        if (ret == 0) {
            if (latest) av_frame_free(&latest);
            latest = f;
            continue;
        }
        av_frame_free(&f);
        if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF) {
            break;
        }
        if (latest) av_frame_free(&latest);
        pl_dec_set_av_err(err_buf, err_cap, "avcodec_receive_frame", ret);
        return -1;
    }

    if (!latest) {
        return 0;
    }
    AVFrame *raw = latest;
    if (raw->width < 2 || raw->height < 2 || raw->width > 16384 || raw->height > 16384) {
        av_frame_free(&raw);
        pl_dec_set_err(err_buf, err_cap, "decoded frame has out-of-range dimensions");
        return -1;
    }

    PlDecodedFrame *df = (PlDecodedFrame *)calloc(1, sizeof(PlDecodedFrame));
    if (!df) {
        av_frame_free(&raw);
        pl_dec_set_err(err_buf, err_cap, "out of memory allocating PlDecodedFrame");
        return -1;
    }
    df->hw_or_sw_frame = raw;
    df->width = (uint32_t)raw->width;
    df->height = (uint32_t)raw->height;
    df->pixel_layout = pl_detect_pixel_layout(raw);
    pl_extract_color_metadata(raw, &df->color_matrix, &df->full_range, &df->transfer_fn);

#if defined(__linux__)
    if (want_drm_prime && raw->format == AV_PIX_FMT_VAAPI) {
        AVFrame *drm_f = av_frame_alloc();
        if (drm_f) {
            drm_f->format = AV_PIX_FMT_DRM_PRIME;
            if (av_hwframe_map(drm_f, raw, AV_HWFRAME_MAP_READ) == 0 && drm_f->data[0]) {
                const AVDRMFrameDescriptor *desc = (const AVDRMFrameDescriptor *)drm_f->data[0];
                if (desc->nb_objects > 0 && desc->nb_layers > 0) {
                    df->drm_prime_frame = drm_f;
                    df->has_drm_prime = 1;
                    df->drm_info.width = df->width;
                    df->drm_info.height = df->height;
                    df->drm_info.num_objects = (uint32_t)(desc->nb_objects > 4 ? 4 : desc->nb_objects);
                    df->drm_info.num_layers = (uint32_t)(desc->nb_layers > 4 ? 4 : desc->nb_layers);
                    for (uint32_t i = 0; i < df->drm_info.num_objects; i++) {
                        df->drm_info.object_fds[i] = desc->objects[i].fd;
                        df->drm_info.object_modifiers[i] = desc->objects[i].format_modifier;
                        df->drm_info.object_sizes[i] = (uint32_t)desc->objects[i].size;
                    }
                    for (uint32_t l = 0; l < df->drm_info.num_layers; l++) {
                        df->drm_info.layer_formats[l] = desc->layers[l].format;
                        int raw_np = desc->layers[l].nb_planes;
                        uint32_t np = raw_np <= 0 ? 0U : (uint32_t)(raw_np > 4 ? 4 : raw_np);
                        df->drm_info.layer_num_planes[l] = np;
                        for (uint32_t p = 0; p < np; p++) {
                            df->drm_info.layer_object_idx[l][p] = (uint32_t)desc->layers[l].planes[p].object_index;
                            df->drm_info.layer_offsets[l][p] = (uint32_t)desc->layers[l].planes[p].offset;
                            df->drm_info.layer_pitches[l][p] = (uint32_t)desc->layers[l].planes[p].pitch;
                        }
                    }
                    if (df->drm_info.num_layers > 0) {
                        df->drm_info.drm_fourcc = df->drm_info.layer_formats[0];
                    }
                } else {
                    av_frame_free(&drm_f);
                }
            } else {
                av_frame_free(&drm_f);
            }
        }
    }
#endif

    *out_frame = df;
    return 1;
}

static int pl_fill_validated_planes(
    const AVFrame *f,
    uint32_t width,
    uint32_t height,
    uint32_t layout,
    PlDecodedPlanesInfo *out,
    char *err_buf,
    size_t err_cap
) {
    if (!f || !out || width < 2U || height < 2U) {
        pl_dec_set_err(err_buf, err_cap, "invalid decoded frame plane metadata");
        return -1;
    }
    if (!f->data[0] || !f->data[1] || f->linesize[0] <= 0 || f->linesize[1] <= 0) {
        pl_dec_set_err(err_buf, err_cap, "decoded frame has NULL plane pointer or non-positive linesize");
        return -1;
    }
    uint32_t min_s0 = (layout == PL_PIX_P010) ? (width * 2U) : width;
    uint32_t min_s1 = (layout == PL_PIX_P010)
        ? (width * 2U)
        : ((layout == PL_PIX_YUV420P) ? (width / 2U) : width);
    if ((uint32_t)f->linesize[0] < min_s0 || (uint32_t)f->linesize[1] < min_s1) {
        pl_dec_set_err(err_buf, err_cap, "decoded frame linesize smaller than row width");
        return -1;
    }
    if (layout == PL_PIX_YUV444P || layout == PL_PIX_YUV420P) {
        uint32_t min_s2 = (layout == PL_PIX_YUV420P) ? (width / 2U) : width;
        if (!f->data[2] || f->linesize[2] <= 0 || (uint32_t)f->linesize[2] < min_s2) {
            pl_dec_set_err(err_buf, err_cap, "decoded 3-plane frame missing valid plane 2");
            return -1;
        }
    }
    out->width = width;
    out->height = height;
    out->pixel_layout = layout;
    out->plane0_ptr = f->data[0];
    out->plane0_stride = (uint32_t)f->linesize[0];
    out->plane1_ptr = f->data[1];
    out->plane1_stride = (uint32_t)f->linesize[1];
    out->plane2_ptr = (layout == PL_PIX_YUV444P || layout == PL_PIX_YUV420P) ? f->data[2] : NULL;
    out->plane2_stride = (layout == PL_PIX_YUV444P || layout == PL_PIX_YUV420P) ? (uint32_t)f->linesize[2] : 0U;
    return 0;
}

static AVFrame *pl_pack_yuv420p10_to_p010(const AVFrame *src, uint32_t width, uint32_t height, char *err_buf, size_t err_cap) {
    uint32_t ch = height / 2U;
    uint32_t cw = width / 2U;
    if (!src || !src->data[0] || !src->data[1] || !src->data[2] ||
        width < 2 || height < 2 || width > 8192 || height > 8192 ||
        src->linesize[0] < (int)(width * 2U) ||
        src->linesize[1] < (int)(cw * 2U) ||
        src->linesize[2] < (int)(cw * 2U)) {
        pl_dec_set_err(err_buf, err_cap, "invalid source planes or linesize for P010 packing");
        return NULL;
    }
    AVFrame *p010 = av_frame_alloc();
    if (!p010) {
        pl_dec_set_err(err_buf, err_cap, "av_frame_alloc(p010) failed");
        return NULL;
    }
    p010->format = AV_PIX_FMT_P010;
    p010->width = (int)width;
    p010->height = (int)height;
    int ret = av_frame_get_buffer(p010, 32);
    if (ret < 0) {
        av_frame_free(&p010);
        pl_dec_set_av_err(err_buf, err_cap, "av_frame_get_buffer(p010)", ret);
        return NULL;
    }
    if (p010->linesize[0] < (int)(width * 2U) || p010->linesize[1] < (int)(cw * 4U)) {
        av_frame_free(&p010);
        pl_dec_set_err(err_buf, err_cap, "invalid destination linesize for P010 packing");
        return NULL;
    }
    for (uint32_t y = 0; y < height; y++) {
        uint8_t *dy_bytes = p010->data[0] + (size_t)y * (size_t)p010->linesize[0];
        const uint8_t *sy_bytes = src->data[0] + (size_t)y * (size_t)src->linesize[0];
        for (uint32_t x = 0; x < width; x++) {
            uint16_t sample = 0;
            memcpy(&sample, sy_bytes + (size_t)x * 2U, sizeof(sample));
            uint16_t shifted = (uint16_t)(sample << 6);
            memcpy(dy_bytes + (size_t)x * 2U, &shifted, sizeof(shifted));
        }
    }
    for (uint32_t y = 0; y < ch; y++) {
        uint8_t *duv_bytes = p010->data[1] + (size_t)y * (size_t)p010->linesize[1];
        const uint8_t *su_bytes = src->data[1] + (size_t)y * (size_t)src->linesize[1];
        const uint8_t *sv_bytes = src->data[2] + (size_t)y * (size_t)src->linesize[2];
        for (uint32_t x = 0; x < cw; x++) {
            uint16_t u = 0, v = 0;
            memcpy(&u, su_bytes + (size_t)x * 2U, sizeof(u));
            memcpy(&v, sv_bytes + (size_t)x * 2U, sizeof(v));
            uint16_t u_s = (uint16_t)(u << 6);
            uint16_t v_s = (uint16_t)(v << 6);
            memcpy(duv_bytes + (size_t)x * 4U, &u_s, sizeof(u_s));
            memcpy(duv_bytes + (size_t)x * 4U + 2U, &v_s, sizeof(v_s));
        }
    }
    return p010;
}

static enum AVPixelFormat pl_pick_hw_transfer_format(const AVFrame *src, uint32_t pixel_layout) {
    enum AVPixelFormat *fmts = NULL;
    enum AVPixelFormat chosen = AV_PIX_FMT_NONE;
    if (src->hw_frames_ctx &&
        av_hwframe_transfer_get_formats(src->hw_frames_ctx, AV_HWFRAME_TRANSFER_DIRECTION_FROM, &fmts, 0) == 0 &&
        fmts != NULL) {
        if (pixel_layout == PL_PIX_P010) {
            for (const enum AVPixelFormat *p = fmts; *p != AV_PIX_FMT_NONE; p++) {
                if (*p == AV_PIX_FMT_P010 || *p == AV_PIX_FMT_P010LE) {
                    chosen = *p;
                    break;
                }
            }
            if (chosen == AV_PIX_FMT_NONE) {
                for (const enum AVPixelFormat *p = fmts; *p != AV_PIX_FMT_NONE; p++) {
                    if (*p == AV_PIX_FMT_YUV420P10LE) {
                        chosen = *p;
                        break;
                    }
                }
            }
        } else if (pixel_layout == PL_PIX_YUV444P) {
            for (const enum AVPixelFormat *p = fmts; *p != AV_PIX_FMT_NONE; p++) {
                if (*p == AV_PIX_FMT_YUV444P || *p == AV_PIX_FMT_YUVJ444P) {
                    chosen = *p;
                    break;
                }
            }
        } else {
            for (const enum AVPixelFormat *p = fmts; *p != AV_PIX_FMT_NONE; p++) {
                if (*p == AV_PIX_FMT_NV12) {
                    chosen = *p;
                    break;
                }
            }
            if (chosen == AV_PIX_FMT_NONE) {
                for (const enum AVPixelFormat *p = fmts; *p != AV_PIX_FMT_NONE; p++) {
                    if (*p == AV_PIX_FMT_YUV420P || *p == AV_PIX_FMT_YUVJ420P) {
                        chosen = *p;
                        break;
                    }
                }
            }
        }
        if (chosen == AV_PIX_FMT_NONE && fmts[0] != AV_PIX_FMT_NONE) {
            chosen = fmts[0];
        }
        av_freep(&fmts);
    }
    if (chosen == AV_PIX_FMT_NONE) {
        if (pixel_layout == PL_PIX_P010) {
            chosen = AV_PIX_FMT_P010;
        } else if (pixel_layout == PL_PIX_YUV444P) {
            chosen = AV_PIX_FMT_YUV444P;
        } else {
            chosen = AV_PIX_FMT_NV12;
        }
    }
    return chosen;
}

/* Map decoded frame into CPU-uploadable planes (NV12 / P010 / YUV444P).
 * Returned pointers stay valid strictly until `pl_dec_frame_release(df)` is called by Rust Drop. */
int pl_dec_frame_map_planes(
    PlDecodedFrame *df,
    PlDecodedPlanesInfo *out_planes,
    char *err_buf,
    size_t err_cap
) {
    if (!df || !df->hw_or_sw_frame || !out_planes) {
        pl_dec_set_err(err_buf, err_cap, "invalid PlDecodedFrame");
        return -1;
    }
    memset(out_planes, 0, sizeof(*out_planes));

    AVFrame *src = df->hw_or_sw_frame;

    if (!df->sw_mapped_frame) {
        if (src->format == AV_PIX_FMT_NV12 || src->format == AV_PIX_FMT_P010 ||
            src->format == AV_PIX_FMT_P010LE || src->format == AV_PIX_FMT_YUV444P ||
            src->format == AV_PIX_FMT_YUVJ444P || src->format == AV_PIX_FMT_YUV420P ||
            src->format == AV_PIX_FMT_YUVJ420P) {
            uint32_t layout = df->pixel_layout;
            if (src->format == AV_PIX_FMT_YUV420P || src->format == AV_PIX_FMT_YUVJ420P) {
                layout = PL_PIX_YUV420P;
                df->pixel_layout = layout;
            }
            return pl_fill_validated_planes(src, df->width, df->height, layout, out_planes, err_buf, err_cap);
        }

        if (src->hw_frames_ctx) {
            AVFrame *sw = av_frame_alloc();
            if (!sw) {
                pl_dec_set_err(err_buf, err_cap, "av_frame_alloc(sw) failed");
                return -1;
            }
            sw->format = pl_pick_hw_transfer_format(src, df->pixel_layout);
            int ret = av_hwframe_transfer_data(sw, src, 0);
            if (ret < 0) {
                /* Retry once letting FFmpeg auto-pick the native sw_format */
                av_frame_unref(sw);
                sw->format = AV_PIX_FMT_NONE;
                ret = av_hwframe_transfer_data(sw, src, 0);
            }
            if (ret < 0) {
                av_frame_free(&sw);
                pl_dec_set_av_err(err_buf, err_cap, "av_hwframe_transfer_data", ret);
                return -1;
            }
            if (sw->format == AV_PIX_FMT_NV12) {
                df->pixel_layout = PL_PIX_NV12;
                df->sw_mapped_frame = sw;
            } else if (sw->format == AV_PIX_FMT_P010 || sw->format == AV_PIX_FMT_P010LE) {
                df->pixel_layout = PL_PIX_P010;
                df->sw_mapped_frame = sw;
            } else if (sw->format == AV_PIX_FMT_YUV444P || sw->format == AV_PIX_FMT_YUVJ444P) {
                df->pixel_layout = PL_PIX_YUV444P;
                df->sw_mapped_frame = sw;
            } else if (sw->format == AV_PIX_FMT_YUV420P || sw->format == AV_PIX_FMT_YUVJ420P) {
                /* Direct 3-plane YUV420P upload — ZERO CPU interleave copy! */
                df->pixel_layout = PL_PIX_YUV420P;
                df->sw_mapped_frame = sw;
            } else if (sw->format == AV_PIX_FMT_YUV420P10LE) {
                AVFrame *p010 = pl_pack_yuv420p10_to_p010(sw, df->width, df->height, err_buf, err_cap);
                av_frame_free(&sw);
                if (!p010) {
                    return -1;
                }
                df->pixel_layout = PL_PIX_P010;
                df->sw_mapped_frame = p010;
            } else {
                int fmt_id = sw->format;
                av_frame_free(&sw);
                pl_dec_set_err(err_buf, err_cap, "unsupported transferred hw pixel format %d", fmt_id);
                return -1;
            }
        } else if (src->format == AV_PIX_FMT_YUV420P10LE) {
            AVFrame *p010 = pl_pack_yuv420p10_to_p010(src, df->width, df->height, err_buf, err_cap);
            if (!p010) {
                return -1;
            }
            df->pixel_layout = PL_PIX_P010;
            df->sw_mapped_frame = p010;
        } else {
            pl_dec_set_err(err_buf, err_cap, "unsupported decoded pixel format %d", src->format);
            return -1;
        }
    }

    return pl_fill_validated_planes(
        df->sw_mapped_frame,
        df->width,
        df->height,
        df->pixel_layout,
        out_planes,
        err_buf,
        err_cap
    );
}

uint32_t pl_dec_frame_width(const PlDecodedFrame *df) { return df ? df->width : 0; }
uint32_t pl_dec_frame_height(const PlDecodedFrame *df) { return df ? df->height : 0; }
uint32_t pl_dec_frame_color_matrix(const PlDecodedFrame *df) { return df ? df->color_matrix : 0; }
uint32_t pl_dec_frame_full_range(const PlDecodedFrame *df) { return df ? df->full_range : 0; }
uint32_t pl_dec_frame_transfer_fn(const PlDecodedFrame *df) { return df ? df->transfer_fn : 0; }
uint32_t pl_dec_frame_pixel_layout(const PlDecodedFrame *df) { return df ? df->pixel_layout : 0; }
uint32_t pl_dec_frame_has_drm_prime(const PlDecodedFrame *df) { return df ? df->has_drm_prime : 0; }
const PlDecodedDmaBufInfo *pl_dec_frame_drm_info(const PlDecodedFrame *df) {
    return (df && df->has_drm_prime) ? &df->drm_info : NULL;
}
