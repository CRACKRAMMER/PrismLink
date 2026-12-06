/*
 * Zero-reencode libavformat Matroska (.mkv) / MP4 (.mp4) muxer shim for PrismLink Desktop Client.
 * Writes already-encoded H.264 / HEVC / AV1 video packets (starting at the first IDR keyframe)
 * plus optional Opus audio packets straight to disk with zero CPU re-encoding overhead.
 */

#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/channel_layout.h>
#include <libavutil/mathematics.h>
#include <libavutil/mem.h>
#include <libavutil/opt.h>

typedef struct {
    AVFormatContext *fmt_ctx;
    AVStream *video_st;
    AVStream *audio_st;
    int header_written;
    int header_failed;
    int has_base_ts;
    int64_t base_ts_us;
    int64_t last_video_pts;
    int64_t last_audio_pts;
    uint64_t bytes_written;
} PrismRecorderCtx;

/* codec_id: 0 = H264, 1 = HEVC, 2 = AV1 */
void *prismlink_rec_open(
    const char *path,
    int video_codec_id,
    int width,
    int height,
    int fps,
    int audio_channels
) {
    if (!path || width <= 0 || height <= 0) {
        return NULL;
    }

    PrismRecorderCtx *ctx = (PrismRecorderCtx *)calloc(1, sizeof(PrismRecorderCtx));
    if (!ctx) {
        return NULL;
    }

    if (avformat_alloc_output_context2(&ctx->fmt_ctx, NULL, NULL, path) < 0 || !ctx->fmt_ctx) {
        free(ctx);
        return NULL;
    }

    enum AVCodecID av_vid_id = AV_CODEC_ID_H264;
    if (video_codec_id == 1) {
        av_vid_id = AV_CODEC_ID_HEVC;
    } else if (video_codec_id == 2) {
        av_vid_id = AV_CODEC_ID_AV1;
    }

    ctx->video_st = avformat_new_stream(ctx->fmt_ctx, NULL);
    if (!ctx->video_st) {
        avformat_free_context(ctx->fmt_ctx);
        free(ctx);
        return NULL;
    }
    ctx->video_st->id = 0;
    ctx->video_st->time_base = (AVRational){1, 90000};
    ctx->video_st->avg_frame_rate = (AVRational){fps > 0 ? fps : 60, 1};
    ctx->video_st->codecpar->codec_type = AVMEDIA_TYPE_VIDEO;
    ctx->video_st->codecpar->codec_id = av_vid_id;
    ctx->video_st->codecpar->width = width;
    ctx->video_st->codecpar->height = height;

    if (audio_channels > 0 && audio_channels <= 255) {
        ctx->audio_st = avformat_new_stream(ctx->fmt_ctx, NULL);
        if (ctx->audio_st) {
            ctx->audio_st->id = 1;
            ctx->audio_st->time_base = (AVRational){1, 48000};
            ctx->audio_st->codecpar->codec_type = AVMEDIA_TYPE_AUDIO;
            ctx->audio_st->codecpar->codec_id = AV_CODEC_ID_OPUS;
            ctx->audio_st->codecpar->sample_rate = 48000;
            av_channel_layout_default(&ctx->audio_st->codecpar->ch_layout, audio_channels);
            /* RFC 7845 OpusHead: 19 bytes for <=2ch (family 0), 21 + N bytes for >2ch (family 1) */
            size_t extra_len = (audio_channels > 2) ? (size_t)(21 + audio_channels) : 19u;
            uint8_t *extra = (uint8_t *)av_mallocz(extra_len + AV_INPUT_BUFFER_PADDING_SIZE);
            if (extra) {
                memcpy(extra, "OpusHead", 8);
                extra[8] = 1; /* version */
                extra[9] = (uint8_t)audio_channels;
                extra[10] = 0x38; /* pre-skip 312 samples LE */
                extra[11] = 0x01;
                extra[12] = 0x80; /* 48000 Hz LE */
                extra[13] = 0xBB;
                extra[14] = 0x00;
                extra[15] = 0x00;
                extra[16] = 0x00; /* output gain */
                extra[17] = 0x00;
                if (audio_channels <= 2) {
                    extra[18] = 0; /* channel mapping family 0 */
                } else {
                    extra[18] = 1; /* Vorbis/surround mapping family 1 */
                    if (audio_channels == 6) {
                        static const uint8_t map_51[6] = {0, 4, 1, 2, 3, 5};
                        extra[19] = 4; /* stream_count */
                        extra[20] = 2; /* coupled_count */
                        memcpy(extra + 21, map_51, 6);
                    } else if (audio_channels == 8) {
                        static const uint8_t map_71[8] = {0, 6, 1, 2, 3, 4, 5, 7};
                        extra[19] = 5; /* stream_count */
                        extra[20] = 3; /* coupled_count */
                        memcpy(extra + 21, map_71, 8);
                    } else {
                        extra[19] = (uint8_t)audio_channels;
                        extra[20] = 0;
                        for (int ch = 0; ch < audio_channels; ch++) {
                            extra[21 + ch] = (uint8_t)ch;
                        }
                    }
                }
                ctx->audio_st->codecpar->extradata = extra;
                ctx->audio_st->codecpar->extradata_size = (int)extra_len;
            }
        }
    }

    if (!(ctx->fmt_ctx->oformat->flags & AVFMT_NOFILE)) {
        if (avio_open(&ctx->fmt_ctx->pb, path, AVIO_FLAG_WRITE) < 0) {
            avformat_free_context(ctx->fmt_ctx);
            free(ctx);
            return NULL;
        }
    }

    ctx->last_video_pts = -1;
    ctx->last_audio_pts = -1;
    return ctx;
}

/*
 * Extract leading Annex-B parameter-set NAL units (H.264 SPS=7/PPS=8, HEVC VPS=32/SPS=33/PPS=34)
 * from the first IDR packet so Matroska/MP4 muxers can synthesize avcC/hvcC cleanly.
 */
static void extract_annexb_extradata(
    AVCodecParameters *par,
    const uint8_t *data,
    size_t len
) {
    if (!par || par->extradata || !data || len < 5) {
        return;
    }
    if (par->codec_id != AV_CODEC_ID_H264 && par->codec_id != AV_CODEC_ID_HEVC) {
        return;
    }
    uint8_t *buf = (uint8_t *)av_mallocz(len + AV_INPUT_BUFFER_PADDING_SIZE);
    if (!buf) {
        return;
    }
    size_t out_len = 0;
    size_t i = 0;
    while (i + 3 < len) {
        size_t sc_len = 0;
        if (data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1) {
            sc_len = 3;
        } else if (data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 0 && data[i + 3] == 1) {
            sc_len = 4;
        } else {
            i++;
            continue;
        }
        size_t nal_start = i + sc_len;
        if (nal_start >= len) {
            break;
        }
        size_t next = nal_start;
        while (next + 3 < len) {
            if (data[next] == 0 && data[next + 1] == 0 &&
                (data[next + 2] == 1 || (data[next + 2] == 0 && data[next + 3] == 1))) {
                break;
            }
            next++;
        }
        if (next + 3 >= len) {
            next = len;
        }
        int is_param_set = 0;
        if (par->codec_id == AV_CODEC_ID_H264) {
            uint8_t nt = data[nal_start] & 0x1F;
            is_param_set = (nt == 7 || nt == 8);
        } else if (par->codec_id == AV_CODEC_ID_HEVC) {
            uint8_t nt = (data[nal_start] >> 1) & 0x3F;
            is_param_set = (nt == 32 || nt == 33 || nt == 34);
        }
        if (is_param_set) {
            size_t unit_len = next - i;
            memcpy(buf + out_len, data + i, unit_len);
            out_len += unit_len;
        }
        i = next;
    }
    if (out_len > 0) {
        uint8_t *shrunk = (uint8_t *)av_mallocz(out_len + AV_INPUT_BUFFER_PADDING_SIZE);
        if (shrunk) {
            memcpy(shrunk, buf, out_len);
            av_free(buf);
            par->extradata = shrunk;
        } else {
            par->extradata = buf;
        }
        par->extradata_size = (int)out_len;
    } else {
        av_free(buf);
    }
}

int prismlink_rec_write_video(
    void *opaque,
    const uint8_t *data,
    size_t len,
    uint64_t pts_us,
    int is_idr
) {
    PrismRecorderCtx *ctx = (PrismRecorderCtx *)opaque;
    if (!ctx || !ctx->fmt_ctx || !ctx->video_st || ctx->header_failed || !data || len == 0) {
        return -1;
    }

    if (!ctx->header_written) {
        /* Wait for the first IDR keyframe before writing container header so playback starts cleanly */
        if (!is_idr) {
            return 0;
        }
        extract_annexb_extradata(ctx->video_st->codecpar, data, len);
        AVDictionary *opts = NULL;
        av_dict_set(&opts, "movflags", "+frag_keyframe+empty_moov", 0);
        int rc = avformat_write_header(ctx->fmt_ctx, &opts);
        av_dict_free(&opts);
        if (rc < 0) {
            ctx->header_failed = 1;
            return rc;
        }
        ctx->header_written = 1;
        ctx->has_base_ts = 1;
        ctx->base_ts_us = (int64_t)pts_us;
    }

    AVPacket *pkt = av_packet_alloc();
    if (!pkt) {
        return -12;
    }
    if (av_new_packet(pkt, (int)len) < 0) {
        av_packet_free(&pkt);
        return -12;
    }
    memcpy(pkt->data, data, len);
    pkt->stream_index = ctx->video_st->index;
    if (is_idr) {
        pkt->flags |= AV_PKT_FLAG_KEY;
    }

    int64_t rel_us = (int64_t)pts_us - ctx->base_ts_us;
    if (rel_us < 0) {
        rel_us = 0;
    }
    int64_t pts = av_rescale_q(rel_us, (AVRational){1, 1000000}, ctx->video_st->time_base);
    if (pts <= ctx->last_video_pts) {
        pts = ctx->last_video_pts + 1;
    }
    ctx->last_video_pts = pts;
    pkt->pts = pts;
    pkt->dts = pts;

    int rc = av_interleaved_write_frame(ctx->fmt_ctx, pkt);
    av_packet_free(&pkt);
    if (rc >= 0) {
        ctx->bytes_written += (uint64_t)len;
    }
    return rc;
}

int prismlink_rec_write_audio(
    void *opaque,
    const uint8_t *data,
    size_t len,
    uint64_t pts_us
) {
    PrismRecorderCtx *ctx = (PrismRecorderCtx *)opaque;
    if (!ctx || !ctx->fmt_ctx || !ctx->audio_st || !ctx->header_written || !data || len == 0) {
        return 0;
    }

    AVPacket *pkt = av_packet_alloc();
    if (!pkt) {
        return -12;
    }
    if (av_new_packet(pkt, (int)len) < 0) {
        av_packet_free(&pkt);
        return -12;
    }
    memcpy(pkt->data, data, len);
    pkt->stream_index = ctx->audio_st->index;

    int64_t rel_us = (int64_t)pts_us - ctx->base_ts_us;
    if (rel_us < 0) {
        rel_us = 0;
    }
    int64_t pts = av_rescale_q(rel_us, (AVRational){1, 1000000}, ctx->audio_st->time_base);
    if (pts <= ctx->last_audio_pts) {
        pts = ctx->last_audio_pts + 1;
    }
    ctx->last_audio_pts = pts;
    pkt->pts = pts;
    pkt->dts = pts;

    int rc = av_interleaved_write_frame(ctx->fmt_ctx, pkt);
    av_packet_free(&pkt);
    if (rc >= 0) {
        ctx->bytes_written += (uint64_t)len;
    }
    return rc;
}

uint64_t prismlink_rec_bytes_written(void *opaque) {
    PrismRecorderCtx *ctx = (PrismRecorderCtx *)opaque;
    return ctx ? ctx->bytes_written : 0;
}

int prismlink_rec_close(void *opaque) {
    PrismRecorderCtx *ctx = (PrismRecorderCtx *)opaque;
    if (!ctx) {
        return 0;
    }
    int rc = 0;
    if (ctx->fmt_ctx) {
        if (ctx->header_written) {
            rc = av_write_trailer(ctx->fmt_ctx);
        }
        if (!(ctx->fmt_ctx->oformat->flags & AVFMT_NOFILE) && ctx->fmt_ctx->pb) {
            avio_closep(&ctx->fmt_ctx->pb);
        }
        avformat_free_context(ctx->fmt_ctx);
    }
    free(ctx);
    return rc;
}
