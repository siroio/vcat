// Stock FFmpeg 8 does not support the in-memory "script" ASS filter option.
// Feed the same bounded script to libass, sharing its font cache over seeks.
#include <ass/ass.h>
#include <string.h>
#include <libavutil/error.h>
#include <libavutil/mem.h>

typedef struct AssCanvas {
    ASS_Library *library;
    ASS_Renderer *renderer;
    ASS_Track *track;
    int width, height;
    uint8_t *pixels;
    unsigned capacity;
} AssCanvas;

void vcat_ass_free(AssCanvas *a) {
    if (!a) return;
    if (a->track) ass_free_track(a->track);
    if (a->renderer) ass_renderer_done(a->renderer);
    if (a->library) ass_library_done(a->library);
    av_free(a->pixels);
    av_free(a);
}

int vcat_ass_update(AssCanvas *a, const char *script) {
    // ass_read_memory takes a mutable buffer. The original Rust script can
    // still be shared with another renderer or a pending subtitle update.
    char *copy = av_strdup(script);
    if (!copy) return AVERROR(ENOMEM);
    ASS_Track *track = ass_read_memory(a->library, copy, strlen(copy), NULL);
    av_free(copy);
    if (!track) return AVERROR_INVALIDDATA;
    if (a->track) ass_free_track(a->track);
    a->track = track;
    return 0;
}

int vcat_ass_open(AssCanvas **out, const char *script, int width, int height) {
    if (width <= 0 || height <= 0 || width > 4096 || height > 4096)
        return AVERROR(EINVAL);
    AssCanvas *a = *out = av_mallocz(sizeof(*a));
    if (!a) return AVERROR(ENOMEM);
    a->width = width;
    a->height = height;
    a->library = ass_library_init();
    if (!a->library) return AVERROR(ENOMEM);
    ass_set_extract_fonts(a->library, 1);
    int ret = vcat_ass_update(a, script);
    if (ret < 0) return ret;
    a->renderer = ass_renderer_init(a->library);
    if (!a->renderer) return AVERROR(ENOMEM);
    ass_set_frame_size(a->renderer, width, height);
    ass_set_storage_size(a->renderer, width, height);
    ass_set_cache_limits(a->renderer, 0, 16);
    ass_set_fonts(a->renderer, NULL, "Hiragino Sans", ASS_FONTPROVIDER_AUTODETECT, NULL, 1);
    return 0;
}

// ASS colors use inverse alpha in the low byte. Compose masks in order
// into the premultiplied BGRA format consumed by both renderers.
static void blend(uint8_t *dst, int stride, const ASS_Image *img) {
    unsigned opacity = 255 - (img->color & 255);
    unsigned b = (img->color >> 8) & 255;
    unsigned g = (img->color >> 16) & 255;
    unsigned r = img->color >> 24;
    for (int y = 0; y < img->h; ++y) {
        const uint8_t *mask = img->bitmap + (size_t)y * img->stride;
        uint8_t *p = dst + (size_t)y * stride;
        for (int x = 0; x < img->w; ++x, p += 4) {
            unsigned alpha = (mask[x] * opacity + 127) / 255;
            if (!alpha) continue;
            unsigned rest = 255 - alpha;
            p[0] = (b * alpha + p[0] * rest + 127) / 255;
            p[1] = (g * alpha + p[1] * rest + 127) / 255;
            p[2] = (r * alpha + p[2] * rest + 127) / 255;
            p[3] = alpha + (p[3] * rest + 127) / 255;
        }
    }
}

int vcat_ass_render(AssCanvas *a, int64_t ms, unsigned *box, const uint8_t **pixels, int *pitch) {
    ASS_Image *images = ass_render_frame(a->renderer, a->track, ms, NULL);
    // libass clips masks to the canvas. Size the reusable allocation to the
    // union of their rectangles instead of clearing a full video-sized frame.
    int left = a->width, top = a->height, right = 0, bottom = 0;
    for (ASS_Image *img = images; img; img = img->next) {
        if (!img->w || !img->h) continue;
        if (!img->bitmap || img->w < 0 || img->h < 0 || img->stride < img->w ||
            img->dst_x < 0 || img->dst_y < 0 || img->dst_x > a->width - img->w ||
            img->dst_y > a->height - img->h)
            return AVERROR_INVALIDDATA;
        if (img->dst_x < left) left = img->dst_x;
        if (img->dst_y < top) top = img->dst_y;
        if (img->dst_x + img->w > right) right = img->dst_x + img->w;
        if (img->dst_y + img->h > bottom) bottom = img->dst_y + img->h;
    }
    if (bottom <= top) return 0;
    int stride = (right - left) * 4;
    size_t len = (size_t)stride * (bottom - top);
    av_fast_malloc(&a->pixels, &a->capacity, len);
    if (!a->pixels) return AVERROR(ENOMEM);
    memset(a->pixels, 0, len);
    for (ASS_Image *img = images; img; img = img->next) {
        if (!img->w || !img->h) continue;
        blend(a->pixels + (size_t)(img->dst_y - top) * stride + (img->dst_x - left) * 4,
              stride, img);
    }

    // Mask rectangles can include transparent padding. Keep the coordinates
    // and return value identical to the FFmpeg filter's tight output bounds.
    int x0 = right, y0 = bottom, x1 = 0, y1 = 0;
    for (int y = top; y < bottom; ++y) {
        const uint8_t *row = a->pixels + (size_t)(y - top) * stride;
        int x = left;
        while (x < right && !row[(x - left) * 4 + 3]) ++x;
        if (x == right) continue;
        if (x < x0) x0 = x;
        if (y < y0) y0 = y;
        x = right;
        while (x > x1 && !row[(x - left) * 4 - 1]) --x;
        if (x > x1) x1 = x;
        y1 = y + 1;
    }
    if (!y1) return 0;
    box[0] = x0; box[1] = y0;
    box[2] = x1 - x0; box[3] = y1 - y0;
    *pitch = stride;
    *pixels = a->pixels + (size_t)(y0 - top) * stride + (x0 - left) * 4;
    return 1;
}
