/* Strict ISO C99 thin Opus / Opus Multistream shim (2.0 Stereo, 5.1, 7.1).
 * - Zero GCC extensions, zero VLAs (compiles cleanly under GCC/Clang -Wall -Wextra and MSVC /W4).
 * - Zero C threads or state machines; Rust RAII Drop owns encoder/decoder lifetimes strictly.
 * - Uses OPUS_APPLICATION_RESTRICTED_LOWDELAY + In-Band FEC + PLC for competitive gaming audio.
 */

#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(__has_include)
#if __has_include(<opus/opus.h>)
#include <opus/opus.h>
#include <opus/opus_multistream.h>
#else
#include <opus.h>
#include <opus_multistream.h>
#endif
#else
#include <opus/opus.h>
#include <opus/opus_multistream.h>
#endif

typedef struct PlOpusEncoder {
    OpusMSEncoder *enc;
    int channels;
    int sample_rate;
} PlOpusEncoder;

typedef struct PlOpusDecoder {
    OpusMSDecoder *dec;
    int channels;
    int sample_rate;
} PlOpusDecoder;

static void pl_opus_set_err(char *buf, size_t cap, const char *fmt, ...) {
    if (!buf || cap == 0) {
        return;
    }
    va_list args;
    va_start(args, fmt);
    vsnprintf(buf, cap, fmt, args);
    va_end(args);
}

/* Fill standard RFC 7845 / Vorbis channel layout mapping for 1.0, 2.0, 5.1, 7.1. */
static int pl_opus_layout_params(
    int channels,
    int *out_streams,
    int *out_coupled,
    unsigned char mapping[8]
) {
    memset(mapping, 0, 8);
    if (channels == 1) {
        *out_streams = 1;
        *out_coupled = 0;
        mapping[0] = 0;
        return 0;
    }
    if (channels == 2) {
        *out_streams = 1;
        *out_coupled = 1;
        mapping[0] = 0;
        mapping[1] = 1;
        return 0;
    }
    if (channels == 6) {
        /* 5.1 (FL, FR, FC, LFE, RL, RR) -> standard Opus mapping_family 1 */
        *out_streams = 4;
        *out_coupled = 2;
        mapping[0] = 0;
        mapping[1] = 4;
        mapping[2] = 1;
        mapping[3] = 2;
        mapping[4] = 3;
        mapping[5] = 5;
        return 0;
    }
    if (channels == 8) {
        /* 7.1 (FL, FR, FC, LFE, RL, RR, SL, SR) -> standard Opus mapping_family 1 */
        *out_streams = 5;
        *out_coupled = 3;
        mapping[0] = 0;
        mapping[1] = 6;
        mapping[2] = 1;
        mapping[3] = 2;
        mapping[4] = 3;
        mapping[5] = 4;
        mapping[6] = 5;
        mapping[7] = 7;
        return 0;
    }
    return -1;
}

void pl_opus_enc_destroy(PlOpusEncoder *enc) {
    if (!enc) {
        return;
    }
    if (enc->enc) {
        opus_multistream_encoder_destroy(enc->enc);
    }
    free(enc);
}

static PlOpusEncoder *pl_opus_enc_create_internal(
    int sample_rate,
    int channels,
    int bitrate_bps,
    int expected_loss_perc,
    int application,
    int signal_hint,
    int complexity,
    char *err_buf,
    size_t err_cap
) {
    int streams = 0;
    int coupled = 0;
    unsigned char mapping[8];
    if (pl_opus_layout_params(channels, &streams, &coupled, mapping) != 0) {
        pl_opus_set_err(err_buf, err_cap, "unsupported Opus channel count %d", channels);
        return NULL;
    }

    int err = OPUS_OK;
    OpusMSEncoder *ms = opus_multistream_encoder_create(
        (opus_int32)sample_rate,
        channels,
        streams,
        coupled,
        mapping,
        application,
        &err
    );
    if (!ms || err != OPUS_OK) {
        pl_opus_set_err(err_buf, err_cap, "opus_multistream_encoder_create: %s", opus_strerror(err));
        return NULL;
    }

    (void)opus_multistream_encoder_ctl(ms, OPUS_SET_BITRATE((opus_int32)bitrate_bps));
    (void)opus_multistream_encoder_ctl(ms, OPUS_SET_COMPLEXITY(complexity));
    (void)opus_multistream_encoder_ctl(ms, OPUS_SET_INBAND_FEC(1));
    (void)opus_multistream_encoder_ctl(ms, OPUS_SET_PACKET_LOSS_PERC(expected_loss_perc));
    (void)opus_multistream_encoder_ctl(ms, OPUS_SET_SIGNAL(signal_hint));

    PlOpusEncoder *out = (PlOpusEncoder *)calloc(1, sizeof(PlOpusEncoder));
    if (!out) {
        opus_multistream_encoder_destroy(ms);
        pl_opus_set_err(err_buf, err_cap, "out of memory allocating PlOpusEncoder");
        return NULL;
    }
    out->enc = ms;
    out->channels = channels;
    out->sample_rate = sample_rate;
    return out;
}

PlOpusEncoder *pl_opus_enc_create(
    int sample_rate,
    int channels,
    int bitrate_bps,
    int expected_loss_perc,
    char *err_buf,
    size_t err_cap
) {
    return pl_opus_enc_create_internal(
        sample_rate,
        channels,
        bitrate_bps,
        expected_loss_perc,
        OPUS_APPLICATION_RESTRICTED_LOWDELAY,
        OPUS_SIGNAL_MUSIC,
        5,
        err_buf,
        err_cap
    );
}

/* Dedicated speech/microphone uplink encoder: uses OPUS_APPLICATION_VOIP + OPUS_SIGNAL_VOICE
 * so Opus engages SILK/Hybrid mode where OPUS_SET_INBAND_FEC(1) actually emits LBRR FEC frames
 * (RESTRICTED_LOWDELAY forces CELT-only which silently ignores In-Band FEC!). */
PlOpusEncoder *pl_opus_enc_create_voice(
    int sample_rate,
    int channels,
    int bitrate_bps,
    int expected_loss_perc,
    char *err_buf,
    size_t err_cap
) {
    return pl_opus_enc_create_internal(
        sample_rate,
        channels,
        bitrate_bps,
        expected_loss_perc,
        OPUS_APPLICATION_VOIP,
        OPUS_SIGNAL_VOICE,
        7,
        err_buf,
        err_cap
    );
}

int pl_opus_enc_set_bitrate(PlOpusEncoder *enc, int bitrate_bps) {
    if (!enc || !enc->enc) {
        return OPUS_BAD_ARG;
    }
    return opus_multistream_encoder_ctl(enc->enc, OPUS_SET_BITRATE((opus_int32)bitrate_bps));
}

int pl_opus_enc_set_loss_perc(PlOpusEncoder *enc, int loss_perc) {
    if (!enc || !enc->enc) {
        return OPUS_BAD_ARG;
    }
    return opus_multistream_encoder_ctl(enc->enc, OPUS_SET_PACKET_LOSS_PERC(loss_perc));
}

int pl_opus_enc_encode_f32(
    PlOpusEncoder *enc,
    const float *pcm,
    int frame_samples_per_ch,
    uint8_t *out_buf,
    int out_cap,
    char *err_buf,
    size_t err_cap
) {
    if (!enc || !enc->enc || !pcm || !out_buf || frame_samples_per_ch <= 0 || out_cap <= 0) {
        pl_opus_set_err(err_buf, err_cap, "invalid Opus encode arguments");
        return -1;
    }
    int n = opus_multistream_encode_float(
        enc->enc,
        pcm,
        frame_samples_per_ch,
        out_buf,
        (opus_int32)out_cap
    );
    if (n < 0) {
        pl_opus_set_err(err_buf, err_cap, "opus_multistream_encode_float: %s", opus_strerror(n));
        return -1;
    }
    return n;
}

void pl_opus_dec_destroy(PlOpusDecoder *dec) {
    if (!dec) {
        return;
    }
    if (dec->dec) {
        opus_multistream_decoder_destroy(dec->dec);
    }
    free(dec);
}

PlOpusDecoder *pl_opus_dec_create(
    int sample_rate,
    int channels,
    char *err_buf,
    size_t err_cap
) {
    int streams = 0;
    int coupled = 0;
    unsigned char mapping[8];
    if (pl_opus_layout_params(channels, &streams, &coupled, mapping) != 0) {
        pl_opus_set_err(err_buf, err_cap, "unsupported Opus channel count %d", channels);
        return NULL;
    }

    int err = OPUS_OK;
    OpusMSDecoder *ms = opus_multistream_decoder_create(
        (opus_int32)sample_rate,
        channels,
        streams,
        coupled,
        mapping,
        &err
    );
    if (!ms || err != OPUS_OK) {
        pl_opus_set_err(err_buf, err_cap, "opus_multistream_decoder_create: %s", opus_strerror(err));
        return NULL;
    }

    PlOpusDecoder *out = (PlOpusDecoder *)calloc(1, sizeof(PlOpusDecoder));
    if (!out) {
        opus_multistream_decoder_destroy(ms);
        pl_opus_set_err(err_buf, err_cap, "out of memory allocating PlOpusDecoder");
        return NULL;
    }
    out->dec = ms;
    out->channels = channels;
    out->sample_rate = sample_rate;
    return out;
}

/* Decode one Opus packet (or PLC when data == NULL, or In-Band FEC when decode_fec == 1).
 * Returns decoded samples per channel, or <0 on error. */
int pl_opus_dec_decode_f32(
    PlOpusDecoder *dec,
    const uint8_t *data,
    int len,
    float *out_pcm,
    int max_frame_samples_per_ch,
    int decode_fec,
    char *err_buf,
    size_t err_cap
) {
    if (!dec || !dec->dec || !out_pcm || max_frame_samples_per_ch <= 0) {
        pl_opus_set_err(err_buf, err_cap, "invalid Opus decode arguments");
        return -1;
    }
    int n = opus_multistream_decode_float(
        dec->dec,
        data,
        (opus_int32)len,
        out_pcm,
        max_frame_samples_per_ch,
        decode_fec ? 1 : 0
    );
    if (n < 0) {
        pl_opus_set_err(err_buf, err_cap, "opus_multistream_decode_float: %s", opus_strerror(n));
        return -1;
    }
    return n;
}
