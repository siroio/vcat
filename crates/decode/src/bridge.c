// Keep SDK struct layout and FFmpeg callbacks on the C side of the ABI.
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <d3d11_4.h>
#include <libavformat/avformat.h>
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext_d3d11va.h>
#include <libavutil/pixdesc.h>
#include <libswresample/swresample.h>
#include <libswscale/swscale.h>

typedef struct Input {
    AVFormatContext *file;
    AVCodecContext *codec;
    AVStream *stream;
    AVPacket *packet;
    AVFrame *frame;
    int64_t origin_us;
    int64_t next_us;

    int hardware;
    AVRational frame_period;
    SwsContext *scale;

    int rate;
    SwrContext *resample;
    AVFrame *audio;
} Input;

typedef struct VideoFrame {
    AVFrame *owner;
    void *texture;
    const uint8_t *bytes;
    size_t len;
    uint32_t index;
    uint32_t width;
    uint32_t height;
    int64_t pts_us;
    int64_t duration_us;
    int color_space;
    int color_range;
    int sar_num;
    int sar_den;
} VideoFrame;

void vcat_close(Input *d) {
    if (!d)
        return;
    av_frame_free(&d->audio);
    swr_free(&d->resample);
    sws_free_context(&d->scale);
    av_frame_free(&d->frame);
    av_packet_free(&d->packet);
    avcodec_free_context(&d->codec);
    avformat_close_input(&d->file);
    av_free(d);
}

// FFmpeg serializes its own immediate-context calls, but the renderer also
// uses that context. Ask the D3D runtime to protect calls from both clients.
static int protect_device(ID3D11Device *device) {
    if (ID3D11Device_GetCreationFlags(device) & D3D11_CREATE_DEVICE_SINGLETHREADED)
        return 0;
    ID3D11DeviceContext *context = NULL;
    ID3D11Device_GetImmediateContext(device, &context);
    ID3D11Multithread *mt = NULL;
    HRESULT hr = ID3D11DeviceContext_QueryInterface(context, &IID_ID3D11Multithread, (void **)&mt);
    ID3D11DeviceContext_Release(context);
    if (FAILED(hr))
        return 0;
    ID3D11Multithread_SetMultithreadProtected(mt, TRUE);
    BOOL protected = ID3D11Multithread_GetMultithreadProtected(mt);
    ID3D11Multithread_Release(mt);
    return protected;
}

static AVBufferRef *wrap_device(ID3D11Device *device, const AVCodec *codec) {
    for (int i = 0;; ++i) {
        const AVCodecHWConfig *cfg = avcodec_get_hw_config(codec, i);
        if (!cfg)
            return NULL;
        if (cfg->device_type == AV_HWDEVICE_TYPE_D3D11VA &&
            cfg->pix_fmt == AV_PIX_FMT_D3D11 &&
            (cfg->methods & AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX))
            break;
    }
    if (!protect_device(device))
        return NULL;
    AVBufferRef *ref = av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_D3D11VA);
    if (!ref)
        return NULL;
    AVHWDeviceContext *ctx = (AVHWDeviceContext *)ref->data;
    AVD3D11VADeviceContext *d3d = ctx->hwctx;
    // The AVHWDeviceContext releases this reference even on init failure.
    ID3D11Device_AddRef(device);
    d3d->device = device;
    if (av_hwdevice_ctx_init(ref) < 0)
        av_buffer_unref(&ref);
    return ref;
}

static enum AVPixelFormat choose_format(AVCodecContext *codec, const enum AVPixelFormat *list) {
    // FFmpeg calls this again without D3D11 if hardware initialization fails.
    // Restrict the fast path to surfaces the renderer can sample (NV12/P010).
    enum AVPixelFormat sw = AV_PIX_FMT_NONE;
    for (; *list != AV_PIX_FMT_NONE; ++list) {
        if (*list == AV_PIX_FMT_D3D11 &&
            (codec->sw_pix_fmt == AV_PIX_FMT_YUV420P ||
             codec->sw_pix_fmt == AV_PIX_FMT_YUVJ420P ||
             codec->sw_pix_fmt == AV_PIX_FMT_YUV420P10LE))
            return *list;
        const AVPixFmtDescriptor *desc = av_pix_fmt_desc_get(*list);
        if (desc && !(desc->flags & AV_PIX_FMT_FLAG_HWACCEL) && sw == AV_PIX_FMT_NONE)
            sw = *list;
    }
    return sw;
}

static int open_codec(Input *d, const AVCodec *codec, ID3D11Device *device) {
    AVCodecContext *ctx = d->codec = avcodec_alloc_context3(codec);
    if (!ctx)
        return AVERROR(ENOMEM);
    int ret = avcodec_parameters_to_context(ctx, d->stream->codecpar);
    if (ret < 0)
        return ret;
    ctx->pkt_timebase = d->stream->time_base;
    if (device)
        ctx->hw_device_ctx = wrap_device(device, codec);
    d->hardware = ctx->hw_device_ctx != NULL;
    if (d->hardware) {
        ctx->get_format = choose_format;
        ctx->thread_count = 1;
        ctx->extra_hw_frames = 2;
    }
    return avcodec_open2(ctx, codec, NULL);
}

// Keep the menu and one-based track selection in the same order. Skip
// unplayable tracks, which otherwise shift the numbers presented to users.
static int next_audio(AVFormatContext *file, int from, const AVCodec **codec) {
    for (unsigned i = from; i < file->nb_streams; ++i) {
        const AVCodecParameters *params = file->streams[i]->codecpar;
        if (params->codec_type == AVMEDIA_TYPE_AUDIO && params->sample_rate > 0 &&
            params->ch_layout.nb_channels > 0) {
            *codec = avcodec_find_decoder(params->codec_id);
            if (*codec)
                return (int)i;
        }
    }
    return AVERROR_STREAM_NOT_FOUND;
}

static int select_audio(AVFormatContext *file, int video, int *track, const AVCodec **codec) {
    int preferred = *track ? -1 : av_find_best_stream(file, AVMEDIA_TYPE_AUDIO, -1,
                                                      video >= 0 ? video : -1, codec, 0);
    int index = -1;
    for (int n = 1;; ++n) {
        index = next_audio(file, index + 1, codec);
        if (index < 0)
            return index;
        if (n == *track || index == preferred || (!*track && preferred < 0)) {
            *track = n;
            return index;
        }
    }
}

int vcat_has_audio(const Input *d) {
    const AVCodec *codec = NULL;
    return next_audio(d->file, 0, &codec) >= 0;
}

int vcat_audio_info(const Input *d, int from, const char **language, const char **title,
                    const char **name) {
    const AVCodec *codec = NULL;
    int index = next_audio(d->file, from, &codec);
    if (index < 0)
        return 0;
    AVDictionary *metadata = d->file->streams[index]->metadata;
    const AVDictionaryEntry *lang = av_dict_get(metadata, "language", NULL, 0);
    const AVDictionaryEntry *label = av_dict_get(metadata, "title", NULL, 0);
    *language = lang ? lang->value : "";
    *title = label ? label->value : "";
    *name = codec->name;
    return index + 1;
}

int vcat_open(Input **out, const char *path, ID3D11Device *device, int rate,
              int *track, int64_t *duration_us, double *fps) {
    Input *d = *out = av_mallocz(sizeof(*d));
    if (!d)
        return AVERROR(ENOMEM);
    AVDictionary *options = NULL;
    av_dict_set(&options, "protocol_whitelist", "file", 0);
    int ret = avformat_open_input(&d->file, path, NULL, &options);
    av_dict_free(&options);
    if (ret < 0)
        return ret;
    ret = avformat_find_stream_info(d->file, NULL);
    if (ret < 0)
        return ret;
    const AVCodec *codec = NULL;
    int video = av_find_best_stream(d->file, AVMEDIA_TYPE_VIDEO, -1, -1, &codec, 0);
    int index = rate ? select_audio(d->file, video, track, &codec) : video;
    if (index < 0)
        return index;
    AVStream *stream = d->stream = d->file->streams[index];
    AVStream *origin = video >= 0 ? d->file->streams[video] : stream;
    if (origin->start_time != AV_NOPTS_VALUE)
        d->origin_us = av_rescale_q(origin->start_time, origin->time_base, AV_TIME_BASE_Q);
    else if (d->file->start_time != AV_NOPTS_VALUE)
        d->origin_us = d->file->start_time;

    d->rate = rate;
    if (rate) {
        d->resample = swr_alloc();
        d->audio = av_frame_alloc();
        if (!d->audio || !d->resample)
            return AVERROR(ENOMEM);
    } else {
        *duration_us = stream->duration > 0 ?
            av_rescale_q(stream->duration, stream->time_base, AV_TIME_BASE_Q) : d->file->duration;
        AVRational fr = av_guess_frame_rate(d->file, stream, NULL);
        if (fr.num <= 0 || fr.den <= 0)
            fr = av_make_q(30, 1);
        *fps = av_q2d(fr);
        d->frame_period = av_inv_q(fr);
    }
    d->frame = av_frame_alloc();
    d->packet = av_packet_alloc();
    if (!d->frame || !d->packet)
        return AVERROR(ENOMEM);
    ret = open_codec(d, codec, device);
    if (ret < 0 && d->hardware) {
        avcodec_free_context(&d->codec);
        ret = open_codec(d, codec, NULL);
    }
    return ret;
}

int vcat_hardware(const Input *d) {
    return d->hardware;
}

int vcat_seek(Input *d, int64_t time_us) {
    int64_t target = av_rescale_q_rnd(av_sat_add64(time_us, d->origin_us),
                                      AV_TIME_BASE_Q, d->stream->time_base, AV_ROUND_DOWN);
    target = FFMAX(target, d->stream->start_time);
    int ret;
    if (!d->rate && (d->file->iformat->flags & AVFMT_NOTIMESTAMPS)) {
        // Elementary streams have no time index. Restart from their first
        // packet instead of assigning the requested time to an arbitrary frame.
        ret = av_seek_frame(d->file, -1, 0, AVSEEK_FLAG_BYTE);
        time_us = 0;
    } else {
        ret = av_seek_frame(d->file, d->stream->index, target, AVSEEK_FLAG_BACKWARD);
    }
    if (ret < 0)
        return ret;
    avcodec_flush_buffers(d->codec);
    av_packet_unref(d->packet);
    av_frame_unref(d->frame);
    if (d->resample)
        swr_close(d->resample);
    d->next_us = time_us;
    return 0;
}

// Receive before sending. EAGAIN on receive guarantees that input is
// accepted. At demux EOF, send a null packet and drain reordered frames.
static int receive(Input *d) {
    for (;;) {
        int ret = avcodec_receive_frame(d->codec, d->frame);
        if (ret == 0)
            return 1;
        if (ret == AVERROR_EOF)
            return 0;
        if (ret != AVERROR(EAGAIN))
            return ret;
        for (;;) {
            ret = av_read_frame(d->file, d->packet);
            if (ret < 0 || d->packet->stream_index == d->stream->index)
                break;
            av_packet_unref(d->packet);
        }
        if (ret < 0 && ret != AVERROR_EOF)
            return ret;
        ret = avcodec_send_packet(d->codec, ret == AVERROR_EOF ? NULL : d->packet);
        av_packet_unref(d->packet);
        if (ret < 0)
            return ret;
    }
}

static int64_t frame_pts(const Input *d) {
    // In elementary video, best_effort_timestamp can be a synthesized
    // decode timestamp offset by a frame of reordering delay.
    if (!d->rate && (d->file->iformat->flags & AVFMT_NOTIMESTAMPS))
        return d->next_us;
    int64_t pts = d->frame->best_effort_timestamp;
    if (pts == AV_NOPTS_VALUE)
        pts = d->frame->pts;
    if (pts == AV_NOPTS_VALUE)
        return d->next_us;
    return av_sat_sub64(av_rescale_q(pts, d->stream->time_base, AV_TIME_BASE_Q), d->origin_us);
}

static int to_bgra(Input *d, AVFrame *dst) {
    if (!d->scale)
        d->scale = sws_alloc_context();
    if (!d->scale)
        return AVERROR(ENOMEM);
    dst->width = d->frame->width;
    dst->height = d->frame->height;
    dst->format = AV_PIX_FMT_BGRA;
    dst->colorspace = AVCOL_SPC_RGB;
    dst->color_range = AVCOL_RANGE_JPEG;
    dst->color_primaries = d->frame->color_primaries;
    dst->color_trc = d->frame->color_trc;
    int ret = av_frame_get_buffer(dst, 1);
    if (ret < 0)
        return ret;
    if (dst->linesize[0] != 4LL * dst->width)
        return AVERROR(EINVAL);
    return sws_scale_frame(d->scale, dst, d->frame);
}

int vcat_video(Input *d, VideoFrame *out) {
    int ret = receive(d);
    if (ret <= 0)
        return ret;
    AVFrame *src = d->frame;
    AVFrame *owner = out->owner = av_frame_alloc();
    if (!owner)
        return AVERROR(ENOMEM);

    out->width = src->width;
    out->height = src->height;
    out->color_space = src->colorspace;
    out->color_range = src->color_range;
    AVRational sar = av_guess_sample_aspect_ratio(d->file, d->stream, src);
    out->sar_num = sar.num;
    out->sar_den = sar.den;
    out->pts_us = frame_pts(d);
    // Preserve fractional frame periods when predicting a missing PTS.
    AVRational time_base = src->duration > 0 ? d->stream->time_base : d->frame_period;
    int64_t duration = src->duration > 0 ? src->duration : 1;
    out->duration_us = av_rescale_q(duration, time_base, AV_TIME_BASE_Q);
    d->next_us = av_add_stable(AV_TIME_BASE_Q, out->pts_us, time_base, duration);

    d->hardware = src->format == AV_PIX_FMT_D3D11;
    if (d->hardware) {
        av_frame_move_ref(owner, src);
        out->texture = owner->data[0];
        out->index = (uint32_t)(uintptr_t)owner->data[1];
    } else {
        ret = to_bgra(d, owner);
        av_frame_unref(src);
        if (ret < 0)
            return ret;
        out->bytes = owner->data[0];
        out->len = (size_t)owner->linesize[0] * owner->height;
    }
    return 1;
}

int vcat_audio(Input *d, int64_t *pts_us, const float **data) {
    for (;;) {
        int got = receive(d);
        if (got < 0)
            return got;
        if (!got && !swr_is_initialized(d->resample))
            return 0;

        AVFrame *src = got ? d->frame : NULL;
        // When a container only stores a channel count, swresample infers a
        // layout on init. Normalize here too, or each packet appears to change
        // the layout and resetting the filter drops its delayed samples.
        if (src && src->ch_layout.order == AV_CHANNEL_ORDER_UNSPEC)
            av_channel_layout_default(&src->ch_layout, src->ch_layout.nb_channels);
        AVFrame *dst = d->audio;
        av_frame_unref(dst);
        dst->format = AV_SAMPLE_FMT_FLT;
        dst->sample_rate = d->rate;
        av_channel_layout_default(&dst->ch_layout, 2);

        // The pending filter delay belongs to the preceding input frame.
        *pts_us = d->next_us;
        if (src && (src->best_effort_timestamp != AV_NOPTS_VALUE || src->pts != AV_NOPTS_VALUE)) {
            int64_t delay = swr_is_initialized(d->resample) ?
                swr_get_delay(d->resample, AV_TIME_BASE) : 0;
            *pts_us = av_sat_sub64(frame_pts(d), delay);
        }
        int ret = swr_convert_frame(d->resample, dst, src);
        if (ret == AVERROR_INPUT_CHANGED) {
            swr_close(d->resample);
            ret = swr_convert_frame(d->resample, dst, src);
        }
        if (ret < 0)
            return ret;
        if (!dst->nb_samples && got)
            continue;
        d->next_us = av_sat_add64(*pts_us, av_rescale(dst->nb_samples, AV_TIME_BASE, d->rate));
        *data = (const float *)dst->data[0];
        return dst->nb_samples;
    }
}
