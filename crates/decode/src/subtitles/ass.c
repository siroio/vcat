// The graph contains only a reusable transparent canvas. Video surfaces never
// enter libavfilter. The worker submits media timestamps, including reverse seeks.
#include <stdio.h>
#include <string.h>
#include <libavfilter/avfilter.h>
#include <libavfilter/buffersink.h>
#include <libavfilter/buffersrc.h>
#include <libavutil/opt.h>

typedef struct AssCanvas {
    AVFilterGraph *graph;
    AVFilterContext *source, *ass, *sink;
    AVFrame *frame;
    uint8_t *blank;
    int width, height;
} AssCanvas;

void vcat_ass_free(AssCanvas *a) {
    if (!a) return;
    av_frame_free(&a->frame);
    av_free(a->blank);
    avfilter_graph_free(&a->graph);
    av_free(a);
}

int vcat_ass_open(AssCanvas **out, const char *script, int width, int height) {
    if (width <= 0 || height <= 0 || width > 4096 || height > 4096)
        return AVERROR(EINVAL);
    const AVFilter *source = avfilter_get_by_name("buffer");
    const AVFilter *sink = avfilter_get_by_name("buffersink");
    const AVFilter *ass = avfilter_get_by_name("ass");
    if (!source || !ass || !sink) return AVERROR_FILTER_NOT_FOUND;
    AssCanvas *a = *out = av_mallocz(sizeof(*a));
    if (!a) return AVERROR(ENOMEM);
    a->graph = avfilter_graph_alloc();
    a->frame = av_frame_alloc();
    a->width = width;
    a->height = height;
    a->blank = av_mallocz(width * 4);
    if (!a->graph || !a->frame || !a->blank) return AVERROR(ENOMEM);
    a->graph->nb_threads = 1;
    char args[128];
    snprintf(args, sizeof(args), "video_size=%dx%d:pix_fmt=bgra:time_base=1/1000:pixel_aspect=1/1:colorspace=gbr:range=pc",
             width, height);
    int ret = avfilter_graph_create_filter(&a->source, source, "canvas", args, NULL, a->graph);
    if (ret < 0) return ret;
    a->ass = avfilter_graph_alloc_filter(a->graph, ass, "ass");
    if (!a->ass) return AVERROR(ENOMEM);
    // Set script as an option directly. ASS overrides, commas and Japanese
    // text must never be parsed as graph syntax or passed through a shell.
    ret = av_opt_set(a->ass, "script", script, AV_OPT_SEARCH_CHILDREN);
    if (ret < 0) return ret;
    ret = av_opt_set_int(a->ass, "alpha", 1, AV_OPT_SEARCH_CHILDREN);
    if (ret < 0) return ret;
    ret = avfilter_init_str(a->ass, NULL);
    if (ret < 0) return ret;
    ret = avfilter_graph_create_filter(&a->sink, sink, "output", NULL, NULL, a->graph);
    if (ret < 0) return ret;
    ret = avfilter_link(a->source, 0, a->ass, 0);
    if (ret < 0) return ret;
    ret = avfilter_link(a->ass, 0, a->sink, 0);
    if (ret < 0) return ret;
    ret = avfilter_graph_config(a->graph, NULL);
    if (ret < 0) return ret;
    a->frame->width = width;
    a->frame->height = height;
    a->frame->format = AV_PIX_FMT_BGRA;
    a->frame->colorspace = AVCOL_SPC_RGB;
    a->frame->color_range = AVCOL_RANGE_JPEG;
    return av_frame_get_buffer(a->frame, 0);
}

// Swap a bounded window of dialogue without reinitializing DirectWrite.
int vcat_ass_update(AssCanvas *a, const char *script) {
    return avfilter_process_command(a->ass, "script", script, NULL, 0, 0);
}

int vcat_ass_render(AssCanvas *a, int64_t ms, unsigned *box, const uint8_t **pixels, int *pitch) {
    AVFrame *f = a->frame;
    int ret = av_frame_make_writable(f);
    if (ret < 0) return ret;
    f->pts = ms;
    memset(f->data[0], 0, (size_t)f->linesize[0] * a->height);
    // Ownership moves to the graph and immediately back. No extra reference
    // keeps libass from drawing in place on the next request.
    ret = av_buffersrc_add_frame(a->source, f);
    if (ret < 0) return ret;
    ret = av_buffersink_get_frame(a->sink, f);
    if (ret < 0) return ret;
    if (f->format != AV_PIX_FMT_BGRA || f->width != a->width || f->height != a->height ||
        f->linesize[0] < a->width * 4) return AVERROR_INVALIDDATA;
    int left = a->width, top = a->height, right = 0, bottom = 0;
    for (int y = 0; y < a->height; ++y) {
        const uint8_t *row = f->data[0] + (size_t)y * f->linesize[0];
        if (!memcmp(row, a->blank, a->width * 4)) continue;
        int x = 0;
        while (x < a->width && !row[x * 4 + 3]) x++;
        if (x == a->width) continue;
        left = FFMIN(left, x);
        top = FFMIN(top, y);
        x = a->width;
        while (x > right && !row[x * 4 - 1]) x--;
        right = FFMAX(right, x);
        bottom = y + 1;
    }
    if (!bottom) return 0;
    box[0] = left; box[1] = top;
    box[2] = right - left; box[3] = bottom - top;
    *pitch = f->linesize[0];
    *pixels = f->data[0] + (size_t)top * *pitch + left * 4;
    return 1;
}
