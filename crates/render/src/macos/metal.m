// GPUI owns the parent NSView. AppKit work is confined to the main queue.
// The playback thread owns the device, texture cache, render state and queue.
#import <AppKit/AppKit.h>
#import <CoreVideo/CoreVideo.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#import <QuartzCore/CAMetalLayer.h>
#if __has_include(<QuartzCore/CAEDRMetadata.h>)
#import <QuartzCore/CAEDRMetadata.h>
#endif
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef struct {
    uint32_t y[2], uv[2], depth, full_range;
    size_t bytes;
    uint32_t shared;
} VCLayout;
_Static_assert(sizeof(VCLayout) == 40, "Layout differs from scene.rs");

// The fragment function consumes thirteen float4 values. See scene.rs.
enum { SceneBytes = 13 * 16 };
enum { TargetLayer, TargetOffscreen, TargetReadback };
enum { DrawError = -1, DrawBusy = 0, DrawAccepted = 1, DrawHidden = 2 };

@interface VCatTexture : NSObject {
@public
    id<MTLTexture> y, uv;
    CVPixelBufferRef pixel;
    VCLayout layout;
    CVMetalTextureRef yRef, uvRef;
}
@end

@implementation VCatTexture
- (void)dealloc {
    if (yRef) CFRelease(yRef);
    if (uvRef) CFRelease(uvRef);
    if (pixel) CVPixelBufferRelease(pixel);
}
@end

@interface VCatMetal : NSObject {
@public
    id<MTLDevice> device;
    id<MTLCommandQueue> queue;
    id<MTLLibrary> library;
    id<MTLTexture> offscreen;
    id<MTLRenderPipelineState> sdr, edr;
    CVMetalTextureCacheRef cache;
    size_t mappedSinceFlush;
    CAMetalLayer *layer;
    dispatch_semaphore_t slots;
    // A resize becomes visible to the worker only after its main-thread
    // transaction has installed the matching drawable size and pixel format.
    atomic_ulong requested, installed;
    atomic_bool visible, supportsEDR, failed;
    atomic_uint inFlight;
}
@property (atomic, copy) NSString *failure;
@end

@implementation VCatMetal
- (instancetype)init {
    if ((self = [super init])) {
        atomic_init(&requested, 0);
        atomic_init(&installed, 0);
        atomic_init(&visible, false);
        atomic_init(&supportsEDR, false);
        atomic_init(&failed, false);
        atomic_init(&inFlight, 0);
    }
    return self;
}
- (void)dealloc {
    if (cache) CFRelease(cache);
}
@end

@interface VCatVideoView : NSView
@property (nonatomic, weak) VCatMetal *renderer;
- (void)refresh:(NSNotification *)notification;
@end

@implementation VCatVideoView
// GPUI keeps mouse, scroll, drop and key handling for the whole stage.
- (NSView *)hitTest:(NSPoint)point { return nil; }
- (void)viewDidMoveToWindow {
    [super viewDidMoveToWindow];
    NSNotificationCenter *center = [NSNotificationCenter defaultCenter];
    [center removeObserver:self];
    if (self.window) {
        for (NSString *name in @[NSWindowDidChangeScreenNotification,
                                 NSWindowDidChangeOcclusionStateNotification,
                                 NSWindowDidMiniaturizeNotification,
                                 NSWindowDidDeminiaturizeNotification]) {
            [center addObserver:self selector:@selector(refresh:) name:name object:self.window];
        }
    }
    [self refresh:nil];
}
- (void)refresh:(NSNotification *)notification {
    VCatMetal *renderer = self.renderer;
    if (!renderer) return;
    NSWindow *window = self.window;
    atomic_store(&renderer->supportsEDR,
                 window.screen.maximumPotentialExtendedDynamicRangeColorComponentValue > 1.0);
    atomic_store(&renderer->visible, !self.hidden && !window.isMiniaturized &&
                 (window.occlusionState & NSWindowOcclusionStateVisible) != 0);
}
@end

// Only the main thread owns and resolves tokens. A late dispatch cannot
// dereference a GPUI view which has closed, even if its address is reused.
@interface VCatHost : NSObject
@property (nonatomic, weak) NSView *parent;
@property (nonatomic, strong) VCatVideoView *child;
@end
@implementation VCatHost
@end
static NSMutableDictionary<NSNumber *, VCatHost *> *hosts;

uintptr_t vcat_host_create(void *view) {
    @autoreleasepool {
        if (!view || !NSThread.isMainThread) return 0;
        static uintptr_t token = 0;
        if (!hosts) hosts = [NSMutableDictionary dictionary];
        VCatHost *host = [VCatHost new];
        host.parent = (__bridge NSView *)view;
        hosts[@(++token)] = host;
        return token;
    }
}

void vcat_host_remove(uintptr_t token) {
    @autoreleasepool {
        VCatHost *host = hosts[@(token)];
        [host.child removeFromSuperview];
        [hosts removeObjectForKey:@(token)];
    }
}

void vcat_metal_detach(void *context, uintptr_t token) {
    VCatMetal *gpu = (__bridge VCatMetal *)context;
    atomic_fetch_add(&gpu->requested, 1);
    if (!token || !gpu->layer) return;
    CAMetalLayer *layer = gpu->layer;
    dispatch_async(dispatch_get_main_queue(), ^{
        VCatHost *host = hosts[@(token)];
        if (host.child.layer == layer) {
            [host.child removeFromSuperview];
            host.child = nil;
        }
    });
}

static id<MTLRenderPipelineState> pipeline(VCatMetal *gpu, MTLPixelFormat format) {
    MTLRenderPipelineDescriptor *desc = [MTLRenderPipelineDescriptor new];
    desc.vertexFunction = [gpu->library newFunctionWithName:@"vcat_vertex"];
    desc.fragmentFunction = [gpu->library newFunctionWithName:@"vcat_fragment"];
    desc.colorAttachments[0].pixelFormat = format;
    if (!desc.vertexFunction || !desc.fragmentFunction) {
        gpu.failure = @"Metal video functions missing";
        return nil;
    }
    NSError *error = nil;
    id<MTLRenderPipelineState> result = [gpu->device newRenderPipelineStateWithDescriptor:desc error:&error];
    if (!result) gpu.failure = error.localizedDescription ?: @"Metal pipeline unavailable";
    return result;
}

int vcat_metal_available(void) {
    @autoreleasepool { return MTLCreateSystemDefaultDevice() != nil; }
}

static void message(NSString *value, char *error, size_t size) {
    snprintf(error, size, "%s", value.UTF8String ?: "Metal operation failed");
}

void *vcat_metal_create(const uint8_t *shader, size_t length, char *error, size_t size) {
    @autoreleasepool {
        VCatMetal *gpu = [VCatMetal new];
        gpu->device = MTLCreateSystemDefaultDevice();
        gpu->queue = [gpu->device newCommandQueue];
        if (!gpu->queue) {
            message(@"No Metal device or command queue available", error, size);
            return NULL;
        }
        NSError *issue = nil;
        if (length >= 4 && !memcmp(shader, "MTLB", 4)) {
            dispatch_data_t data = dispatch_data_create(shader, length, NULL, DISPATCH_DATA_DESTRUCTOR_DEFAULT);
            gpu->library = [gpu->device newLibraryWithData:data error:&issue];
        } else {
            NSString *source = [[NSString alloc] initWithBytes:shader length:length encoding:NSUTF8StringEncoding];
            gpu->library = [gpu->device newLibraryWithSource:source options:nil error:&issue];
        }
        if (!gpu->library || !(gpu->sdr = pipeline(gpu, MTLPixelFormatBGRA8Unorm))) {
            message(issue.localizedDescription ?: gpu.failure, error, size);
            return NULL;
        }
        // Non-IOSurface buffers, or a missing texture cache, use the plane
        // upload below. They need no intermediate full-resolution RGB image.
        CVMetalTextureCacheCreate(kCFAllocatorDefault,
            (__bridge CFDictionaryRef)@{(__bridge NSString *)kCVMetalTextureCacheMaximumTextureAgeKey:@0.1},
            gpu->device, NULL, &gpu->cache);
        gpu->slots = dispatch_semaphore_create(2);
        return (__bridge_retained void *)gpu;
    }
}

void vcat_metal_release(void *object) {
    @autoreleasepool { CFRelease(object); }
}

void vcat_metal_error(void *context, char *error, size_t size) {
    @autoreleasepool { message(((__bridge VCatMetal *)context).failure, error, size); }
}

void vcat_metal_memory(void *context, uint64_t *budget, uint64_t *usage) {
    VCatMetal *gpu = (__bridge VCatMetal *)context;
    *budget = gpu->device.recommendedMaxWorkingSetSize;
    *usage = gpu->device.currentAllocatedSize;
}

unsigned vcat_metal_status(void *context) {
    VCatMetal *gpu = (__bridge VCatMetal *)context;
    return (atomic_load(&gpu->failed) ? 1u : 0u)
         | (atomic_load(&gpu->supportsEDR) ? 2u : 0u)
         | (atomic_load(&gpu->visible) ? 4u : 0u)
         | (atomic_load(&gpu->inFlight) >= 2 ? 8u : 0u);
}

// Returns zero if the EDR pipeline is unavailable. The caller then requests
// the standard SDR path using the same source image.
int vcat_metal_layout(void *context, uintptr_t token, int x, int y,
                      uint32_t width, uint32_t height, float peak) {
    @autoreleasepool {
        VCatMetal *gpu = (__bridge VCatMetal *)context;
        if (peak > 0 && !gpu->edr) {
            gpu->edr = pipeline(gpu, MTLPixelFormatRGBA16Float);
            if (!gpu->edr) return 0;
        }
        if (!gpu->layer) {
            gpu->layer = [CAMetalLayer layer];
            gpu->layer.device = gpu->device;
            gpu->layer.opaque = YES;
            gpu->layer.framebufferOnly = YES;
            gpu->layer.maximumDrawableCount = 3;
            gpu->layer.allowsNextDrawableTimeout = YES;
        }
        unsigned long epoch = atomic_fetch_add(&gpu->requested, 1) + 1;
        dispatch_async(dispatch_get_main_queue(), ^{
            if (epoch != atomic_load(&gpu->requested)) return;
            VCatHost *host = hosts[@(token)];
            NSView *parent = host.parent;
            if (!parent) {
                gpu.failure = @"Video window has closed";
                atomic_store(&gpu->failed, true);
                return;
            }
            CAMetalLayer *layer = gpu->layer;
            [CATransaction begin];
            [CATransaction setDisableActions:YES];
            if (host.child.layer != layer) {
                [host.child removeFromSuperview];
                VCatVideoView *view = [[VCatVideoView alloc] initWithFrame:NSZeroRect];
                view.renderer = gpu;
                view.layer = layer;
                view.wantsLayer = YES;
                host.child = view;
                [parent addSubview:view];
            }
            VCatVideoView *view = host.child;
            view.hidden = width == 0 || height == 0;
            if (!view.hidden) {
                CGFloat scale = parent.window.backingScaleFactor ?: 1;
                NSRect bounds = parent.bounds;
                CGFloat top = parent.isFlipped ? NSMinY(bounds) + y / scale
                    : NSMaxY(bounds) - ((CGFloat)y + height) / scale;
                view.frame = NSMakeRect(NSMinX(bounds) + x / scale, top, width / scale, height / scale);
                layer.contentsScale = scale;
                layer.drawableSize = CGSizeMake(width, height);
                layer.EDRMetadata = nil;
                layer.pixelFormat = peak > 0 ? MTLPixelFormatRGBA16Float : MTLPixelFormatBGRA8Unorm;
                CGColorSpaceRef space = CGColorSpaceCreateWithName(peak > 0 ?
                    kCGColorSpaceExtendedLinearITUR_2020 : kCGColorSpaceSRGB);
                layer.colorspace = space;
                CGColorSpaceRelease(space);
                layer.wantsExtendedDynamicRangeContent = peak > 0;
                if (peak > 0) {
                    layer.EDRMetadata = [CAEDRMetadata HDR10MetadataWithMinLuminance:0
                        maxLuminance:peak opticalOutputScale:100];
                }
            }
            [view refresh:nil];
            [CATransaction commit];
            atomic_store(&gpu->installed, epoch);
        });
        return 1;
    }
}

static id<MTLTexture> upload(id<MTLDevice> device, MTLPixelFormat format,
                              uint32_t width, uint32_t height, const void *src, size_t stride) {
    if (!src) return nil;
    MTLTextureDescriptor *desc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format
        width:width height:height mipmapped:NO];
    desc.storageMode = MTLStorageModeShared;
    desc.usage = MTLTextureUsageShaderRead;
    id<MTLTexture> result = [device newTextureWithDescriptor:desc];
    [result replaceRegion:MTLRegionMake2D(0,0,width,height) mipmapLevel:0 withBytes:src bytesPerRow:stride];
    return result;
}

void *vcat_metal_rgb(void *context, const void *pixels, unsigned width, unsigned height,
                     int rgb10, VCLayout *layout) {
    @autoreleasepool {
        VCatMetal *gpu = (__bridge VCatMetal *)context;
        VCatTexture *image = [VCatTexture new];
        MTLPixelFormat format = rgb10 ? MTLPixelFormatRGB10A2Unorm : MTLPixelFormatBGRA8Unorm;
        image->y = upload(gpu->device, format, width, height, pixels, width * 4);
        if (!image->y) {
            gpu.failure = @"Metal RGB texture allocation failed";
            return NULL;
        }
        *layout = (VCLayout){ {width,height}, {0,0}, rgb10 ? 10u : 8u, 1,
            MAX(image->y.allocatedSize, (size_t)width * height * 4), 0 };
        return (__bridge_retained void *)image;
    }
}

static id<MTLTexture> plane(VCatMetal *gpu, CVPixelBufferRef source, size_t index,
                            MTLPixelFormat format, const uint32_t size[2], CVMetalTextureRef *ref) {
    if (CVMetalTextureCacheCreateTextureFromImage(kCFAllocatorDefault, gpu->cache, source, NULL,
            format, size[0], size[1], index, ref) != kCVReturnSuccess || !*ref) return nil;
    return CVMetalTextureGetTexture(*ref);
}

static VCatTexture *video_planes(VCatMetal *gpu, CVPixelBufferRef source, VCLayout *layout) {
    size_t w = layout->y[0], h = layout->y[1], cw = layout->uv[0], ch = layout->uv[1];
    size_t cost = layout->bytes;
    bool planar = cw != 0, deep = layout->depth == 10;
    MTLPixelFormat yFormat = !planar ? MTLPixelFormatBGRA8Unorm :
        (deep ? MTLPixelFormatR16Unorm : MTLPixelFormatR8Unorm);
    MTLPixelFormat uvFormat = deep ? MTLPixelFormatRG16Unorm : MTLPixelFormatRG8Unorm;
    VCatTexture *image = [VCatTexture new];
    if (layout->shared) {
        // Evict unused bindings even during a rapid series of UHD draws.
        // In-flight commands retain the wrappers until the GPU finishes.
        const size_t batch = 32 * 1024 * 1024;
        if (gpu->mappedSinceFlush && cost > batch - gpu->mappedSinceFlush) {
            CVMetalTextureCacheFlush(gpu->cache, 0);
            gpu->mappedSinceFlush = 0;
        }
        gpu->mappedSinceFlush += MIN(cost, batch);
        image->y = plane(gpu,source,0,yFormat,layout->y,&image->yRef);
        if (planar) image->uv = plane(gpu,source,1,uvFormat,layout->uv,&image->uvRef);
        if (image->y && (!planar || image->uv)) {
            image->pixel = CVPixelBufferRetain(source);
            return image;
        }
        image = [VCatTexture new]; // Release partial texture wrappers.
    }
    if (CVPixelBufferLockBaseAddress(source,kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        gpu.failure = @"VideoToolbox frame cannot be shared or mapped";
        return nil;
    }
    size_t yStride = planar ? CVPixelBufferGetBytesPerRowOfPlane(source,0)
                            : CVPixelBufferGetBytesPerRow(source);
    size_t uvStride = planar ? CVPixelBufferGetBytesPerRowOfPlane(source,1) : 0;
    const void *base = planar ? CVPixelBufferGetBaseAddressOfPlane(source,0)
                             : CVPixelBufferGetBaseAddress(source);
    image->y = upload(gpu->device,yFormat,(uint32_t)w,(uint32_t)h,base,yStride);
    if (planar) {
        image->uv = upload(gpu->device,uvFormat,(uint32_t)cw,(uint32_t)ch,
                           CVPixelBufferGetBaseAddressOfPlane(source,1),uvStride);
    }
    CVPixelBufferUnlockBaseAddress(source,kCVPixelBufferLock_ReadOnly);
    if (!image->y || (planar && !image->uv)) {
        gpu.failure = @"Metal decoder plane upload failed";
        return nil;
    }
    layout->bytes = MAX(cost, image->y.allocatedSize + image->uv.allocatedSize);
    return image;
}

// Keep decoder pictures in their original storage. A seek or a direction
// change may discard the whole window before any of it is drawn.
static VCatTexture *bind_picture(VCatMetal *gpu, void *picture) {
    VCatTexture *image = (__bridge VCatTexture *)picture;
    if (image->y) return image;
    VCLayout layout = image->layout;
    return video_planes(gpu, image->pixel, &layout);
}

void *vcat_metal_video(void *context, CVPixelBufferRef source, unsigned width, unsigned height,
                       VCLayout *layout) {
    @autoreleasepool {
        VCatMetal *gpu = (__bridge VCatMetal *)context;
        const OSType format = CVPixelBufferGetPixelFormatType(source);
        bool planar = format != kCVPixelFormatType_32BGRA;
        bool deep = format == kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange ||
                    format == kCVPixelFormatType_420YpCbCr10BiPlanarFullRange;
        bool full = format == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange ||
                    format == kCVPixelFormatType_420YpCbCr10BiPlanarFullRange;
        size_t w = CVPixelBufferGetWidth(source), h = CVPixelBufferGetHeight(source);
        if ((planar && (!deep && !full && format != kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)) ||
            (planar && CVPixelBufferGetPlaneCount(source) != 2) ||
            !width || !height || width > w || height > h || w > 16384 || h > 16384) {
            gpu.failure = @"Invalid VideoToolbox extent or pixel format (expected NV12, P010 or BGRA)";
            return NULL;
        }
        size_t cw = planar ? CVPixelBufferGetWidthOfPlane(source,1) : 0;
        size_t ch = planar ? CVPixelBufferGetHeightOfPlane(source,1) : 0;
        if (planar && (CVPixelBufferGetWidthOfPlane(source,0) != w ||
                       CVPixelBufferGetHeightOfPlane(source,0) != h ||
                       cw != (w+1)/2 || ch != (h+1)/2)) {
            gpu.failure = @"Invalid VideoToolbox plane dimensions";
            return NULL;
        }
        size_t yStride = planar ? CVPixelBufferGetBytesPerRowOfPlane(source,0)
                                : CVPixelBufferGetBytesPerRow(source);
        size_t uvStride = planar ? CVPixelBufferGetBytesPerRowOfPlane(source,1) : 0;
        size_t sampleBytes = deep ? 2 : 1;
        if (yStride < w * (planar ? sampleBytes : 4) || yStride > SIZE_MAX / (2 * h) ||
            (planar && (uvStride < 2 * cw * sampleBytes || uvStride > SIZE_MAX / (2 * ch)))) {
            gpu.failure = @"Invalid VideoToolbox row stride";
            return NULL;
        }
        size_t cost = MAX(CVPixelBufferGetDataSize(source), yStride * h + uvStride * ch);
        *layout = (VCLayout){ {(uint32_t)w,(uint32_t)h}, {(uint32_t)cw,(uint32_t)ch},
                             deep ? 10u : 8u, full, cost, 0 };
        if (gpu->cache && CVPixelBufferGetIOSurface(source)) {
            VCatTexture *image = [VCatTexture new];
            layout->shared = 1;
            image->pixel = CVPixelBufferRetain(source);
            image->layout = *layout;
            return (__bridge_retained void *)image;
        }
        // A caller can supply a buffer over borrowed CPU bytes. Copy now.
        return (__bridge_retained void *)video_planes(gpu, source, layout);
    }
}

static id<MTLTexture> renderTarget(VCatMetal *gpu, uint32_t width, uint32_t height, bool shared) {
    if (!shared && gpu->offscreen.width == width && gpu->offscreen.height == height) return gpu->offscreen;
    MTLTextureDescriptor *desc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm
        width:width height:height mipmapped:NO];
    desc.storageMode = shared ? MTLStorageModeShared : MTLStorageModePrivate;
    desc.usage = MTLTextureUsageRenderTarget;
    id<MTLTexture> result = [gpu->device newTextureWithDescriptor:desc];
    if (!shared) gpu->offscreen = result;
    return result;
}

// All source pointers are borrowed for this call. Metal retains the textures
// but *not* the CVMetalTexture wrappers that pin each decoder image. Hold the
// two wrappers (if any) through completion, even after a seek clears history.
int vcat_metal_draw(void *context, void *picture, void *reference, void *subtitle, void *preview,
                    const void *scene, uint32_t width, uint32_t height, int target,
                    int hdr, int ordered, void *readback) {
    @autoreleasepool {
        VCatMetal *gpu = (__bridge VCatMetal *)context;
        if (atomic_load(&gpu->failed)) return DrawError;
        if (target == TargetLayer) {
            if (atomic_load(&gpu->installed) != atomic_load(&gpu->requested)) return DrawBusy;
            if (!atomic_load(&gpu->visible)) return DrawHidden;
        }
        dispatch_time_t deadline = (ordered || readback)
            ? dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC) : DISPATCH_TIME_NOW;
        if (dispatch_semaphore_wait(gpu->slots, deadline)) {
            if (!ordered && !readback) return DrawBusy;
            gpu.failure = @"Timed out waiting for the previous Metal presentation";
            return DrawError;
        }
        id<CAMetalDrawable> drawable = nil;
        id<MTLTexture> output = nil;
        if (target == TargetLayer) {
            drawable = [gpu->layer nextDrawable];
            output = drawable.texture;
            if (!output || output.width != width || output.height != height ||
                output.pixelFormat != (hdr ? MTLPixelFormatRGBA16Float : MTLPixelFormatBGRA8Unorm)) {
                dispatch_semaphore_signal(gpu->slots);
                return atomic_load(&gpu->visible) ? DrawBusy : DrawHidden;
            }
        } else {
            output = renderTarget(gpu,width,height,target==TargetReadback);
        }
        VCatTexture *a = bind_picture(gpu, picture);
        VCatTexture *b = (reference && reference != picture) ? bind_picture(gpu, reference) : a;
        if (!a || !b) {
            dispatch_semaphore_signal(gpu->slots);
            return DrawError;
        }
        id<MTLCommandBuffer> cmd = [gpu->queue commandBuffer];
        MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture = output;
        pass.colorAttachments[0].loadAction = MTLLoadActionDontCare;
        pass.colorAttachments[0].storeAction = MTLStoreActionStore;
        id<MTLRenderCommandEncoder> encoder = output ? [cmd renderCommandEncoderWithDescriptor:pass] : nil;
        if (!encoder) {
            gpu.failure = @"Unable to allocate a Metal render target";
            dispatch_semaphore_signal(gpu->slots);
            return DrawError;
        }
        VCatTexture *sub = subtitle ? (__bridge VCatTexture *)subtitle : a;
        VCatTexture *thumb = preview ? (__bridge VCatTexture *)preview : a;
        [encoder setRenderPipelineState:(hdr ? gpu->edr : gpu->sdr)];
        [encoder setFragmentBytes:scene length:SceneBytes atIndex:0];
        // Bind all declared slots, including unused chroma on RGB sources.
        [encoder setFragmentTexture:a->y atIndex:0];
        [encoder setFragmentTexture:(a->uv ?: a->y) atIndex:1];
        [encoder setFragmentTexture:b->y atIndex:2];
        [encoder setFragmentTexture:(b->uv ?: b->y) atIndex:3];
        [encoder setFragmentTexture:sub->y atIndex:4];
        [encoder setFragmentTexture:thumb->y atIndex:5];
        [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
        [encoder endEncoding];

        if (drawable) [cmd presentDrawable:drawable];
        const void *keepA = a->pixel ? CFRetain((__bridge CFTypeRef)a) : NULL;
        const void *keepB = b != a && b->pixel ? CFRetain((__bridge CFTypeRef)b) : NULL;
        atomic_fetch_add(&gpu->inFlight,1);
        [cmd addCompletedHandler:^(id<MTLCommandBuffer> done) {
            @autoreleasepool {
                if (keepA) CFRelease(keepA);
                if (keepB) CFRelease(keepB);
                if (done.status == MTLCommandBufferStatusError) {
                    gpu.failure = done.error.localizedDescription ?: @"Metal command failed";
                    atomic_store(&gpu->failed,true);
                }
                atomic_fetch_sub(&gpu->inFlight,1);
                dispatch_semaphore_signal(gpu->slots);
            }
        }];
        [cmd commit];
        if (target == TargetReadback) {
            [cmd waitUntilCompleted];
            if (cmd.status != MTLCommandBufferStatusCompleted) return DrawError;
            [output getBytes:readback bytesPerRow:width*4 fromRegion:MTLRegionMake2D(0,0,width,height)
                mipmapLevel:0];
        } else if (ordered) {
            [cmd waitUntilScheduled];
        }
        return DrawAccepted;
    }
}

int vcat_metal_copy_png(const uint8_t *bytes, size_t length) {
    @autoreleasepool {
        NSData *data = [NSData dataWithBytes:bytes length:length];
        __block BOOL result = NO;
        dispatch_semaphore_t copied = dispatch_semaphore_create(0);
        dispatch_block_t put = dispatch_block_create(0, ^{
            NSPasteboard *pasteboard = [NSPasteboard generalPasteboard];
            [pasteboard clearContents];
            result = [pasteboard setData:data forType:NSPasteboardTypePNG];
            dispatch_semaphore_signal(copied);
        });
        if (NSThread.isMainThread) put();
        else dispatch_async(dispatch_get_main_queue(), put);
        if (dispatch_semaphore_wait(copied, dispatch_time(DISPATCH_TIME_NOW, 2*NSEC_PER_SEC))) {
            dispatch_block_cancel(put);
            return 0;
        }
        return result;
    }
}
