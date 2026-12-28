// abuffer -> atempo [-> atempo] -> abuffersink. Input and output both use
// packed floats at the device rate. Only the number of samples changes.
#include <stdio.h>
#include <string.h>
#include <libavfilter/avfilter.h>
#include <libavfilter/buffersink.h>
#include <libavfilter/buffersrc.h>
#include <libavutil/opt.h>

typedef struct Tempo {
    AVFilterGraph *graph;
    AVFilterContext *source;
    AVFilterContext *sink;
    AVFrame *frame;
    int rate;
    unsigned mask;
    int64_t sent;
} Tempo;

void vcat_tempo_free(Tempo *t) {
    if (!t)
        return;
    av_frame_free(&t->frame);
    avfilter_graph_free(&t->graph);
    av_free(t);
}

static int add_stage(Tempo *t, AVFilterContext **previous, const char *name, double factor) {
    const AVFilter *filter = avfilter_get_by_name("atempo");
    if (!filter)
        return AVERROR_FILTER_NOT_FOUND;
    AVFilterContext *stage = avfilter_graph_alloc_filter(t->graph, filter, name);
    if (!stage)
        return AVERROR(ENOMEM);
    int ret = av_opt_set_double(stage, "tempo", factor, AV_OPT_SEARCH_CHILDREN);
    if (ret < 0)
        return ret;
    ret = avfilter_init_str(stage, NULL);
    if (ret < 0)
        return ret;
    ret = avfilter_link(*previous, 0, stage, 0);
    *previous = stage;
    return ret;
}

int vcat_tempo_open(Tempo **out, int rate, double speed, unsigned mask) {
    Tempo *t = *out = av_mallocz(sizeof(*t));
    if (!t)
        return AVERROR(ENOMEM);
    t->rate = rate;
    t->mask = mask;
    t->graph = avfilter_graph_alloc();
    t->frame = av_frame_alloc();
    if (!t->graph || !t->frame)
        return AVERROR(ENOMEM);
    t->graph->nb_threads = 1;
    const AVFilter *source = avfilter_get_by_name("abuffer");
    const AVFilter *sink = avfilter_get_by_name("abuffersink");
    if (!source || !sink)
        return AVERROR_FILTER_NOT_FOUND;
    char args[128];
    snprintf(args, sizeof(args), "sample_rate=%d:time_base=1/%d:sample_fmt=flt:channel_layout=0x%x", rate, rate, mask);
    int ret = avfilter_graph_create_filter(&t->source, source, "input", args, NULL, t->graph);
    if (ret < 0)
        return ret;
    AVFilterContext *previous = t->source;
    // Keep each factor within [0.5, 2] so atempo overlaps audio windows
    // even at the fastest speeds.
    if (speed < 0.5 || speed > 2.0) {
        double factor = speed < 0.5 ? 0.5 : 2.0;
        ret = add_stage(t, &previous, "first", factor);
        if (ret < 0)
            return ret;
        speed /= factor;
    }
    ret = add_stage(t, &previous, "last", speed);
    if (ret < 0)
        return ret;
    ret = avfilter_graph_create_filter(&t->sink, sink, "output", NULL, NULL, t->graph);
    if (ret < 0)
        return ret;
    ret = avfilter_link(previous, 0, t->sink, 0);
    if (ret < 0)
        return ret;
    return avfilter_graph_config(t->graph, NULL);
}

int vcat_tempo_push(Tempo *t, const float *samples, int count) {
    if (!samples)
        return av_buffersrc_add_frame_flags(t->source, NULL, 0);
    AVFrame *f = t->frame;
    av_frame_unref(f);
    f->format = AV_SAMPLE_FMT_FLT;
    f->sample_rate = t->rate;
    f->nb_samples = count;
    f->pts = t->sent;
    if (av_channel_layout_from_mask(&f->ch_layout, t->mask) < 0)
        return AVERROR(EINVAL);
    int ret = av_frame_get_buffer(f, 0);
    if (ret < 0)
        return ret;
    memcpy(f->data[0], samples, (size_t)count * f->ch_layout.nb_channels * sizeof(float));
    t->sent += count;
    return av_buffersrc_add_frame_flags(t->source, f, 0);
}

int vcat_tempo_pull(Tempo *t, const float **samples) {
    AVFrame *f = t->frame;
    av_frame_unref(f);
    int ret = av_buffersink_get_frame(t->sink, f);
    if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF)
        return 0;
    if (ret < 0)
        return ret;
    if (f->format != AV_SAMPLE_FMT_FLT || f->ch_layout.order != AV_CHANNEL_ORDER_NATIVE ||
        f->ch_layout.u.mask != t->mask || f->sample_rate != t->rate)
        return AVERROR_INVALIDDATA;
    *samples = (const float *)f->data[0];
    return f->nb_samples;
}
