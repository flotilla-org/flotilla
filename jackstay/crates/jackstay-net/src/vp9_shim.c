// A narrow C surface over libvpx's VP9 encoder and decoder. It is compiled
// against the installed libvpx headers, so the large configuration and image
// structs keep whatever layout that libvpx version has; Rust sees only the
// plain types below.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <vpx/vp8cx.h>
#include <vpx/vp8dx.h>
#include <vpx/vpx_decoder.h>
#include <vpx/vpx_encoder.h>

typedef struct {
    uint32_t width;
    uint32_t height;
    int32_t i444;
    uint32_t bitrate_kbps;
    int32_t cpu_used;
    uint32_t keyframe_interval;
    uint32_t threads;
    uint32_t min_quantizer;
    uint32_t max_quantizer;
    int32_t screen_content;
    uint32_t timebase_den;
} jsn_vp9_encoder_config;

typedef struct {
    uint8_t *planes[3];
    int32_t strides[3];
    uint32_t chroma_shift_x;
    uint32_t chroma_shift_y;
} jsn_vp9_planes;

typedef void (*jsn_vp9_packet_cb)(void *ctx, const uint8_t *data, size_t len, int32_t keyframe);

typedef struct {
    vpx_codec_ctx_t codec;
    vpx_image_t image;
} jsn_vp9_encoder;

typedef struct {
    vpx_codec_ctx_t codec;
    vpx_codec_iter_t iter;
} jsn_vp9_decoder;

typedef struct {
    const uint8_t *planes[3];
    int32_t strides[3];
    uint32_t width;
    uint32_t height;
    int32_t i444;
    int32_t full_range;
} jsn_vp9_frame;

static void fail(char *err, size_t err_len, const char *message) {
    if (err != NULL && err_len > 0) {
        snprintf(err, err_len, "%s", message);
    }
}

static void describe(vpx_codec_ctx_t *codec, const char *what, char *err, size_t err_len) {
    if (err == NULL || err_len == 0) {
        return;
    }
    const char *detail = vpx_codec_error_detail(codec);
    snprintf(err, err_len, "%s: %s%s%s", what, vpx_codec_error(codec), detail ? ": " : "", detail ? detail : "");
}

const char *jsn_vp9_version(void) { return vpx_codec_version_str(); }

int32_t jsn_vp9_encoder_new(const jsn_vp9_encoder_config *config, jsn_vp9_encoder **out, char *err, size_t err_len) {
    vpx_codec_iface_t *iface = vpx_codec_vp9_cx();
    vpx_codec_enc_cfg_t cfg;
    if (vpx_codec_enc_config_default(iface, &cfg, 0) != VPX_CODEC_OK) {
        fail(err, err_len, "no default VP9 encoder configuration");
        return -1;
    }
    cfg.g_w = config->width;
    cfg.g_h = config->height;
    cfg.g_profile = config->i444 ? 1 : 0;
    cfg.g_timebase.num = 1;
    cfg.g_timebase.den = (int)config->timebase_den;
    cfg.g_threads = config->threads;
    cfg.g_lag_in_frames = 0;
    cfg.g_error_resilient = 0;
    cfg.g_pass = VPX_RC_ONE_PASS;
    cfg.rc_end_usage = VPX_CBR;
    cfg.rc_target_bitrate = config->bitrate_kbps;
    cfg.rc_min_quantizer = config->min_quantizer;
    cfg.rc_max_quantizer = config->max_quantizer;
    cfg.rc_undershoot_pct = 50;
    cfg.rc_overshoot_pct = 50;
    cfg.rc_buf_initial_sz = 500;
    cfg.rc_buf_optimal_sz = 600;
    cfg.rc_buf_sz = 1000;
    cfg.rc_dropframe_thresh = 0;
    cfg.kf_mode = VPX_KF_AUTO;
    cfg.kf_min_dist = 0;
    cfg.kf_max_dist = config->keyframe_interval;

    jsn_vp9_encoder *enc = calloc(1, sizeof(*enc));
    if (enc == NULL) {
        fail(err, err_len, "out of memory");
        return -1;
    }
    if (vpx_codec_enc_init(&enc->codec, iface, &cfg, 0) != VPX_CODEC_OK) {
        describe(&enc->codec, "encoder init", err, err_len);
        free(enc);
        return -1;
    }
    vpx_img_fmt_t fmt = config->i444 ? VPX_IMG_FMT_I444 : VPX_IMG_FMT_I420;
    if (vpx_img_alloc(&enc->image, fmt, config->width, config->height, 32) == NULL) {
        fail(err, err_len, "image allocation failed");
        vpx_codec_destroy(&enc->codec);
        free(enc);
        return -1;
    }
    enc->image.cs = VPX_CS_BT_709;
    enc->image.range = VPX_CR_STUDIO_RANGE;
    int failed = 0;
    failed |= vpx_codec_control(&enc->codec, VP8E_SET_CPUUSED, config->cpu_used) != VPX_CODEC_OK;
    failed |= vpx_codec_control(&enc->codec, VP9E_SET_ROW_MT, 1) != VPX_CODEC_OK;
    failed |= vpx_codec_control(&enc->codec, VP9E_SET_AQ_MODE, 3) != VPX_CODEC_OK;
    failed |= vpx_codec_control(&enc->codec, VP9E_SET_FRAME_PARALLEL_DECODING, 0) != VPX_CODEC_OK;
    failed |= vpx_codec_control(&enc->codec, VP9E_SET_COLOR_SPACE, VPX_CS_BT_709) != VPX_CODEC_OK;
    failed |= vpx_codec_control(&enc->codec, VP9E_SET_COLOR_RANGE, VPX_CR_STUDIO_RANGE) != VPX_CODEC_OK;
    failed |= vpx_codec_control(&enc->codec, VP9E_SET_TUNE_CONTENT,
                                config->screen_content ? VP9E_CONTENT_SCREEN : VP9E_CONTENT_DEFAULT) != VPX_CODEC_OK;
    int tiles = 0;
    while (tiles < 6 && (config->width >> (tiles + 1)) >= 256 && (1u << (tiles + 1)) <= config->threads) {
        tiles++;
    }
    failed |= vpx_codec_control(&enc->codec, VP9E_SET_TILE_COLUMNS, tiles) != VPX_CODEC_OK;
    if (failed) {
        describe(&enc->codec, "encoder control", err, err_len);
        vpx_img_free(&enc->image);
        vpx_codec_destroy(&enc->codec);
        free(enc);
        return -1;
    }
    *out = enc;
    return 0;
}

void jsn_vp9_encoder_planes(jsn_vp9_encoder *enc, jsn_vp9_planes *out) {
    for (int i = 0; i < 3; i++) {
        out->planes[i] = enc->image.planes[i];
        out->strides[i] = enc->image.stride[i];
    }
    out->chroma_shift_x = enc->image.x_chroma_shift;
    out->chroma_shift_y = enc->image.y_chroma_shift;
}

int32_t jsn_vp9_encoder_encode(jsn_vp9_encoder *enc, int64_t pts, uint64_t duration, int32_t force_keyframe,
                               jsn_vp9_packet_cb cb, void *ctx, char *err, size_t err_len) {
    vpx_enc_frame_flags_t flags = force_keyframe ? VPX_EFLAG_FORCE_KF : 0;
    if (vpx_codec_encode(&enc->codec, &enc->image, pts, (unsigned long)duration, flags, VPX_DL_REALTIME) !=
        VPX_CODEC_OK) {
        describe(&enc->codec, "encode", err, err_len);
        return -1;
    }
    vpx_codec_iter_t iter = NULL;
    const vpx_codec_cx_pkt_t *pkt;
    while ((pkt = vpx_codec_get_cx_data(&enc->codec, &iter)) != NULL) {
        if (pkt->kind == VPX_CODEC_CX_FRAME_PKT) {
            cb(ctx, pkt->data.frame.buf, pkt->data.frame.sz, (pkt->data.frame.flags & VPX_FRAME_IS_KEY) != 0);
        }
    }
    return 0;
}

void jsn_vp9_encoder_free(jsn_vp9_encoder *enc) {
    if (enc == NULL) {
        return;
    }
    vpx_img_free(&enc->image);
    vpx_codec_destroy(&enc->codec);
    free(enc);
}

int32_t jsn_vp9_decoder_new(uint32_t threads, jsn_vp9_decoder **out, char *err, size_t err_len) {
    jsn_vp9_decoder *dec = calloc(1, sizeof(*dec));
    if (dec == NULL) {
        fail(err, err_len, "out of memory");
        return -1;
    }
    vpx_codec_dec_cfg_t cfg = {.threads = threads, .w = 0, .h = 0};
    if (vpx_codec_dec_init(&dec->codec, vpx_codec_vp9_dx(), &cfg, 0) != VPX_CODEC_OK) {
        describe(&dec->codec, "decoder init", err, err_len);
        free(dec);
        return -1;
    }
    *out = dec;
    return 0;
}

int32_t jsn_vp9_decoder_decode(jsn_vp9_decoder *dec, const uint8_t *data, size_t len, char *err, size_t err_len) {
    dec->iter = NULL;
    if (vpx_codec_decode(&dec->codec, data, (unsigned int)len, NULL, 0) != VPX_CODEC_OK) {
        describe(&dec->codec, "decode", err, err_len);
        return -1;
    }
    return 0;
}

// The next decoded frame of the last decode, or 0 when there is none. Plane
// pointers stay valid until the next decode.
int32_t jsn_vp9_decoder_next(jsn_vp9_decoder *dec, jsn_vp9_frame *out) {
    vpx_image_t *img = vpx_codec_get_frame(&dec->codec, &dec->iter);
    if (img == NULL) {
        return 0;
    }
    for (int i = 0; i < 3; i++) {
        out->planes[i] = img->planes[i];
        out->strides[i] = img->stride[i];
    }
    out->width = img->d_w;
    out->height = img->d_h;
    out->i444 = img->fmt == VPX_IMG_FMT_I444;
    out->full_range = img->range == VPX_CR_FULL_RANGE;
    if (img->fmt != VPX_IMG_FMT_I444 && img->fmt != VPX_IMG_FMT_I420) {
        return -1;
    }
    return 1;
}

void jsn_vp9_decoder_free(jsn_vp9_decoder *dec) {
    if (dec == NULL) {
        return;
    }
    vpx_codec_destroy(&dec->codec);
    free(dec);
}
