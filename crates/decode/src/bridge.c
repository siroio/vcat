// Keep SDK struct layout and FFmpeg callbacks on the C side of the ABI.
#if defined(_WIN32)
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <d3d11_4.h>
typedef ID3D11Device VideoDevice;
#define VIDEO_FORMAT AV_PIX_FMT_D3D11
#define VIDEO_DEVICE_TYPE AV_HWDEVICE_TYPE_D3D11VA
#elif defined(__APPLE__)
#include <CoreVideo/CVPixelBuffer.h>
typedef void VideoDevice;
#define VIDEO_FORMAT AV_PIX_FMT_VIDEOTOOLBOX
#define VIDEO_DEVICE_TYPE AV_HWDEVICE_TYPE_VIDEOTOOLBOX
#endif
#include <libavformat/avformat.h>
#include <libavcodec/avcodec.h>
#include <libavcodec/codec_desc.h>
#include <libavutil/avstring.h>
#include <libavutil/hwcontext.h>
#ifdef _WIN32
#include <libavutil/hwcontext_d3d11va.h>
#endif
#include <libavutil/mastering_display_metadata.h>
#include <libavutil/opt.h>
#include <libavutil/pixdesc.h>
#include <libswresample/swresample.h>
#include <libswscale/swscale.h>

enum { MAX_TRACKED_SURFACES = 20 };

typedef struct Input {
    AVFormatContext *file;
    AVCodecContext *codec;
    const AVCodec *preferred;
    int video;
    AVStream *stream;
    AVPacket *packet;
    AVFrame *frame;
    int64_t origin_us;
    int64_t next_us;

    int hardware;
#ifdef _WIN32
    int rewind_slots;
    int pool_hook;
    struct VideoFrame **recyclable;
    size_t recycle_count;
    int pool_limited;
    AVBufferRef *surfaces[MAX_TRACKED_SURFACES];
    int surface_count;
#endif
    int may_discard;
    int primed;
    int tried_cues;
    int pruned;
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
    int pruned;
    int64_t pts_us;
    int64_t duration_us;
    int color_space;
    int color_range;
    int sar_num;
    int sar_den;
    int color_trc;
    int color_primaries;
    float peak_nits;
    int rgb10;
} VideoFrame;

#ifdef _WIN32
// One reference per D3D11 allocation, not per picture referencing it.
// Return every unowned surface to FFmpeg before the next allocation.
static void release_surfaces(Input *d, int all) {
    for (int i = d->surface_count - 1; i >= 0; --i) {
        if (all || av_buffer_get_ref_count(d->surfaces[i]) == 1) {
            av_buffer_unref(&d->surfaces[i]);
            d->surfaces[i] = d->surfaces[--d->surface_count];
        }
    }
}
#endif

void vcat_close(Input *d) {
    if (!d)
        return;
#ifdef _WIN32
    release_surfaces(d, 1);
#endif
    av_frame_free(&d->audio);
    swr_free(&d->resample);
    sws_free_context(&d->scale);
    av_frame_free(&d->frame);
    av_packet_free(&d->packet);
    avcodec_free_context(&d->codec);
    avformat_close_input(&d->file);
    av_free(d);
}

#ifdef _WIN32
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
#endif

static int supports_device(const AVCodec *codec) {
    for (int i = 0;; ++i) {
        const AVCodecHWConfig *cfg = avcodec_get_hw_config(codec, i);
        if (!cfg)
            return 0;
        if (cfg->device_type == VIDEO_DEVICE_TYPE &&
            cfg->pix_fmt == VIDEO_FORMAT &&
            (cfg->methods & AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX))
            return 1;
    }
}

// Keep only implementations usable with our CPU output or native surface
// path. Device-specific wrappers such as QSV and CUVID own a different path.
static int compatible(const AVCodec *codec) {
    return !(codec->capabilities & (AV_CODEC_CAP_HARDWARE | AV_CODEC_CAP_HYBRID |
                                   AV_CODEC_CAP_EXPERIMENTAL));
}

static int software_decoder(const AVCodec *codec) {
    // The native AV1 decoder parses the stream for hwaccels only. It does
    // not advertise AV_CODEC_CAP_HARDWARE like standalone wrappers do.
    return compatible(codec) && !(codec->id == AV_CODEC_ID_AV1 && !strcmp(codec->name, "av1"));
}

static int hardware_decoder(const AVCodec *codec) {
    return codec->type == AVMEDIA_TYPE_VIDEO && compatible(codec) && supports_device(codec);
}

// Only search for alternatives on an explicit CPU/GPU request. For example,
// AV1 defaults to libdav1d, while the native decoder can expose GPU surfaces.
static const AVCodec *video_decoder(const AVCodec *preferred, int hardware) {
    const AVCodec *c = preferred;
    void *iter = NULL;
    do {
        if (c->id == preferred->id && av_codec_is_decoder(c) &&
            (hardware ? hardware_decoder(c) : software_decoder(c)))
            return c;
    } while ((c = av_codec_iterate(&iter)));
    return NULL;
}

int vcat_next_decoder(void **iter, int audio, const char **codec_name, const char **name,
                      int *hardware, int *software) {
    const AVCodec *c;
    while ((c = av_codec_iterate(iter))) {
        if (c->type != (audio ? AVMEDIA_TYPE_AUDIO : AVMEDIA_TYPE_VIDEO) ||
            !av_codec_is_decoder(c))
            continue;
        const AVCodecDescriptor *desc = avcodec_descriptor_get(c->id);
        if (!desc)
            continue;
        *hardware = hardware_decoder(c);
        *software = software_decoder(c);
        if (!*hardware && !*software)
            continue;
        *codec_name = desc->name;
        *name = c->name;
        return 1;
    }
    return 0;
}

static AVBufferRef *wrap_device(VideoDevice *device, const AVCodec *codec) {
    if (!supports_device(codec))
        return NULL;
#ifdef _WIN32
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
#else
    // The token only enables acceleration. FFmpeg creates and owns the
    // VideoToolbox device independently of the presentation thread.
    (void)device;
    AVBufferRef *ref = NULL;
    if (av_hwdevice_ctx_create(&ref, VIDEO_DEVICE_TYPE, NULL, NULL, 0) < 0)
        return NULL;
#endif
    return ref;
}

static enum AVPixelFormat choose_format(AVCodecContext *codec, const enum AVPixelFormat *list) {
    // FFmpeg calls this again without the hardware format if setup fails.
    // Restrict the fast path to surfaces the renderer can sample (NV12/P010).
    enum AVPixelFormat sw = AV_PIX_FMT_NONE;
    for (; *list != AV_PIX_FMT_NONE; ++list) {
        if (*list == VIDEO_FORMAT &&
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

#ifdef _WIN32
// H.265 A.4.2 caps the DPB at six pictures above 3/4 MaxLumaPs
// at levels 5 to 5.2. Use the actual frame size again after decode.
static int small_hevc_dpb(int level, int width, int height) {
    return (level == 150 || level == 153 || level == 156) &&
           (int64_t)width * height > 8912896 * 3 / 4;
}

// Several decoded pictures and our saved outputs may reference the
// same slice. Counting references to hw_frames_ctx overestimates usage.
static int pool_full(const AVCodecContext *ctx) {
    const Input *d = ctx->opaque;
    AVBufferRef *ref = ctx->hw_frames_ctx;
    const AVHWFramesContext *pool = (const AVHWFramesContext *)ref->data;
    if (d && d->surface_count && !d->pool_limited) {
        int live = 0;
        for (int i = 0; i < d->surface_count; ++i)
            live += av_buffer_get_ref_count(d->surfaces[i]) > 1;
        return live >= pool->initial_pool_size;
    }
    // The context owns one reference. Overcounting is safe.
    return av_buffer_get_ref_count(ref) > pool->initial_pool_size;
}

static void recycle_output(VideoFrame *old) {
    av_frame_free(&old->owner);
    *old = (VideoFrame){0};
}

// A packet can contain several hidden pictures. Check the pool at actual
// allocation time, while the single-threaded decoder has exclusive access
// to the caller's disposable outputs. Leave allocation itself to FFmpeg.
static int playback_buffer(AVCodecContext *ctx, AVFrame *out, int flags) {
    Input *d = ctx->opaque;
    if (ctx->hw_frames_ctx && ctx->thread_count == 1) {
        d->pool_hook = 1;
        while (d->recycle_count && pool_full(ctx)) {
            recycle_output(*d->recyclable++);
            d->recycle_count--;
        }
    }
    if (ctx->thread_count != 1 ||
        (ctx->codec_id != AV_CODEC_ID_VP9 && ctx->codec_id != AV_CODEC_ID_H264))
        return avcodec_default_get_buffer2(ctx, out, flags);

    release_surfaces(d, d->pool_limited);
    int ret = avcodec_default_get_buffer2(ctx, out, flags);
    if (ret >= 0 && ctx->hw_frames_ctx && !d->pool_limited) {
        const AVHWFramesContext *pool = (const AVHWFramesContext *)ctx->hw_frames_ctx->data;
        if (out->format == AV_PIX_FMT_D3D11 && out->buf[0] &&
            pool->initial_pool_size > 0 && pool->initial_pool_size <= MAX_TRACKED_SURFACES &&
            d->surface_count < MAX_TRACKED_SURFACES &&
            (d->surfaces[d->surface_count] = av_buffer_ref(out->buf[0]))) {
            d->surface_count++;
        } else {
            // Never rely on a partial count. Keep the decoded output.
            release_surfaces(d, 1);
            d->pool_limited = 1;
        }
    }
    return ret;
}

int vcat_playback_slots(const Input *d) {
    if (!d->pool_hook || d->pool_limited || !d->hardware || !d->codec->hw_frames_ctx)
        return 0;
    // A dependency scan reserves two surfaces for its candidate and the
    // next output. During playback these are disposable too: get_buffer2
    // can release the oldest pictures before allocating another one.
    return d->rewind_slots > 0 ? d->rewind_slots + 2 : 0;
}
#else
// Core Video buffers are dynamic. Retain them only in the player's
// byte-limited history, never as extra slots outside that budget.
int vcat_playback_slots(const Input *d) {
    (void)d;
    return 0;
}
#endif

enum DecoderMode { DECODE_NORMAL, DECODE_WORKER, DECODE_INDEX };

static int open_codec(Input *d, const AVCodec *codec, VideoDevice *device,
                      enum DecoderMode mode, int threads) {
    AVCodecContext *ctx = d->codec = avcodec_alloc_context3(codec);
    if (!ctx)
        return AVERROR(ENOMEM);
    int ret = avcodec_parameters_to_context(ctx, d->stream->codecpar);
    if (ret < 0)
        return ret;
    ctx->pkt_timebase = d->stream->time_base;
    if (mode != DECODE_NORMAL)
        ctx->thread_count = 2;
    else if (threads)
        ctx->thread_count = threads;
    // Keep actual decoder output order, including delayed and duplicate PTS.
    // Recent FFmpeg can omit pixel reconstruction while emitting metadata
    // for every picture. Older SDKs fall back to a full decode.
    if (mode == DECODE_INDEX && av_opt_set_int(ctx, "skip_pred", AVDISCARD_ALL, 0) >= 0) {
        ctx->skip_idct = AVDISCARD_ALL;
        ctx->skip_loop_filter = AVDISCARD_ALL;
        // These decoders can report timestamps without reconstructing
        // pixels. Frame threading then mostly adds queued reference buffers.
        if (ctx->codec_id == AV_CODEC_ID_H264 || ctx->codec_id == AV_CODEC_ID_HEVC)
            ctx->thread_count = 1;
    }
    if (device)
        ctx->hw_device_ctx = wrap_device(device, codec);
    d->hardware = ctx->hw_device_ctx != NULL;
    if (d->hardware) {
        ctx->get_format = choose_format;
        ctx->thread_count = 1;
#ifdef _WIN32
        ctx->opaque = d;
        ctx->get_buffer2 = playback_buffer;
        // FFmpeg already reserves 16 reference and four working surfaces
        // for H.264 and HEVC. Only level 6 Main 10 still needs extra room
        // for a scan while all 16 references can be active.
        if (ctx->codec_id == AV_CODEC_ID_HEVC) {
            if (ctx->profile == AV_PROFILE_HEVC_MAIN_10 && ctx->level >= 180)
                ctx->extra_hw_frames = 2;
        } else if (ctx->codec_id != AV_CODEC_ID_H264) {
            ctx->extra_hw_frames = 2;
        }
#endif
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

int vcat_select_audio(Input *d, int *track) {
    AVFormatContext *file = d->file;
    int video = d->video;
    int preferred = *track ? -1 : av_find_best_stream(file, AVMEDIA_TYPE_AUDIO, -1,
                                                      video >= 0 ? video : -1, &d->preferred, 0);
    int index = -1;
    for (int n = 1;; ++n) {
        index = next_audio(file, index + 1, &d->preferred);
        if (index < 0)
            return index;
        if (n == *track || index == preferred || (!*track && preferred < 0)) {
            *track = n;
            d->stream = file->streams[index];
            return index;
        }
    }
}

int vcat_has_audio(const Input *d) {
    const AVCodec *codec = NULL;
    return next_audio(d->file, 0, &codec) >= 0;
}

unsigned vcat_chapter(const Input *d, unsigned from, int64_t *start_us, const char **title) {
    for (unsigned i = from; i < d->file->nb_chapters; ++i) {
        const AVChapter *chapter = d->file->chapters[i];
        if (chapter->start == AV_NOPTS_VALUE ||
            chapter->time_base.num <= 0 || chapter->time_base.den <= 0)
            continue;
        int64_t start = av_rescale_q(chapter->start, chapter->time_base, AV_TIME_BASE_Q);
        *start_us = av_sat_sub64(start, d->origin_us);
        const AVDictionaryEntry *label = av_dict_get(chapter->metadata, "title", NULL, 0);
        *title = label ? label->value : "";
        return i + 1;
    }
    return 0;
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
    *name = avcodec_get_name(codec->id);
    return index + 1;
}

// Stream probing may decode pictures just to learn their metadata. Only
// change the probe's temporary H.264 decoder, never the playback context.
// The demuxer may discover more streams while probing.
static int find_stream_info(AVFormatContext *file) {
    unsigned count = file->nb_streams;
    AVDictionary **options = NULL;
    for (unsigned i = 0; i < count; ++i) {
        if (file->streams[i]->codecpar->codec_id != AV_CODEC_ID_H264)
            continue;
        if (!options) {
            options = av_calloc(count, sizeof(*options));
            if (!options)
                break;
        }
        av_dict_set(&options[i], "skip_pred", "all", 0);
        av_dict_set(&options[i], "skip_idct", "all", 0);
        av_dict_set(&options[i], "skip_loop_filter", "all", 0);
    }
    int ret = avformat_find_stream_info(file, options);
    if (options) {
        for (unsigned i = 0; i < count; ++i)
            av_dict_free(&options[i]);
        av_free(options);
    }
    return ret;
}

int vcat_probe(Input **out, const char *path) {
    Input *d = *out = av_mallocz(sizeof(*d));
    if (!d)
        return AVERROR(ENOMEM);
    AVDictionary *options = NULL;
    av_dict_set(&options, "protocol_whitelist", "file", 0);
    int ret = avformat_open_input(&d->file, path, NULL, &options);
    av_dict_free(&options);
    if (ret < 0)
        return ret;
    ret = find_stream_info(d->file);
    if (ret < 0)
        return ret;
    // Cache the same selection used for playback and the audio time origin.
    // A media file without video can still be opened for audio.
    d->video = av_find_best_stream(d->file, AVMEDIA_TYPE_VIDEO, -1, -1, &d->preferred, 0);
    if (d->video >= 0)
        d->stream = d->file->streams[d->video];
    return 0;
}

// Only return names from FFmpeg's static descriptor and decoder registries.
const char *vcat_codec_name(const Input *d) {
    if (!d->stream)
        return NULL;
    const AVCodecDescriptor *desc = avcodec_descriptor_get(d->stream->codecpar->codec_id);
    return desc ? desc->name : "unknown";
}

const char *vcat_decoder_name(const Input *d) {
    return d->codec->codec->name;
}

int vcat_threads(const Input *d) {
    return d->codec->thread_count;
}

static int read_packet(Input *d) {
    for (;;) {
        int ret = av_read_frame(d->file, d->packet);
        if (ret < 0 || d->packet->stream_index == d->stream->index)
            return ret;
        av_packet_unref(d->packet);
    }
}

int vcat_start(Input *d, VideoDevice *device, int rate, enum DecoderMode mode,
               const char *requested, int threads, int64_t *duration_us, double *fps) {
    AVStream *stream = d->stream;
    if (!stream)
        return d->video;
    const AVCodec *cpu = d->preferred;
    const AVCodec *codec = cpu;
    if (!rate && requested && (!strcmp(requested, "cpu") || !strcmp(requested, "gpu"))) {
        cpu = video_decoder(d->preferred, 0);
        codec = device && !strcmp(requested, "gpu") ? video_decoder(d->preferred, 1) : NULL;
        if (!codec) {
            codec = cpu;
            device = NULL;
        }
        if (!codec)
            return AVERROR_DECODER_NOT_FOUND;
    } else if (requested) {
        cpu = avcodec_find_decoder_by_name(requested);
        if (!cpu || cpu->id != stream->codecpar->codec_id ||
            cpu->type != stream->codecpar->codec_type || !software_decoder(cpu))
            return AVERROR_DECODER_NOT_FOUND;
        codec = cpu;
        device = NULL;
    }
    AVStream *origin = d->video >= 0 ? d->file->streams[d->video] : stream;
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
    int ret = open_codec(d, codec, device, mode, threads);
    // Hardware format negotiation happens on the first coded picture. When
    // falling back requires a different implementation or thread count, keep
    // that packet for the new context instead of seeking or probing again.
    if (ret >= 0 && d->hardware && (codec != cpu || threads > 1)) {
        ret = read_packet(d);
        if (ret < 0)
            return ret;
        ret = avcodec_send_packet(d->codec, d->packet);
        if (ret >= 0 && d->codec->pix_fmt == VIDEO_FORMAT) {
            av_packet_unref(d->packet);
            return 0;
        }
        d->primed = 1;
        ret = AVERROR(ENOSYS);
    }
    if ((ret < 0 && d->hardware) || (codec != cpu && !d->hardware)) {
        if (!cpu)
            return AVERROR_DECODER_NOT_FOUND;
#ifdef _WIN32
        release_surfaces(d, 1);
#endif
        avcodec_free_context(&d->codec);
        ret = open_codec(d, cpu, NULL, mode, threads);
    }
    return ret;
}

int vcat_hardware(const Input *d) {
    return d->hardware;
}

int vcat_can_prune(const Input *d) {
    return d->hardware && d->codec->has_b_frames &&
           !(d->file->iformat->flags & AVFMT_NOTIMESTAMPS) &&
           (d->codec->codec_id == AV_CODEC_ID_H264 || d->codec->codec_id == AV_CODEC_ID_HEVC);
}

int vcat_rewind_slots(const Input *d, int sustained) {
#ifdef _WIN32
    if (sustained) {
        // During a restartable scan, count existing output surfaces at
        // each allocation. Leave the playback and single-step limits alone.
        const AVCodecContext *c = d->codec;
        if (d->hardware && !d->pool_limited && d->pool_hook && c->hw_frames_ctx) {
            const AVHWFramesContext *pool = (const AVHWFramesContext *)c->hw_frames_ctx->data;
            if (pool->initial_pool_size >= 20) {
                if (c->codec_id == AV_CODEC_ID_H264 && d->surface_count && d->rewind_slots >= 9) {
                    int reorder = FFMAX(c->has_b_frames, d->stream->codecpar->video_delay);
                    // Keep room for the pending output, the next picture
                    // and any reordering at the start of the next GOP.
                    return av_clip(18 - FFMAX(0, reorder), d->rewind_slots, 18);
                }
                if (c->codec_id == AV_CODEC_ID_HEVC && d->rewind_slots == 12 &&
                    c->profile == AV_PROFILE_HEVC_MAIN && small_hevc_dpb(c->level, c->width, c->height))
                    return 15;
            }
        }
        return d->rewind_slots;
    }
    // A single jump does not run the speculative scan's pressure check.
    int limit = 6;
    if (d->codec->codec_id == AV_CODEC_ID_VP9)
        limit = 4;
    else if (d->codec->codec_id == AV_CODEC_ID_H264 &&
             (d->codec->has_b_frames || d->stream->codecpar->video_delay))
        limit = 2;
    else if (d->codec->codec_id == AV_CODEC_ID_HEVC && d->codec->profile != AV_PROFILE_HEVC_MAIN_10)
        limit = 1;
    return FFMIN(limit, d->rewind_slots);
#else
    (void)d;
    (void)sustained;
    return 0;
#endif
}

// The container index can start at zero even when an edit list shifts
// the stream. Only estimate memory use from an index with a known origin.
// Copy the timestamp before consulting the stream again.
int64_t vcat_keyframe_before(const Input *d, int64_t time_us) {
    if (time_us <= 0)
        return 0;
    const AVIndexEntry *first = avformat_index_get_entry(d->stream, 0);
    if (!first || !(first->flags & AVINDEX_KEYFRAME))
        return -1;
    int64_t base = first->timestamp;
    if (base == AV_NOPTS_VALUE || (base != 0 && base != d->stream->start_time))
        return -1;
    AVRational scale = d->stream->time_base;
    int64_t target = av_sat_add64(base, av_rescale_q_rnd(time_us, AV_TIME_BASE_Q,
                                                        scale, AV_ROUND_DOWN));
    const AVIndexEntry *key = avformat_index_get_entry_from_timestamp(
        d->stream, target, AVSEEK_FLAG_BACKWARD);
    if (!key || key->timestamp < base || key->timestamp > target)
        return -1;
    return av_rescale_q(av_sat_sub64(key->timestamp, base), scale, AV_TIME_BASE_Q);
}

// A millisecond container rounds each timestamp independently. Admit
// only exact round trips on the declared frame grid. This never supplies
// a timestamp or a frame number to the player.
static int64_t matroska_tick(const Input *d, int64_t pts) {
    const AVStream *s = d->stream;
    AVRational tb = s->time_base;
    if (tb.num != 1 || tb.den != 1000 || pts < 0 || d->origin_us || s->start_time ||
        s->avg_frame_rate.num <= 0 || s->avg_frame_rate.den <= 0 ||
        av_cmp_q(s->avg_frame_rate, av_inv_q(d->frame_period)) ||
        av_compare_ts(1, d->frame_period, 2, tb) < 0 ||
        !av_match_name("matroska", d->file->iformat->name))
        return -1;
    int64_t n = av_rescale_q(pts, tb, d->frame_period);
    return n >= 0 && av_rescale_q(n, d->frame_period, tb) == pts ? n : -1;
}

static int matroska_duration(const Input *d, int64_t ms) {
    AVRational tb = d->stream->time_base;
    return ms == av_rescale_q_rnd(1, d->frame_period, tb, AV_ROUND_DOWN) ||
           ms == av_rescale_q(1, d->frame_period, tb);
}

int64_t vcat_previous_tick(const Input *d, int64_t us, int64_t duration_us) {
    if (us <= 0 || us % 1000 || duration_us <= 0 || duration_us % 1000)
        return -1;
    int64_t n = matroska_tick(d, us / 1000);
    if (n < 1 || !matroska_duration(d, duration_us / 1000))
        return -1;
    return av_rescale_q(n - 1, d->frame_period, d->stream->time_base) * 1000;
}

enum { PROBE_PACKETS = 128, PROBE_BYTES = 8 * 1024 * 1024 };

// Matroska can defer its cues until the first seek. Probe one tick
// past the origin, where the first two cues can answer directly.
// A timestamp search at the tail may read a whole cluster chain.
static int matroska_cues(Input *d) {
    AVStream *s = d->stream;
    if (!d->hardware || d->rate || d->origin_us || s->start_time ||
        s->time_base.num != 1 || s->time_base.den != 1000 ||
        !d->file->pb || !(d->file->pb->seekable & AVIO_SEEKABLE_NORMAL) ||
        !av_match_name("matroska", d->file->iformat->name))
        return 0;
    int count = avformat_index_get_entries_count(s);
    if (count < 2 && !d->tried_cues) {
        d->tried_cues = 1;
        if (av_seek_frame(d->file, s->index, 1, AVSEEK_FLAG_BACKWARD) < 0)
            return 0;
        count = avformat_index_get_entries_count(s);
    }
    return count;
}

// Check a bounded run of samples without decoding. At a keyframe, rule
// out a shared PTS from the preceding GOP. On a deep jump, check the target
// and the whole guard before starting an expensive dependency scan.
// The caller must seek again, including on failure.
int64_t vcat_check_tail(Input *d, int64_t seek_us, int64_t min_key_us,
                        int64_t limit_us, int64_t guard_us) {
    enum { CHECK = 32, REORDER = 16, GUARD = 24 };
    AVStream *s = d->stream;
    AVRational tb = s->time_base;
    int delay = FFMAX(d->codec->has_b_frames, s->codecpar->video_delay);
    if (!d->hardware || d->origin_us || s->start_time || !d->file->pb ||
        !(d->file->pb->seekable & AVIO_SEEKABLE_NORMAL) || delay < 0 || delay > REORDER)
        return -1;

    int mkv = av_match_name("matroska", d->file->iformat->name);
    if (mkv && matroska_cues(d) < 2)
        return -1;
    int64_t key_us = vcat_keyframe_before(d, seek_us);
    if (key_us < 0 || (!guard_us && key_us == 0) || key_us < min_key_us || key_us >= limit_us)
        return -1;
    int guard = guard_us > 0;
    // The target may be between pictures. Probe around the nearest
    // nominal frame, then verify decoded timestamps at the actual target.
    int64_t probe = 0;
    if (guard) {
        int64_t slot = av_rescale_q(guard_us, AV_TIME_BASE_Q, d->frame_period);
        probe = av_rescale_q(slot, d->frame_period, tb);
        if (slot <= 0 || probe <= 0)
            return -1;
    }
    int64_t tick = av_rescale_q(1, d->frame_period, tb);
    int64_t k, end, from;
    if (mkv) {
        // Cues locate keyframes only. Ask for a non-key landing and
        // reject the sample if the demuxer lands too far back.
        end = guard ? probe : key_us / 1000;
        k = matroska_tick(d, end);
        if (k < CHECK + delay)
            return -1;
        from = av_rescale_q(k - CHECK, d->frame_period, tb);
    } else {
        if (!av_match_name("mov", d->file->iformat->name) ||
            avformat_index_get_entries_count(s) != s->nb_frames || tick <= 0 || tick > INT_MAX ||
            av_compare_ts(tick, tb, 1, AV_TIME_BASE_Q) < 0 ||
            av_compare_ts(tick, tb, 1, d->frame_period))
            return -1;
        int64_t target = guard ? probe : av_rescale_q_rnd(seek_us, AV_TIME_BASE_Q, tb,
                                                           AV_ROUND_DOWN);
        int flags = AVSEEK_FLAG_BACKWARD | (guard ? AVSEEK_FLAG_ANY : 0);
        k = av_index_search_timestamp(s, target, flags);
        if (k < CHECK + delay)
            return -1;
        // MP4 has one index entry per sample in decode order.
        end = k * tick;
        const AVIndexEntry *entry = avformat_index_get_entry(s, (int)k);
        if (!entry || entry->timestamp != end || entry->pos < 0 ||
            (!guard && !(entry->flags & AVINDEX_KEYFRAME)))
            return -1;
        int64_t end_pos = entry->pos;
        const AVIndexEntry *start = avformat_index_get_entry(s, (int)k - CHECK);
        if (!start || start->pos < 0 || end_pos <= start->pos || end_pos - start->pos > PROBE_BYTES)
            return -1;
        from = end - CHECK * tick;
    }
    if (guard && end != probe)
        return -1;
    if (av_seek_frame(d->file, s->index, from, AVSEEK_FLAG_BACKWARD | AVSEEK_FLAG_ANY) < 0)
        return -1;

    // Bit zero represents the endpoint. A non-key reference can precede
    // earlier B pictures in decode order, so wait for the entire guard.
    const uint64_t tail = (UINT64_C(1) << (1 + (guard ? GUARD : REORDER))) - 1;
    uint64_t seen = 0;
    int64_t result = -1;
    int64_t i = k - CHECK, last_pos = -1;
    AVPacket *p = d->packet;
    int64_t left = PROBE_BYTES;
    for (int n = 0; n < PROBE_PACKETS; ++n) {
        av_packet_unref(p);
        if (av_read_frame(d->file, p) < 0 || (left -= p->size) < 0)
            break;
        if (p->stream_index != s->index)
            continue;
        if (p->pos < 0 || p->pts < 0 ||
            (p->flags & (AV_PKT_FLAG_DISCARD | AV_PKT_FLAG_CORRUPT)))
            break;
        if (mkv) {
            if (p->pos <= last_pos || !matroska_duration(d, p->duration) ||
                ((p->flags & AV_PKT_FLAG_KEY) && p->pts != end))
                break;
            last_pos = p->pos;
        } else {
            if (i >= s->nb_frames)
                break;
            const AVIndexEntry *item = avformat_index_get_entry(s, (int)i);
            if (!item || p->pos != item->pos || item->timestamp != i * tick ||
                p->dts != (i - delay) * tick || p->duration != tick || p->pts % tick)
                break;
        }
        int64_t slot = mkv ? matroska_tick(d, p->pts) : p->pts / tick;
        if (slot < 0 || k - slot > CHECK + REORDER || slot - k > REORDER)
            break;
        if (!guard && (slot > k || (!mkv && (i == k) != (slot == k)) ||
                        (slot == k && !(p->flags & AV_PKT_FLAG_KEY))))
            break;
        if (slot <= k) {
            uint64_t bit = UINT64_C(1) << (k - slot);
            if (seen & bit)
                break;
            seen |= bit;
            if ((seen & tail) == tail) {
                result = end;
                break;
            }
            if (!guard && slot == k)
                break;
        }
        ++i;
    }
    av_packet_unref(p);
    return result;
}

int vcat_clean_keyframe(const VideoFrame *frame) {
    const AVFrame *src = frame->owner;
    return src && src->format == VIDEO_FORMAT && src->pts != AV_NOPTS_VALUE &&
        src->best_effort_timestamp == src->pts && (src->flags & AV_FRAME_FLAG_KEY) &&
        !(src->flags & (AV_FRAME_FLAG_CORRUPT | AV_FRAME_FLAG_INTERLACED));
}

int vcat_matches_boundary(const VideoFrame *frame, int64_t key) {
    return vcat_clean_keyframe(frame) && frame->owner->pts == key;
}

// The final Matroska cue has no successor to bound a timestamp
// search. Try its byte position only when the first video packet at
// that cluster confirms the indexed keyframe. Keep that packet for
// receive(), or discard it and let the demuxer seek normally.
static int seek_last_cluster(Input *d, int64_t target) {
    AVStream *s = d->stream;
    if (target <= 0 || (d->file->iformat->flags & AVFMT_NO_BYTE_SEEK))
        return 0;
    int count = matroska_cues(d);
    if (count < 2)
        return 0;
    const AVIndexEntry *entry = avformat_index_get_entry(s, count - 1);
    if (!entry || entry->pos <= 0 || !(entry->flags & AVINDEX_KEYFRAME) ||
        (entry->flags & AVINDEX_DISCARD_FRAME) || entry->timestamp <= 0 ||
        entry->timestamp > target || target - entry->timestamp > 30000)
        return 0;
    int64_t key = entry->timestamp, pos = entry->pos;
    const AVIndexEntry *prev = avformat_index_get_entry(s, count - 2);
    if (!prev || prev->timestamp < 0 || target - key > key - prev->timestamp)
        return 0;
    if (av_seek_frame(d->file, s->index, pos, AVSEEK_FLAG_BYTE) < 0)
        return 0;
    AVPacket *p = d->packet;
    int64_t left = PROBE_BYTES;
    for (int i = 0; i < PROBE_PACKETS; ++i) {
        av_packet_unref(p);
        if (av_read_frame(d->file, p) < 0 || (left -= p->size) < 0 ||
            p->pos < pos || p->pos - pos > PROBE_BYTES)
            break;
        if (p->stream_index != s->index)
            continue;
        if (p->pts == key && p->size > 0 && (p->flags & AV_PKT_FLAG_KEY) &&
            !(p->flags & (AV_PKT_FLAG_DISCARD | AV_PKT_FLAG_CORRUPT)))
            return 1;
        break;
    }
    av_packet_unref(p);
    return 0;
}

int vcat_seek(Input *d, int64_t time_us) {
    av_packet_unref(d->packet);
    d->primed = 0;
    int64_t target = av_rescale_q_rnd(av_sat_add64(time_us, d->origin_us),
                                      AV_TIME_BASE_Q, d->stream->time_base, AV_ROUND_DOWN);
    target = FFMAX(target, d->stream->start_time);
    int ret;
    const AVInputFormat *format = d->file->iformat;
    if (!d->rate && ((format->flags & AVFMT_NOTIMESTAMPS) ||
                    (time_us == 0 && av_match_name(format->name, "mpeg,mpegts")))) {
        // Elementary streams have no time index. MPEG-PS/TS seek by DTS,
        // so even a seek to the first PTS can skip the initial keyframe.
        ret = av_seek_frame(d->file, -1, 0, AVSEEK_FLAG_BYTE);
        time_us = 0;
    } else if (seek_last_cluster(d, target)) {
        d->primed = 1;
        ret = 0;
    } else {
        ret = av_seek_frame(d->file, d->stream->index, target, AVSEEK_FLAG_BACKWARD);
    }
    if (ret < 0)
        return ret;
    avcodec_flush_buffers(d->codec);
    d->may_discard = 1;
    d->pruned = 0;
    av_frame_unref(d->frame);
    if (d->resample)
        swr_close(d->resample);
    // A nonzero video seek lands on an unknown frame. If its PTS is
    // missing, retry from an earlier point instead of assigning the target.
    d->next_us = !d->rate && time_us ? AV_NOPTS_VALUE : time_us;
    return 0;
}

// Receive before sending. EAGAIN on receive guarantees that input is
// accepted. At demux EOF, send a null packet and drain reordered frames.
static int receive(Input *d, int64_t before_us) {
    for (;;) {
        int ret = avcodec_receive_frame(d->codec, d->frame);
        if (ret == 0)
            return 1;
        if (ret == AVERROR_EOF)
            return 0;
        if (ret != AVERROR(EAGAIN))
            return ret;
        if (d->primed) {
            d->primed = 0;
            ret = 0;
        } else {
            ret = read_packet(d);
        }
        if (ret < 0 && ret != AVERROR_EOF)
            return ret;
        // FFmpeg snapshots skip_frame per packet. Stop at the first packet
        // that reaches the guard, even when later B pictures have lower PTS.
        enum AVDiscard saved = d->codec->skip_frame;
        if (before_us > 0 && ret >= 0 && d->may_discard && vcat_can_prune(d)) {
            if (d->packet->pts == AV_NOPTS_VALUE ||
                av_compare_ts(d->packet->pts, d->stream->time_base,
                              av_sat_add64(d->origin_us, before_us), AV_TIME_BASE_Q) >= 0) {
                d->may_discard = 0;
            } else if (!(d->packet->flags & AV_PKT_FLAG_KEY)) {
                d->codec->skip_frame = AVDISCARD_NONREF;
                d->pruned = 1;
            }
        }
        ret = avcodec_send_packet(d->codec, ret == AVERROR_EOF ? NULL : d->packet);
        d->codec->skip_frame = saved;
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

// Static HDR metadata can be signalled on an individual frame or by the
// container. A frame-specific value takes precedence.
static const void *hdr_side_data(const Input *d, enum AVFrameSideDataType frame_type,
                                 enum AVPacketSideDataType packet_type, size_t min_size) {
    const AVFrameSideData *frame = av_frame_get_side_data(d->frame, frame_type);
    if (frame && frame->size >= min_size)
        return frame->data;
    const AVCodecParameters *par = d->stream->codecpar;
    const AVPacketSideData *stream = av_packet_side_data_get(
        par->coded_side_data, par->nb_coded_side_data, packet_type);
    return stream && stream->size >= min_size ? stream->data : NULL;
}

static float hdr_peak_nits(const Input *d) {
    const AVContentLightMetadata *light = hdr_side_data(
        d, AV_FRAME_DATA_CONTENT_LIGHT_LEVEL, AV_PKT_DATA_CONTENT_LIGHT_LEVEL, sizeof(*light));
    if (light && light->MaxCLL > 0 && light->MaxCLL <= 10000)
        return (float)light->MaxCLL;

    const AVMasteringDisplayMetadata *display = hdr_side_data(
        d, AV_FRAME_DATA_MASTERING_DISPLAY_METADATA, AV_PKT_DATA_MASTERING_DISPLAY_METADATA,
        sizeof(*display));
    if (display && display->has_luminance && display->max_luminance.den > 0) {
        double peak = av_q2d(display->max_luminance);
        if (peak > 0 && peak <= 10000)
            return (float)peak;
    }
    return 0;
}

static int is_hdr(const AVFrame *frame) {
    return frame->color_trc == AVCOL_TRC_SMPTE2084 || frame->color_trc == AVCOL_TRC_ARIB_STD_B67;
}

static int video_color_defaults(Input *d) {
    AVFrame *src = d->frame;
    const AVCodecParameters *par = d->stream->codecpar;
    if (src->color_trc == AVCOL_TRC_UNSPECIFIED)
        src->color_trc = par->color_trc;
    if (src->color_primaries == AVCOL_PRI_UNSPECIFIED)
        src->color_primaries = par->color_primaries;
    if (src->colorspace == AVCOL_SPC_UNSPECIFIED)
        src->colorspace = par->color_space;
    if (src->color_range == AVCOL_RANGE_UNSPECIFIED)
        src->color_range = par->color_range;
    int hdr = is_hdr(src);
    if (hdr && src->colorspace == AVCOL_SPC_UNSPECIFIED) {
        const AVPixFmtDescriptor *fmt = av_pix_fmt_desc_get(src->format);
        if (fmt && (fmt->flags & AV_PIX_FMT_FLAG_RGB))
            src->colorspace = AVCOL_SPC_RGB;
        else
            src->colorspace = src->color_primaries == AVCOL_PRI_BT709 ?
                AVCOL_SPC_BT709 : AVCOL_SPC_BT2020_NCL;
    }
    return hdr;
}

static int to_rgb(Input *d, AVFrame *dst, enum AVPixelFormat format, int thumbnail) {
    if (!d->scale)
        d->scale = sws_alloc_context();
    if (!d->scale)
        return AVERROR(ENOMEM);
    // The fast, subsampled RGB10 conversion can lose precision even for flat
    // colors. Reconstruct full-resolution chroma before packing HDR pixels.
    if (format == AV_PIX_FMT_X2BGR10LE)
        d->scale->flags |= SWS_FULL_CHR_H_INT;
    else
        d->scale->flags &= ~SWS_FULL_CHR_H_INT;
    // Match source mastering metadata as well as transfer characteristics.
    // Otherwise swscale may perform its own HDR display adaptation here.
    if (!thumbnail && is_hdr(d->frame)) {
        int ret = av_frame_copy_props(dst, d->frame);
        if (ret < 0)
            return ret;
    }
    dst->width = d->frame->width;
    dst->height = d->frame->height;
    dst->format = format;
    dst->colorspace = AVCOL_SPC_RGB;
    dst->color_range = AVCOL_RANGE_JPEG;
    dst->color_primaries = d->frame->color_primaries;
    dst->color_trc = d->frame->color_trc;
    if (thumbnail) {
        // A preview is displayed as square pixels, outside the video shader.
        AVRational sar = av_guess_sample_aspect_ratio(d->file, d->stream, d->frame);
        double w = dst->width * (sar.num > 0 && sar.den > 0 ? av_q2d(sar) : 1.0);
        double h = dst->height;
        double scale = FFMIN(1.0, FFMIN(224.0 / w, 126.0 / h));
        dst->width = FFMAX(1, (int)(w * scale + 0.5));
        dst->height = FFMAX(1, (int)(h * scale + 0.5));
        if (is_hdr(d->frame)) {
            dst->color_primaries = AVCOL_PRI_BT709;
            dst->color_trc = AVCOL_TRC_IEC61966_2_1;
        }
    }
    int ret = av_frame_get_buffer(dst, 1);
    if (ret < 0)
        return ret;
    if (dst->linesize[0] != 4LL * dst->width)
        return AVERROR(EINVAL);
    return sws_scale_frame(d->scale, dst, d->frame);
}

static int read_video(Input *d, VideoFrame *out, int64_t before_us) {
    int ret = receive(d, before_us);
    if (ret <= 0)
        return ret;
    AVFrame *src = d->frame;
    out->pruned = before_us > 0 && d->pruned;
    if (out->pruned && (src->pts == AV_NOPTS_VALUE ||
        (src->best_effort_timestamp != AV_NOPTS_VALUE && src->best_effort_timestamp != src->pts))) {
        // Never accept a synthetic timestamp across a discarded dependency.
        av_frame_unref(src);
        return AVERROR_INVALIDDATA;
    }
    out->pts_us = frame_pts(d);
    if (out->pts_us == AV_NOPTS_VALUE) {
        av_frame_unref(src);
        return 0;
    }
    // Use the same presentation clock for displayed frames and indexing.
    // Preserve fractional frame periods when predicting a missing PTS.
    // After a byte seek the raw H.264 parser can return one demuxer tick
    // (1/1200000 s) for every frame, which would stall the fallback clock.
    int use_duration = src->duration > 0 &&
        !(src->duration == 1 && (d->file->iformat->flags & AVFMT_NOTIMESTAMPS));
    AVRational time_base = use_duration ? d->stream->time_base : d->frame_period;
    int64_t duration = use_duration ? src->duration : 1;
    out->duration_us = av_rescale_q(duration, time_base, AV_TIME_BASE_Q);
    d->next_us = av_add_stable(AV_TIME_BASE_Q, out->pts_us, time_base, duration);
    d->hardware = src->format == VIDEO_FORMAT;
#ifdef _WIN32
    // Only borrow from the existing array. Allow for the DPB, reordering,
    // the current output, one scan candidate and decoder working surfaces.
    d->rewind_slots = d->hardware;
    if (d->hardware && src->hw_frames_ctx && !(src->flags & AV_FRAME_FLAG_INTERLACED)) {
        const AVCodecContext *c = d->codec;
        const AVHWFramesContext *pool = (const AVHWFramesContext *)src->hw_frames_ctx->data;
        int reorder = FFMAX(c->has_b_frames, d->stream->codecpar->video_delay);
        // One picture can still be the scan candidate when the next
        // output arrives. Count both in addition to the reference set.
        int room = pool->initial_pool_size - 2;
        if (c->codec_id == AV_CODEC_ID_H264 && c->refs > 0 && c->refs <= 16 && reorder <= 16) {
            // Without reordering, leave at least two reference surfaces.
            // Always leave another two free for changes in the reference set.
            int min_refs = reorder == 0 ? 2 : 4;
            int reserved = FFMAX(min_refs, c->refs + reorder) + 2;
            d->rewind_slots = av_clip(room - reserved, 0, reorder == 0 ? 14 : 12);
        } else if (c->codec_id == AV_CODEC_ID_HEVC &&
                   ((c->profile == AV_PROFILE_HEVC_MAIN_10 && pool->sw_format == AV_PIX_FMT_P010) ||
                    (c->profile == AV_PROFILE_HEVC_MAIN && pool->sw_format == AV_PIX_FMT_NV12))) {
            int compact_dpb = small_hevc_dpb(c->level, src->width, src->height) && reorder <= 6;
            // On UHD Main 10 the scan can borrow otherwise unused DPB
            // slots. Check actual pool pressure before every dependency.
            // Single jumps are still capped at six in vcat_rewind_slots.
            if (compact_dpb && c->profile == AV_PROFILE_HEVC_MAIN_10 &&
                !d->pool_limited && c->hw_frames_ctx && pool->initial_pool_size >= 20 &&
                c->hw_frames_ctx->data == src->hw_frames_ctx->data)
                d->rewind_slots = 15;
            else
                d->rewind_slots = av_clip(room - (compact_dpb ? 6 : 16), 0, 12);
        } else if (c->codec_id == AV_CODEC_ID_VP9) {
            // Several VP9 reference slots can point at the same picture.
            // Only a restartable scan may try to use that space. Once
            // constrained, reserve all eight slots for the rest of the file.
            if (d->pool_limited)
                d->rewind_slots = av_clip(room - 8, 0, 4);
            else if (d->surface_count)
                d->rewind_slots = av_clip(room - 1, 0, 11);
            else
                d->rewind_slots = av_clip(room - 3, 0, 9);
        }
    }
#endif
    return 1;
}

enum VideoOutput { TIMESTAMP_ONLY, DISPLAY_FRAME, THUMBNAIL_START, DEPENDENCY_FRAME };

#ifdef _WIN32
static int flexible_pool(const Input *d) {
    return d->hardware && !d->pool_limited && d->codec->hw_frames_ctx &&
           (d->codec->codec_id == AV_CODEC_ID_VP9 ||
            vcat_rewind_slots(d, 1) > 12);
}

// Make room for the next dependency before submitting another packet.
int vcat_dependency_pool_full(const Input *d) {
    if (!flexible_pool(d))
        return 0;
    return pool_full(d->codec);
}
#else
int vcat_dependency_pool_full(const Input *d) {
    (void)d;
    return 0;
}
#endif

int vcat_video(Input *d, VideoFrame *out, enum VideoOutput output, int64_t before_us) {
#ifdef _WIN32
    int expanded = output == DEPENDENCY_FRAME && flexible_pool(d);
    if (expanded && !d->recycle_count && vcat_dependency_pool_full(d)) {
        d->pool_limited = 1;
        d->rewind_slots = 0;
        return AVERROR(ENOMEM);
    }
#endif
    int ret = read_video(d, out, before_us);
#ifdef _WIN32
    if (ret < 0 && expanded) {
        // A packet may also produce hidden reference pictures.
        d->pool_limited = 1;
        d->rewind_slots = 0;
    }
#endif
    if (ret <= 0)
        return ret;
    AVFrame *src = d->frame;
    if (output != DISPLAY_FRAME && output != DEPENDENCY_FRAME) {
        if (output == TIMESTAMP_ONLY)
            av_frame_unref(src);
        return 1;
    }
    AVFrame *owner = out->owner = av_frame_alloc();
    if (!owner)
        return AVERROR(ENOMEM);

    out->width = src->width;
    out->height = src->height;
    int hdr = video_color_defaults(d);
    out->color_space = src->colorspace;
    out->color_range = src->color_range;
    out->color_trc = src->color_trc;
    out->color_primaries = src->color_primaries;
    out->peak_nits = hdr ? hdr_peak_nits(d) : 0;
    AVRational sar = av_guess_sample_aspect_ratio(d->file, d->stream, src);
    out->sar_num = sar.num;
    out->sar_den = sar.den;

    if (d->hardware) {
        av_frame_move_ref(owner, src);
#ifdef _WIN32
        out->texture = owner->data[0];
        out->index = (uint32_t)(uintptr_t)owner->data[1];
#else
        // FFmpeg's AVFrame holds a +1 reference on the pixel buffer.
        // Read the actual storage range; streams need not signal it.
        CVPixelBufferRef buffer = (CVPixelBufferRef)owner->data[3];
        if (!buffer)
            return AVERROR_INVALIDDATA;
        switch (CVPixelBufferGetPixelFormatType(buffer)) {
        case kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange:
        case kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange:
            out->color_range = AVCOL_RANGE_MPEG;
            break;
        case kCVPixelFormatType_420YpCbCr8BiPlanarFullRange:
        case kCVPixelFormatType_420YpCbCr10BiPlanarFullRange:
            out->color_range = AVCOL_RANGE_JPEG;
            break;
        default:
            return AVERROR(ENOSYS);
        }
        out->texture = buffer;
#endif
    } else {
        // Preserve HDR precision at the same 4 bytes/pixel as BGRA8. Keep the
        // source transfer curve so both decode paths use the same GPU EETF.
        ret = to_rgb(d, owner, hdr ? AV_PIX_FMT_X2BGR10LE : AV_PIX_FMT_BGRA, 0);
        if (hdr && ret < 0 && ret != AVERROR(ENOMEM)) {
            av_frame_unref(owner);
            ret = to_rgb(d, owner, AV_PIX_FMT_BGRA, 0);
        }
        av_frame_unref(src);
        if (ret < 0)
            return ret;
        out->rgb10 = owner->format == AV_PIX_FMT_X2BGR10LE;
        out->bytes = owner->data[0];
        out->len = (size_t)owner->linesize[0] * owner->height;
    }
    return 1;
}

#ifdef _WIN32
int vcat_recycling_video(Input *d, VideoFrame *out, VideoFrame **frames, size_t count,
                         enum VideoOutput output, int64_t before_us) {
    // A packet may release an internal reference before asking for a
    // surface. With individual slices tracked, check at get_buffer2.
    // Other dependency scans keep the conservative pre-submit check.
    if (output == DEPENDENCY_FRAME && (!d->surface_count || d->pool_limited)) {
        while (count && vcat_dependency_pool_full(d)) {
            recycle_output(*frames++);
            count--;
        }
        return vcat_video(d, out, output, before_us);
    }
    d->recyclable = frames;
    d->recycle_count = count;
    int ret = vcat_video(d, out, output, before_us);
    d->recycle_count = 0;
    d->recyclable = NULL;
    return ret;
}
#else
int vcat_recycling_video(Input *d, VideoFrame *out, VideoFrame **frames, size_t count,
                         enum VideoOutput output, int64_t before_us) {
    (void)frames;
    (void)count;
    return vcat_video(d, out, output, before_us);
}
#endif

// THUMBNAIL_START left the seek anchor in d->frame. Keep only one preceding
// frame for EOF, then scale the selected frame straight to its preview size.
int vcat_thumbnail(Input *d, VideoFrame *out, int64_t target_us) {
    AVFrame *owner = out->owner = av_frame_alloc();
    if (!owner)
        return AVERROR(ENOMEM);
    while (out->pts_us < target_us) {
        av_frame_unref(owner);
        av_frame_move_ref(owner, d->frame);
        int ret = read_video(d, out, 0);
        if (ret < 0)
            return ret;
        if (!ret) {
            av_frame_move_ref(d->frame, owner);
            break;
        }
    }
    av_frame_unref(owner);
    video_color_defaults(d);
    int ret = to_rgb(d, owner, AV_PIX_FMT_BGRA, 1);
    av_frame_unref(d->frame);
    if (ret < 0)
        return ret;
    out->width = owner->width;
    out->height = owner->height;
    out->bytes = owner->data[0];
    out->len = (size_t)owner->linesize[0] * owner->height;
    return 1;
}

int vcat_audio(Input *d, unsigned mask, int64_t *pts_us, const float **data) {
    for (;;) {
        int got = receive(d, 0);
        if (got < 0)
            return got;
        if (!got && !swr_is_initialized(d->resample))
            return 0;

        AVFrame *src = got ? d->frame : NULL;
#if LIBAVFORMAT_VERSION_MAJOR == 62
        // FFmpeg 8 may return a full AAC frame at the end of an MP4 even
        // when its edit list ends partway through the frame. The packet
        // duration depends on the muxer. Trim on the track's sample clock
        // before resampling so the filter still drains the real tail.
        const AVStream *s = d->stream;
        if (src && d->codec->codec_id == AV_CODEC_ID_AAC && src->pts != AV_NOPTS_VALUE &&
            s->start_time != AV_NOPTS_VALUE && s->duration > 0 &&
            s->time_base.num == 1 && s->time_base.den == src->sample_rate) {
            int64_t left = av_sat_sub64(av_sat_add64(s->start_time, s->duration), src->pts);
            if (left > 0 && left < src->nb_samples && av_match_name("mov", d->file->iformat->name))
                src->nb_samples = (int)left;
        }
#endif
        // When a container only stores a channel count, swresample infers a
        // layout on init. Normalize here too, or each packet appears to change
        // the layout and resetting the filter drops its delayed samples.
        if (src && src->ch_layout.order == AV_CHANNEL_ORDER_UNSPEC)
            av_channel_layout_default(&src->ch_layout, src->ch_layout.nb_channels);
        AVFrame *dst = d->audio;
        av_frame_unref(dst);
        dst->format = AV_SAMPLE_FMT_FLT;
        dst->sample_rate = d->rate;
        if (av_channel_layout_from_mask(&dst->ch_layout, mask) < 0 ||
            dst->ch_layout.nb_channels > 8)
            return AVERROR(EINVAL);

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
        if (dst->format != AV_SAMPLE_FMT_FLT || dst->ch_layout.order != AV_CHANNEL_ORDER_NATIVE ||
            dst->ch_layout.u.mask != mask)
            return AVERROR_INVALIDDATA;
        if (!dst->nb_samples && got)
            continue;
        d->next_us = av_sat_add64(*pts_us, av_rescale(dst->nb_samples, AV_TIME_BASE, d->rate));
        *data = (const float *)dst->data[0];
        return dst->nb_samples;
    }
}
