// Independent demuxer for a selected subtitle stream. The playback decoder never
// shares a seek cursor or FFmpeg objects with the subtitle worker.
#include <limits.h>
#include <libavformat/avformat.h>
#include <libavcodec/avcodec.h>
#include <libavcodec/codec_desc.h>
#include <libavutil/intreadwrite.h>

typedef struct SubInput {
    AVFormatContext *file;
    AVCodecContext *codec;
    AVStream *video;
    AVStream *stream;
    AVPacket *packet;
    AVSubtitle sub;
    unsigned rect;
    int kind;
    int64_t origin_us;
    int64_t start_us, end_us;
} SubInput;

enum { SUB_TEXT = 1, SUB_ASS, SUB_BITMAP };

static int subtitle_kind(AVStream *stream) {
    const AVCodecParameters *par = stream->codecpar;
    if (par->codec_type != AVMEDIA_TYPE_SUBTITLE || !avcodec_find_decoder(par->codec_id))
        return 0;
    if (par->codec_id == AV_CODEC_ID_ASS || par->codec_id == AV_CODEC_ID_SSA)
        return SUB_ASS;
    if (par->codec_id == AV_CODEC_ID_DVD_SUBTITLE || par->codec_id == AV_CODEC_ID_HDMV_PGS_SUBTITLE)
        return SUB_BITMAP;
    const AVCodecDescriptor *desc = avcodec_descriptor_get(par->codec_id);
    return desc && (desc->props & AV_CODEC_PROP_TEXT_SUB) ? SUB_TEXT : 0;
}

void vcat_sub_close(SubInput *s) {
    if (!s) return;
    avsubtitle_free(&s->sub);
    av_packet_free(&s->packet);
    avcodec_free_context(&s->codec);
    avformat_close_input(&s->file);
    av_free(s);
}

int vcat_sub_open(SubInput **out, const char *path, const char *format) {
    const AVInputFormat *fmt = format ? av_find_input_format(format) : NULL;
    if (format && !fmt) return AVERROR_DEMUXER_NOT_FOUND;
    SubInput *s = *out = av_mallocz(sizeof(*s));
    if (!s) return AVERROR(ENOMEM);
    AVDictionary *opts = NULL;
    av_dict_set(&opts, "protocol_whitelist", "file", 0);
    int ret = avformat_open_input(&s->file, path, fmt, &opts);
    av_dict_free(&opts);
    if (ret < 0) return ret;
    // Standalone subtitle timestamps refer directly to the media timeline.
    if (!format) {
        // Most files advertise all streams in the header. Avoid a second
        // full probing pass when no subtitle track is available.
        if (!(s->file->ctx_flags & AVFMTCTX_NOHEADER)) {
            unsigned i = 0;
            while (i < s->file->nb_streams && !subtitle_kind(s->file->streams[i])) i++;
            if (i == s->file->nb_streams) return 0;
        }
        ret = avformat_find_stream_info(s->file, NULL);
        if (ret < 0) return ret;
        int video = av_find_best_stream(s->file, AVMEDIA_TYPE_VIDEO, -1, -1, NULL, 0);
        if (video < 0) return video;
        s->video = s->file->streams[video];
        if (s->video->start_time != AV_NOPTS_VALUE)
            s->origin_us = av_rescale_q(s->video->start_time, s->video->time_base, AV_TIME_BASE_Q);
        else if (s->file->start_time != AV_NOPTS_VALUE)
            s->origin_us = s->file->start_time;
    }
    return 0;
}

// Return the next stream index plus one; zero ends enumeration.
int vcat_sub_track(SubInput *s, unsigned from, const char **language,
                   const char **title, const char **codec, int *preferred, int *kind) {
    for (unsigned i = from; i < s->file->nb_streams; i++) {
        AVStream *st = s->file->streams[i];
        *kind = subtitle_kind(st);
        if (!*kind) continue;
        const AVDictionaryEntry *lang = av_dict_get(st->metadata, "language", NULL, 0);
        const AVDictionaryEntry *name = av_dict_get(st->metadata, "title", NULL, 0);
        *language = lang ? lang->value : "";
        *title = name ? name->value : "";
        *codec = avcodec_get_name(st->codecpar->codec_id);
        *preferred = !!(st->disposition & AV_DISPOSITION_DEFAULT);
        return (int)i + 1;
    }
    return 0;
}

int vcat_sub_select(SubInput *s, unsigned index) {
    if (index >= s->file->nb_streams || s->codec) return AVERROR(EINVAL);
    AVStream *st = s->file->streams[index];
    s->kind = subtitle_kind(st);
    if (!s->kind) return AVERROR_DECODER_NOT_FOUND;
    const AVCodec *codec = avcodec_find_decoder(st->codecpar->codec_id);
    s->stream = st;
    s->packet = av_packet_alloc();
    s->codec = avcodec_alloc_context3(codec);
    if (!s->packet || !s->codec) return AVERROR(ENOMEM);
    int ret = avcodec_parameters_to_context(s->codec, st->codecpar);
    if (ret < 0) return ret;
    s->codec->pkt_timebase = st->time_base;
    for (unsigned i = 0; i < s->file->nb_streams; ++i) {
        AVStream *other = s->file->streams[i];
        if (other != st && other != s->video) other->discard = AVDISCARD_ALL;
    }
    ret = avcodec_open2(s->codec, codec, NULL);
    return ret < 0 ? ret : s->kind;
}

// Borrow the script header and optional font attachments while the selected
// track is open. Never use container-supplied attachment names as paths.
int vcat_sub_header(SubInput *s, const uint8_t **data) {
    *data = s->codec->subtitle_header;
    return s->codec->subtitle_header_size;
}

int vcat_sub_font(SubInput *s, unsigned from, const uint8_t **data, int *size) {
    for (unsigned i = from; i < s->file->nb_streams; ++i) {
        const AVCodecParameters *p = s->file->streams[i]->codecpar;
        if (p->codec_type != AVMEDIA_TYPE_ATTACHMENT || !p->extradata || p->extradata_size <= 0)
            continue;
        if (p->codec_id != AV_CODEC_ID_TTF && p->codec_id != AV_CODEC_ID_OTF) continue;
        *data = p->extradata;
        *size = p->extradata_size;
        return (int)i + 1;
    }
    return 0;
}

int vcat_sub_seek(SubInput *s, int64_t position_us) {
    if (!s->video || !s->codec) return AVERROR(EINVAL);
    const int64_t target = av_rescale_q_rnd(av_sat_add64(position_us, s->origin_us),
                                            AV_TIME_BASE_Q, s->video->time_base, AV_ROUND_DOWN);
    int ret = av_seek_frame(s->file, s->video->index, target, AVSEEK_FLAG_BACKWARD);
    if (ret < 0) return ret;
    avcodec_flush_buffers(s->codec);
    av_packet_unref(s->packet);
    avsubtitle_free(&s->sub);
    s->rect = 0;
    return 0;
}

// 0 = EOF, 1 = demux position, 2 = plain text, 3 = ASS, 4 = bitmap display
// set (zero rectangles means clear). Borrowed data survives until read/seek.
int vcat_sub_next(SubInput *s, int64_t *start, int64_t *end, const char **text) {
    if (!s->codec || !s->packet) return AVERROR(EINVAL);
    for (;;) {
        while (s->rect < s->sub.num_rects) {
            AVSubtitleRect *r = s->sub.rects[s->rect++];
            *start = s->start_us;
            *end = s->end_us;
            if (r->text) { *text = r->text; return 2; }
            if (r->ass) { *text = r->ass; return 3; }
        }
        avsubtitle_free(&s->sub);
        s->rect = 0;
        AVPacket *p = s->packet;
        av_packet_unref(p);
        int ret = av_read_frame(s->file, p);
        if (ret == AVERROR_EOF) return 0;
        if (ret < 0) return ret;
        AVStream *st = s->file->streams[p->stream_index];
        int64_t ts = p->pts != AV_NOPTS_VALUE ? p->pts : p->dts;
        int64_t pts = ts == AV_NOPTS_VALUE ? AV_NOPTS_VALUE :
            av_sat_sub64(av_rescale_q(ts, st->time_base, AV_TIME_BASE_Q), s->origin_us);
        if (st == s->video) {
            if (pts == AV_NOPTS_VALUE) continue;
            *start = pts;
            return 1;
        }
        if (st != s->stream || !p->size) continue;
        int got = 0;
        ret = avcodec_decode_subtitle2(s->codec, &s->sub, &got, p);
        if (ret < 0) return ret;
        if (!got) continue;
        // A PGS display set can span packets. Only the composition segment
        // needs a timestamp. The decoder carries it through the END segment.
        if (s->sub.pts != AV_NOPTS_VALUE)
            pts = av_sat_sub64(s->sub.pts, s->origin_us);
        if (pts == AV_NOPTS_VALUE) {
            avsubtitle_free(&s->sub);
            continue;
        }
        s->start_us = av_sat_add64(pts, (int64_t)s->sub.start_display_time * 1000);
        int64_t duration = av_rescale_q(p->duration, st->time_base, AV_TIME_BASE_Q);
        if (s->sub.end_display_time > s->sub.start_display_time &&
            s->sub.end_display_time != UINT32_MAX)
            duration = (int64_t)s->sub.end_display_time * 1000;
        if (s->kind == SUB_BITMAP) {
            if (s->sub.num_rects > 64) return AVERROR_INVALIDDATA;
            s->rect = s->sub.num_rects;
            *start = s->start_us;
            *end = duration > 0 ? av_sat_add64(pts, duration) : INT64_MAX;
            return 4;
        }
        // Some text formats do not carry an explicit duration.
        s->end_us = duration > 0 ? av_sat_add64(pts, duration) : av_sat_add64(s->start_us, 3000000);
    }
}

// Query the union, then composite exactly that many premultiplied BGRA pixels
// into Rust-owned storage. DVD and PGS both use native-endian ARGB palettes.
int vcat_sub_bitmap(SubInput *s, unsigned *box, uint8_t *out, size_t bytes) {
    if (!s->sub.num_rects) return 0;
    int left = INT_MAX, top = INT_MAX, right = 0, bottom = 0;
    for (unsigned n = 0; n < s->sub.num_rects; ++n) {
        const AVSubtitleRect *r = s->sub.rects[n];
        if (r->type != SUBTITLE_BITMAP || !r->data[0] || !r->data[1] ||
            r->nb_colors <= 0 || r->nb_colors > 256 || r->linesize[0] < r->w ||
            r->x < 0 || r->y < 0 || r->w <= 0 || r->h <= 0 ||
            r->x > 16384 - r->w || r->y > 16384 - r->h)
            return AVERROR_INVALIDDATA;
        left = FFMIN(left, r->x);
        top = FFMIN(top, r->y);
        right = FFMAX(right, r->x + r->w);
        bottom = FFMAX(bottom, r->y + r->h);
    }
    int cw = s->codec->width, ch = s->codec->height;
    if (cw <= 0 || ch <= 0) {
        cw = s->video ? s->video->codecpar->width : 720;
        ch = s->video ? s->video->codecpar->height : (bottom > 480 ? 576 : 480);
    }
    int w = right - left, h = bottom - top;
    if (right > cw || bottom > ch || cw > 16384 || ch > 16384 ||
        (int64_t)w * h > 4096 * 2160) return AVERROR_INVALIDDATA;
    box[0] = left; box[1] = top;
    box[2] = w; box[3] = h;
    box[4] = cw; box[5] = ch;
    if (!out) return 1;
    if (bytes != (size_t)w * h * 4) return AVERROR(EINVAL);
    for (unsigned n = 0; n < s->sub.num_rects; ++n) {
        const AVSubtitleRect *r = s->sub.rects[n];
        for (int y = 0; y < r->h; ++y) {
            const uint8_t *src = r->data[0] + (size_t)y * r->linesize[0];
            uint8_t *dst = out + ((size_t)(y + r->y - top) * w + (r->x - left)) * 4;
            for (int x = 0; x < r->w; ++x, dst += 4) {
                if (src[x] >= r->nb_colors) continue;
                unsigned argb = AV_RN32(r->data[1] + src[x] * 4);
                unsigned a = argb >> 24;
                if (!a) continue;
                for (int c = 0; c < 3; ++c) {
                    unsigned color = (argb >> (8 * c)) & 255;
                    dst[c] = (uint8_t)((color * a + dst[c] * (255 - a) + 127) / 255);
                }
                dst[3] = (uint8_t)(a + (dst[3] * (255 - a) + 127) / 255);
            }
        }
    }
    return 1;
}
