// Independent demuxer for a selected text stream. The playback decoder never
// shares a seek cursor or FFmpeg objects with the subtitle worker.
#include <libavformat/avformat.h>
#include <libavcodec/avcodec.h>
#include <libavcodec/codec_desc.h>

typedef struct SubInput {
    AVFormatContext *file;
    AVCodecContext *codec;
    AVStream *video;
    AVStream *stream;
    AVPacket *packet;
    AVSubtitle sub;
    unsigned rect;
    int64_t origin_us;
    int64_t start_us, end_us;
} SubInput;

static int text_stream(AVStream *stream);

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
        // full probing pass when no text track is available.
        if (!(s->file->ctx_flags & AVFMTCTX_NOHEADER)) {
            unsigned i = 0;
            while (i < s->file->nb_streams && !text_stream(s->file->streams[i])) i++;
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

static int text_stream(AVStream *stream) {
    const AVCodecParameters *par = stream->codecpar;
    if (par->codec_type != AVMEDIA_TYPE_SUBTITLE) return 0;
    const AVCodecDescriptor *desc = avcodec_descriptor_get(par->codec_id);
    return desc && (desc->props & AV_CODEC_PROP_TEXT_SUB) && avcodec_find_decoder(par->codec_id);
}

// Return the next stream index plus one; zero ends enumeration.
int vcat_sub_track(SubInput *s, unsigned from, const char **language,
                   const char **title, const char **codec, int *preferred) {
    for (unsigned i = from; i < s->file->nb_streams; i++) {
        AVStream *st = s->file->streams[i];
        if (!text_stream(st)) continue;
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
    if (!text_stream(st)) return AVERROR_DECODER_NOT_FOUND;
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
    return avcodec_open2(s->codec, codec, NULL);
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

// 0 = EOF, 1 = demux position, 2 = plain text, 3 = ASS. Keep the latest
// rectangle alive until the next call so Rust can copy out the UTF-8 text.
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
        if (ts == AV_NOPTS_VALUE) continue;
        int64_t pts = av_sat_sub64(av_rescale_q(ts, st->time_base, AV_TIME_BASE_Q), s->origin_us);
        if (st == s->video) {
            *start = pts;
            return 1;
        }
        if (st != s->stream || !p->size) continue;
        int got = 0;
        ret = avcodec_decode_subtitle2(s->codec, &s->sub, &got, p);
        if (ret < 0) return ret;
        if (!got) continue;
        s->start_us = av_sat_add64(pts, (int64_t)s->sub.start_display_time * 1000);
        int64_t duration = av_rescale_q(p->duration, st->time_base, AV_TIME_BASE_Q);
        if (s->sub.end_display_time > s->sub.start_display_time &&
            s->sub.end_display_time != UINT32_MAX)
            duration = (int64_t)s->sub.end_display_time * 1000;
        // Some text formats do not carry an explicit duration.
        s->end_us = duration > 0 ? av_sat_add64(pts, duration) : av_sat_add64(s->start_us, 3000000);
    }
}
